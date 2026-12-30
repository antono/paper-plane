//! An optional MCP (Model Context Protocol) server, so that programs on this
//! computer, such as AI assistants, can use the Telegram account.
//!
//! It is off by default and turned on in the preferences, either to read
//! (find chats, read and search messages, download their files) or to read
//! and write (also send messages and files, forward, edit and delete own
//! messages, react, vote and press the buttons of bots).
//!
//! # Transport and authorization
//!
//! - The server listens on a Unix socket only, never on a network port:
//!   `$XDG_RUNTIME_DIR/paper-plane/mcp-<application id>.sock`, in a directory
//!   of mode 0700, the socket itself of mode 0600.
//! - The kernel tells the user id of the connecting process
//!   (`SO_PEERCRED`); connections of other users are closed at once.
//! - The first line a client sends carries a token: one per client, made in
//!   the preferences, shown once and stored only as its SHA-256 hash. The
//!   hashes are compared in constant time, failed attempts are slowed down
//!   and rate limited, and removing a client closes its connections.
//! - MCP clients speak stdio: they run `paper-plane --mcp` with the token in
//!   `PAPER_PLANE_MCP_TOKEN`, a bridge between stdio and the socket (see
//!   [`bridge`]). When Paper Plane is not running, the bridge starts it
//!   without a window; it quits a while after the last client leaves, unless
//!   its window was opened meanwhile.
//!
//! Secret chats are never available. Message texts, names and the answers of
//! bots come from other people and are marked as such for the model.

mod auth;
mod bridge;
mod media;
mod protocol;
mod sending;
mod server;
mod tools;

use std::path::PathBuf;

pub(crate) use auth::add_client;
pub(crate) use auth::clients;
pub(crate) use auth::remove_client;
pub(crate) use auth::Client;
pub(crate) use bridge::run as run_bridge;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
pub(crate) use sending::message_failed;
pub(crate) use sending::message_sent;
pub(crate) use server::connect_connections_changed;
pub(crate) use server::connected_clients;
pub(crate) use server::connection_count;
pub(crate) use server::schedule_idle_quit;
pub(crate) use server::setup;
pub(crate) use server::shutdown;

use crate::config;

/// The environment variable that carries the token of a client to the bridge.
pub(crate) const TOKEN_ENV: &str = "PAPER_PLANE_MCP_TOKEN";

/// What MCP clients may do, the `mcp-mode` setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    Read,
    ReadWrite,
}

impl Mode {
    pub(crate) fn from_setting(value: &str) -> Self {
        match value {
            "read" => Self::Read,
            "read-write" => Self::ReadWrite,
            _ => Self::Off,
        }
    }

    pub(crate) fn current() -> Self {
        Self::from_setting(&settings().string("mcp-mode"))
    }

    pub(crate) fn can_write(self) -> bool {
        self == Self::ReadWrite
    }
}

fn settings() -> gio::Settings {
    gio::Settings::new(config::APP_ID)
}

/// The directory of the socket, private to the user.
fn socket_dir() -> PathBuf {
    glib::user_runtime_dir().join("paper-plane")
}

/// The socket of the MCP server. The application id is part of the name, so
/// that the development build and the installed one have their own.
pub(crate) fn socket_path() -> PathBuf {
    socket_dir().join(format!("mcp-{}.sock", config::APP_ID))
}

/// The command an MCP client runs to connect, for the snippet shown when a
/// client is added: the bare name when it is the program found in `PATH`,
/// since the full path changes with every update on some systems.
pub(crate) fn bridge_command() -> (String, Vec<String>) {
    if std::path::Path::new("/.flatpak-info").exists() {
        return (
            "flatpak".to_owned(),
            vec![
                "run".to_owned(),
                config::APP_ID.to_owned(),
                "--mcp".to_owned(),
            ],
        );
    }
    let exe = std::env::current_exe().ok();
    let name = exe
        .as_ref()
        .and_then(|exe| exe.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "paper-plane".to_owned());
    let in_path = glib::find_program_in_path(&name)
        .and_then(|found| std::fs::canonicalize(found).ok())
        .zip(exe.as_ref().and_then(|exe| std::fs::canonicalize(exe).ok()))
        .is_some_and(|(found, exe)| found == exe);
    let command = if in_path {
        name
    } else {
        exe.map(|exe| exe.to_string_lossy().into_owned())
            .unwrap_or(name)
    };
    (command, vec!["--mcp".to_owned()])
}

/// The configuration of an MCP client for `token`, in the `mcpServers` form
/// most clients read.
pub(crate) fn client_config_snippet(token: &str) -> String {
    let (command, args) = bridge_command();
    let config = serde_json::json!({
        "mcpServers": {
            "paper-plane": {
                "command": command,
                "args": args,
                "env": { TOKEN_ENV: token },
            }
        }
    });
    serde_json::to_string_pretty(&config).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_come_from_the_setting() {
        assert_eq!(Mode::from_setting("off"), Mode::Off);
        assert_eq!(Mode::from_setting("read"), Mode::Read);
        assert_eq!(Mode::from_setting("read-write"), Mode::ReadWrite);
        // Anything unknown is the safe choice.
        assert_eq!(Mode::from_setting("write"), Mode::Off);
        assert!(!Mode::Read.can_write());
        assert!(Mode::ReadWrite.can_write());
    }

    #[test]
    fn the_socket_is_in_the_private_runtime_directory() {
        let path = socket_path();
        assert!(path.starts_with(glib::user_runtime_dir()));
        assert!(path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(config::APP_ID));
    }

    #[test]
    fn the_snippet_carries_the_token_and_the_bridge() {
        let snippet = client_config_snippet("ppmcp_137");
        let value: serde_json::Value = serde_json::from_str(&snippet).unwrap();
        let server = &value["mcpServers"]["paper-plane"];
        assert_eq!(server["env"][TOKEN_ENV], "ppmcp_137");
        assert!(server["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "--mcp"));
    }
}
