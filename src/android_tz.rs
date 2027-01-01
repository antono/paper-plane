//! The time zone of the system on Android, for GLib.
//!
//! GLib reads the zones from a directory with a file for each of them, as
//! desktop systems have. Android has them all in a single `tzdata` file
//! instead, so GLib finds none and shows every time in UTC. The zone of the
//! system is copied from there to a directory of the application, which
//! `TZDIR` names.

/// The size of an entry of the index: the name of the zone, its offset in the
/// data, its length and an unused field.
const ENTRY_SIZE: usize = 52;
const NAME_SIZE: usize = 40;

/// The data of the zone `name` (as `Europe/Minsk`) in the content of a
/// `tzdata` file of Android: that of a file of the zoneinfo database.
pub(crate) fn zone<'a>(tzdata: &'a [u8], name: &str) -> Option<&'a [u8]> {
    if !tzdata.starts_with(b"tzdata") {
        return None;
    }
    let index = tzdata.get(number(tzdata, 12)?..number(tzdata, 16)?)?;
    let data = tzdata.get(number(tzdata, 16)?..)?;

    let entry = index.chunks_exact(ENTRY_SIZE).find(|entry| {
        let entry_name = entry[..NAME_SIZE].split(|&b| b == 0).next();
        entry_name == Some(name.as_bytes())
    })?;
    let start = number(entry, NAME_SIZE)?;
    let length = number(entry, NAME_SIZE + 4)?;

    data.get(start..start.checked_add(length)?)
        .filter(|zone| zone.starts_with(b"TZif"))
}

/// The big-endian number at `offset`.
fn number(bytes: &[u8], offset: usize) -> Option<usize> {
    let bytes: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    usize::try_from(u32::from_be_bytes(bytes)).ok()
}

/// Sets `TZ` and `TZDIR` to the zone of the system, copied below `dir`.
/// Nothing changes when the zone is not found: the times are in UTC then.
#[cfg(target_os = "android")]
pub(crate) fn set_up(name: &str, dir: &std::path::Path) {
    // The updated database first, then the one of the system image.
    const FILES: [&str; 2] = [
        "/apex/com.android.tzdata/etc/tz/tzdata",
        "/system/usr/share/zoneinfo/tzdata",
    ];

    let copied = FILES.iter().any(|file| {
        std::fs::read(file).is_ok_and(|tzdata| {
            zone(&tzdata, name).is_some_and(|data| {
                let path = dir.join(name);
                path.parent()
                    .is_some_and(|parent| std::fs::create_dir_all(parent).is_ok())
                    && std::fs::write(path, data).is_ok()
            })
        })
    });
    if copied {
        std::env::set_var("TZDIR", dir);
        std::env::set_var("TZ", name);
    } else {
        eprintln!("The time zone {name:?} was not found");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The size of the header: the version, then the offsets of the index, of the
    /// data and of the end of the file.
    const HEADER_SIZE: usize = 24;

    fn tzdata(zones: &[(&str, &[u8])]) -> Vec<u8> {
        let data_offset = HEADER_SIZE + zones.len() * ENTRY_SIZE;
        let mut index: Vec<u8> = Vec::new();
        let mut data: Vec<u8> = Vec::new();
        for (name, zone) in zones {
            let mut entry = name.as_bytes().to_vec();
            entry.resize(NAME_SIZE, 0);
            entry.extend((data.len() as u32).to_be_bytes());
            entry.extend((zone.len() as u32).to_be_bytes());
            entry.extend([0; 4]);
            index.extend(entry);
            data.extend(*zone);
        }

        let mut file = b"tzdata2025b\0".to_vec();
        file.extend((HEADER_SIZE as u32).to_be_bytes());
        file.extend((data_offset as u32).to_be_bytes());
        file.extend(((data_offset + data.len()) as u32).to_be_bytes());
        file.extend(index);
        file.extend(data);
        file
    }

    #[test]
    fn finds_a_zone_by_its_whole_name() {
        let file = tzdata(&[("Europe/Minsk", b"TZif-minsk"), ("Europe/M", b"TZif-m")]);

        assert_eq!(zone(&file, "Europe/Minsk"), Some(&b"TZif-minsk"[..]));
        assert_eq!(zone(&file, "Europe/M"), Some(&b"TZif-m"[..]));
        assert_eq!(zone(&file, "Europe/Mi"), None);
        assert_eq!(zone(&file, ""), None);
    }

    #[test]
    fn a_broken_file_has_no_zones() {
        let file = tzdata(&[("Europe/Minsk", b"TZif-minsk")]);

        for len in 0..file.len() {
            assert_eq!(zone(&file[..len], "Europe/Minsk"), None, "{len} bytes");
        }
        assert_eq!(
            zone(&tzdata(&[("Europe/Minsk", b"other")]), "Europe/Minsk"),
            None
        );
    }
}
