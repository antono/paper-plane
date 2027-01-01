//! The directory of the data of the user on Android.
//!
//! GTK takes the external storage of the application for it, which anyone who
//! connects the unlocked phone to a computer can copy, the Telegram login
//! included. The data goes to the internal storage instead, to `no_backup`:
//! Android leaves it out of its backups, so that they hold no login either.

use std::fs;
use std::io;
use std::path::Path;
use std::path::PathBuf;

/// Moves the directory `from` to `to`, which may be on another file system.
/// Nothing happens when there is no `from`, or when there already is a `to`.
///
/// The files are copied to a directory next to `to` first, and `from` is only
/// deleted once `to` is complete: an interrupted move starts again.
pub(crate) fn move_dir(from: &Path, to: &Path) -> io::Result<()> {
    let moved = with_suffix(from, ".moved");
    if moved.exists() {
        // Deleting it was interrupted.
        fs::remove_dir_all(&moved)?;
    }
    if to.exists() || !from.exists() {
        return Ok(());
    }

    let partial = with_suffix(to, ".partial");
    if partial.exists() {
        fs::remove_dir_all(&partial)?;
    }
    copy_dir(from, &partial)?;
    // The copy is on the disk before the original is deleted. Syncing every
    // file took many seconds.
    // SAFETY: sync() has no preconditions.
    unsafe { libc::sync() };
    fs::rename(&partial, to)?;

    fs::rename(from, &moved)?;
    fs::remove_dir_all(&moved)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            io::copy(
                &mut fs::File::open(entry.path())?,
                &mut fs::File::create(target)?,
            )?;
        }
    }
    Ok(())
}

/// Makes GLib use directories below `dir` for the data and the configuration
/// of the user, and moves there what is in the ones GTK set.
#[cfg(target_os = "android")]
pub(crate) fn set_up(dir: &Path) {
    use std::ffi::CStr;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    use gtk::glib;

    extern "C" {
        // Exported by GLib for its tests and for GTK, but in no header.
        fn g_set_user_dirs(first_dir_type: *const libc::c_char, ...);
    }

    let use_dir = |variable: &CStr, old: PathBuf, new: PathBuf| {
        if let Err(e) = move_dir(&old, &new) {
            eprintln!("Could not move {old:?} to {new:?}: {e}");
            if !new.exists() {
                // The data is still complete where it was.
                return;
            }
        }
        if let Err(e) = fs::create_dir_all(&new) {
            eprintln!("Could not create {new:?}: {e}");
            return;
        }
        let Ok(new) = CString::new(new.as_os_str().as_bytes()) else {
            return;
        };
        // SAFETY: the strings are NUL-terminated, and so is the list.
        unsafe {
            g_set_user_dirs(
                variable.as_ptr(),
                new.as_ptr(),
                std::ptr::null::<libc::c_char>(),
            );
        }
    };

    use_dir(c"XDG_DATA_HOME", glib::user_data_dir(), dir.join("share"));
    use_dir(c"XDG_CONFIG_HOME", glib::user_config_dir(), dir.join("etc"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: PathBuf, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn moves_the_whole_tree() {
        let temp = temp_dir::TempDir::new().unwrap();
        let (from, to) = (temp.path().join("from"), temp.path().join("in/to"));
        write(from.join("db1/td.binlog"), "login");
        write(from.join("db1/photos/1.jpg"), "photo");
        // Left by an interrupted move
        write(temp.path().join("in/to.partial/stale"), "");

        move_dir(&from, &to).unwrap();

        assert_eq!(fs::read(to.join("db1/td.binlog")).unwrap(), b"login");
        assert_eq!(fs::read(to.join("db1/photos/1.jpg")).unwrap(), b"photo");
        assert!(!to.join("stale").exists());
        assert!(!from.exists());
        assert!(!with_suffix(&from, ".moved").exists());
        assert!(!with_suffix(&to, ".partial").exists());
    }

    #[test]
    fn never_replaces_existing_data() {
        let temp = temp_dir::TempDir::new().unwrap();
        let (from, to) = (temp.path().join("from"), temp.path().join("to"));
        write(from.join("file"), "old");
        write(to.join("file"), "new");

        move_dir(&from, &to).unwrap();

        assert_eq!(fs::read(to.join("file")).unwrap(), b"new");
        assert_eq!(fs::read(from.join("file")).unwrap(), b"old");
    }

    #[test]
    fn a_missing_directory_is_no_error() {
        let temp = temp_dir::TempDir::new().unwrap();
        let (from, to) = (temp.path().join("from"), temp.path().join("to"));

        move_dir(&from, &to).unwrap();

        assert!(!to.exists());
    }
}
