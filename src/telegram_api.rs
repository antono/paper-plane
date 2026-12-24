//! The Telegram API credentials of the user, which replace those of the build.
//!
//! They are read at every start from `telegram-api.conf` in the configuration
//! directory of the application (`~/.config/paper-plane`), if it is there:
//!
//! ```ini
//! [Telegram API]
//! api_id=137
//! api_hash=0123456789abcdef0123456789abcdef
//! ```
//!
//! `api_id_file` and `api_hash_file` name files holding the values instead,
//! for secrets kept elsewhere; relative paths start at the directory of the
//! configuration file.

use std::path::Path;

use gtk::glib;

pub(crate) const FILE_NAME: &str = "telegram-api.conf";

const GROUP: &str = "Telegram API";

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Credentials {
    pub(crate) id: i32,
    pub(crate) hash: String,
}

// The hash is a secret: it must not end up in a log.
impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials").finish_non_exhaustive()
    }
}

/// The credentials of the file at `path`, `None` when there is no such file.
/// The errors never contain the values.
pub(crate) fn load(path: &Path) -> Result<Option<Credentials>, String> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };

    let key_file = glib::KeyFile::new();
    key_file
        .load_from_data(&content, glib::KeyFileFlags::NONE)
        .map_err(|_| "not a valid key file".to_owned())?;

    let dir = path.parent().unwrap_or(Path::new(""));
    let id = value(&key_file, dir, "api_id")?
        .parse()
        .ok()
        .filter(|id| *id > 0)
        .ok_or("api_id is not a positive number")?;
    let hash = value(&key_file, dir, "api_hash")?;

    Ok(Some(Credentials { id, hash }))
}

/// The value of `key`, or the content of the file that `<key>_file` names.
fn value(key_file: &glib::KeyFile, dir: &Path, key: &str) -> Result<String, String> {
    let value = if let Ok(value) = key_file.string(GROUP, key) {
        value.to_string()
    } else if let Ok(file) = key_file.string(GROUP, &format!("{key}_file")) {
        // An absolute path replaces the directory.
        let path = dir.join(file.as_str());
        std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {key} from {}: {e}", path.display()))?
    } else {
        return Err(format!("no {key} nor {key}_file in [{GROUP}]"));
    };

    match value.trim() {
        "" => Err(format!("{key} is empty")),
        value => Ok(value.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use temp_dir::TempDir;

    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef";

    fn load_str(dir: &TempDir, content: &str) -> Result<Option<Credentials>, String> {
        let path = dir.child(FILE_NAME);
        std::fs::write(&path, content).unwrap();
        load(&path)
    }

    fn expected() -> Credentials {
        Credentials {
            id: 137,
            hash: HASH.to_owned(),
        }
    }

    #[test]
    fn without_the_file_the_build_decides() {
        let dir = TempDir::new().unwrap();
        assert_eq!(load(&dir.child(FILE_NAME)), Ok(None));
    }

    #[test]
    fn values_are_read_from_the_file() {
        let dir = TempDir::new().unwrap();
        let content = format!("[Telegram API]\napi_id=137\napi_hash={HASH}\n");
        assert_eq!(load_str(&dir, &content), Ok(Some(expected())));
    }

    #[test]
    fn values_are_read_from_the_files_it_names() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.child("id"), "137\n").unwrap();
        std::fs::write(dir.child("hash"), format!("{HASH}\n")).unwrap();

        // Relative to the configuration file, and absolute.
        let content = format!(
            "[Telegram API]\napi_id_file=id\napi_hash_file={}\n",
            dir.child("hash").display()
        );
        assert_eq!(load_str(&dir, &content), Ok(Some(expected())));
    }

    #[test]
    fn incomplete_or_invalid_files_are_errors_without_the_values() {
        let dir = TempDir::new().unwrap();
        for content in [
            String::new(),
            HASH.to_owned(),
            "[Telegram API]\napi_id=137\n".to_owned(),
            format!("[Telegram API]\napi_hash={HASH}\n"),
            format!("[Telegram API]\napi_id=0\napi_hash={HASH}\n"),
            format!("[Telegram API]\napi_id={HASH}\napi_hash={HASH}\n"),
            "[Telegram API]\napi_id=137\napi_hash=\n".to_owned(),
            "[Telegram API]\napi_id=137\napi_hash_file=missing\n".to_owned(),
        ] {
            let error = load_str(&dir, &content).unwrap_err();
            assert!(!error.contains(HASH), "{error}");
        }
        assert!(!format!("{:?}", expected()).contains(HASH));
    }
}
