//! The tokens of MCP clients.
//!
//! A token is 32 random bytes from the kernel, written in hex after a
//! prefix that makes it recognizable in a configuration file. Only its
//! SHA-256 hash is stored, in the `mcp-clients` setting, with the name of the
//! client and the time it was added: a leaked settings database does not
//! give access.

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

/// The prefix of the tokens.
pub(crate) const TOKEN_PREFIX: &str = "ppmcp_";

/// The first word of the line that opens a connection: the version of this
/// handshake, then the token.
pub(crate) const HANDSHAKE: &str = "PAPER-PLANE-MCP/1";

/// A client allowed to connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Client {
    pub(crate) name: String,
    /// The SHA-256 hash of its token, in hex; it also identifies the client.
    pub(crate) token_hash: String,
    /// When it was added, in seconds since the epoch.
    pub(crate) created: i64,
}

pub(crate) fn clients(settings: &gio::Settings) -> Vec<Client> {
    settings
        .value("mcp-clients")
        .get::<Vec<(String, String, i64)>>()
        .unwrap_or_default()
        .into_iter()
        .map(|(name, token_hash, created)| Client {
            name,
            token_hash,
            created,
        })
        .collect()
}

fn store_clients(settings: &gio::Settings, clients: &[Client]) {
    let value: Vec<(String, String, i64)> = clients
        .iter()
        .map(|client| {
            (
                client.name.clone(),
                client.token_hash.clone(),
                client.created,
            )
        })
        .collect();
    if let Err(e) = settings.set_value("mcp-clients", &value.to_variant()) {
        log::warn!("mcp: could not store the clients: {e}");
    }
}

/// Adds a client called `name` and returns its token, which is not stored
/// anywhere: it is shown to the user once.
pub(crate) fn add_client(settings: &gio::Settings, name: &str) -> std::io::Result<String> {
    let token = generate_token()?;
    let mut list = clients(settings);
    list.push(Client {
        name: name.trim().to_owned(),
        token_hash: hash_token(&token),
        created: glib::real_time() / 1_000_000,
    });
    store_clients(settings, &list);
    Ok(token)
}

/// Removes the client with this token hash; the server then closes its
/// connections.
pub(crate) fn remove_client(settings: &gio::Settings, token_hash: &str) {
    let mut list = clients(settings);
    list.retain(|client| client.token_hash != token_hash);
    store_clients(settings, &list);
}

pub(crate) fn generate_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    let mut filled = 0;
    while filled < bytes.len() {
        // SAFETY: the pointer and the length describe the unfilled part of
        // the buffer.
        let n = unsafe {
            libc::getrandom(bytes[filled..].as_mut_ptr().cast(), bytes.len() - filled, 0)
        };
        if n < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        filled += n as usize;
    }
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{TOKEN_PREFIX}{hex}"))
}

pub(crate) fn hash_token(token: &str) -> String {
    glib::compute_checksum_for_string(glib::ChecksumType::Sha256, token)
        .map(|hash| hash.to_string())
        .unwrap_or_default()
}

/// Compares in a time that does not depend on where the values differ.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The client whose token this is. Every client is compared, so the time
/// does not tell which one nearly matched.
pub(crate) fn find_client<'a>(clients: &'a [Client], token: &str) -> Option<&'a Client> {
    if !token.starts_with(TOKEN_PREFIX) {
        return None;
    }
    let hash = hash_token(token);
    let mut found = None;
    for client in clients {
        if constant_time_eq(client.token_hash.as_bytes(), hash.as_bytes()) && found.is_none() {
            found = Some(client);
        }
    }
    found
}

/// The token in the line that opens a connection.
pub(crate) fn parse_handshake(line: &str) -> Option<&str> {
    let (version, token) = line.trim_end_matches(['\r', '\n']).split_once(' ')?;
    (version == HANDSHAKE && !token.is_empty() && !token.contains(char::is_whitespace))
        .then_some(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_and_recognizable() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with(TOKEN_PREFIX));
        assert_eq!(a.len(), TOKEN_PREFIX.len() + 64);
        assert!(a[TOKEN_PREFIX.len()..]
            .chars()
            .all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn only_the_token_of_a_client_finds_it() {
        let token = generate_token().unwrap();
        let clients = vec![
            Client {
                name: "Other".into(),
                token_hash: hash_token(&generate_token().unwrap()),
                created: 137,
            },
            Client {
                name: "Assistant".into(),
                token_hash: hash_token(&token),
                created: 137,
            },
        ];
        assert_eq!(find_client(&clients, &token).unwrap().name, "Assistant");
        assert!(find_client(&clients, &generate_token().unwrap()).is_none());
        // The hash itself is not a token.
        assert!(find_client(&clients, &clients[1].token_hash).is_none());
        assert!(find_client(&clients, "").is_none());
    }

    #[test]
    fn hashes_are_sha256() {
        // The test vector of FIPS 180-2.
        assert_eq!(
            hash_token("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_ne!(hash_token("137"), hash_token("138"));
    }

    #[test]
    fn constant_time_eq_compares() {
        assert!(constant_time_eq(b"137", b"137"));
        assert!(!constant_time_eq(b"137", b"138"));
        assert!(!constant_time_eq(b"137", b"1370"));
    }

    #[test]
    fn handshakes_carry_one_token() {
        assert_eq!(
            parse_handshake("PAPER-PLANE-MCP/1 ppmcp_137\n"),
            Some("ppmcp_137")
        );
        assert_eq!(parse_handshake("PAPER-PLANE-MCP/2 ppmcp_137"), None);
        assert_eq!(parse_handshake("PAPER-PLANE-MCP/1 "), None);
        assert_eq!(parse_handshake("PAPER-PLANE-MCP/1 a b"), None);
        assert_eq!(parse_handshake("{\"jsonrpc\":\"2.0\"}"), None);
    }
}
