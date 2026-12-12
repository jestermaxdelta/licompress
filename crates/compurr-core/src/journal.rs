//! Journals of running operations and the clean-up of parts left by dead processes
//! (docs/plan/CONTRACTS.md 11.3).

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

use crate::paths::{decode_path, encode_path};

/// `pending\<pid>-<8 hex>.txt`, held open with read sharing only while its owner lives.
pub(crate) struct Journal {
    file: Option<File>,
    path: PathBuf,
}

impl Journal {
    /// Records `part` in `data_dir()\pending` before the part file or folder exists.
    pub(crate) fn create(part: &Path) -> std::io::Result<Journal> {
        Journal::create_in(&crate::data_dir().join("pending"), part)
    }

    pub(crate) fn create_in(dir: &Path, part: &Path) -> std::io::Result<Journal> {
        std::fs::create_dir_all(dir)?;
        loop {
            let name = format!("{}-{:08x}.txt", std::process::id(), random_u32());
            let path = dir.join(name);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(FILE_SHARE_READ)
                .open(&path)
            {
                Ok(mut file) => {
                    let line = format!("{}\n", encode_path(part));
                    if let Err(e) = file.write_all(line.as_bytes()).and_then(|()| file.flush()) {
                        drop(file);
                        let _ = std::fs::remove_file(&path);
                        return Err(e);
                    }
                    return Ok(Journal { file: Some(file), path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Journal {
    /// Closes the journal and leaves it on disk: its part could not be removed, so the next
    /// `clean_stale_parts` finishes the job.
    pub(crate) fn keep(mut self) {
        drop(self.file.take());
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            drop(file);
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// 32 random bits from the standard library's per-process random hash keys.
pub(crate) fn random_u32() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u32(std::process::id());
    if let Ok(t) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        h.write_u128(t.as_nanos());
    }
    h.finish() as u32
}

/// True when the last component ends in `.part-` and 8 lowercase hex digits.
pub(crate) fn is_part_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        // A non-Unicode name can still end in the ASCII suffix.
        let units: Vec<u16> = {
            use std::os::windows::ffi::OsStrExt;
            path.file_name().map(|n| n.encode_wide().collect()).unwrap_or_default()
        };
        return units.len() >= 14 && {
            let tail = String::from_utf16_lossy(&units[units.len() - 14..]);
            suffix_ok(&tail)
        };
    };
    name.len() >= 14
        && name.is_char_boundary(name.len() - 14)
        && suffix_ok(&name[name.len() - 14..])
}

fn suffix_ok(tail: &str) -> bool {
    tail.starts_with(".part-")
        && tail[6..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Removes a file or a folder with everything in it, clearing read-only attributes on the way.
pub(crate) fn remove_tree(path: &Path) -> std::io::Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !meta.is_dir() {
        if meta.permissions().readonly() {
            let _ = crate::sys::set_attributes(path, 0x80);
        }
        return std::fs::remove_file(path);
    }
    if std::fs::remove_dir_all(path).is_ok() {
        return Ok(());
    }
    // Read-only files or folders inside: clear the attributes, then try again.
    let mut stack = vec![path.to_owned()];
    while let Some(dir) = stack.pop() {
        let _ = crate::sys::set_attributes(&dir, 0x80);
        if let Ok(list) = std::fs::read_dir(&dir) {
            for item in list.flatten() {
                let p = item.path();
                match item.file_type() {
                    Ok(t) if t.is_dir() => stack.push(p),
                    _ => {
                        let _ = crate::sys::set_attributes(&p, 0x80);
                    }
                }
            }
        }
    }
    std::fs::remove_dir_all(path)
}

/// `clean_stale_parts` on a given journal folder. Returns how many parts were deleted.
pub(crate) fn clean_in(dir: &Path) -> u32 {
    let Ok(list) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0;
    for item in list.flatten() {
        let journal = item.path();
        if journal.extension().is_none_or(|e| e != "txt") {
            continue;
        }
        // No sharing: a live owner holds it open, so this fails with a sharing violation.
        let Ok(mut file) = OpenOptions::new().read(true).share_mode(0).open(&journal) else {
            continue;
        };
        let mut text = String::new();
        let _ = file.read_to_string(&mut text);
        drop(file);
        let line = text.lines().next().unwrap_or("").trim_end_matches('\r');
        if !line.is_empty() {
            let part = decode_path(line);
            if is_part_name(&part)
                && std::fs::symlink_metadata(&part).is_ok()
                && remove_tree(&part).is_ok()
            {
                count += 1;
            }
        }
        let _ = std::fs::remove_file(&journal);
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_names() {
        assert!(is_part_name(Path::new(r"C:\x\a.purr.part-0123abcd")));
        assert!(is_part_name(Path::new("Photos.part-ffffffff")));
        assert!(!is_part_name(Path::new("a.purr.part-0123ABCD")));
        assert!(!is_part_name(Path::new("a.purr.part-0123abc")));
        assert!(!is_part_name(Path::new("a.purr")));
        assert!(!is_part_name(Path::new(r"C:\x\.part-0123abcdx")));
    }

    #[test]
    fn random_values_differ() {
        assert_ne!(random_u32(), random_u32());
    }

    #[test]
    fn clean_in_deletes_parts_of_dead_owners_only() {
        let dir = std::env::temp_dir().join(format!(
            "compurr-journal-{}-{:08x}",
            std::process::id(),
            random_u32()
        ));
        let pending = dir.join("pending");
        std::fs::create_dir_all(&pending).unwrap();
        // A dead owner's part file and part folder (with a read-only file inside).
        let dead_file = dir.join("a.purr.part-0123abcd");
        std::fs::write(&dead_file, b"x").unwrap();
        let dead_dir = dir.join("Photos.part-89abcdef");
        std::fs::create_dir_all(dead_dir.join("sub")).unwrap();
        std::fs::write(dead_dir.join("sub/r.txt"), b"x").unwrap();
        crate::sys::set_attributes(&dead_dir.join("sub/r.txt"), 1).unwrap();
        for (n, part) in [(1, &dead_file), (2, &dead_dir)] {
            std::fs::write(
                pending.join(format!("1-0000000{n}.txt")),
                format!(
                    "{}
",
                    encode_path(part)
                ),
            )
            .unwrap();
        }
        // A journal naming something that is not a part keeps that thing.
        let precious = dir.join("precious.txt");
        std::fs::write(&precious, b"keep").unwrap();
        std::fs::write(
            pending.join("1-00000003.txt"),
            format!(
                "{}
",
                encode_path(&precious)
            ),
        )
        .unwrap();
        // A live owner: its journal is held open, so its part stays.
        let live_part = dir.join("b.purr.part-00000001");
        std::fs::write(&live_part, b"x").unwrap();
        let live = Journal::create_in(&pending, &live_part).unwrap();

        assert_eq!(clean_in(&pending), 2);
        assert!(!dead_file.exists() && !dead_dir.exists());
        assert!(precious.exists());
        assert!(live_part.exists() && live.path.exists());
        let left: Vec<_> =
            std::fs::read_dir(&pending).unwrap().flatten().map(|e| e.path()).collect();
        assert_eq!(left, std::slice::from_ref(&live.path));
        drop(live);
        assert_eq!(std::fs::read_dir(&pending).unwrap().count(), 0);
        // An owner that ends normally removes its own journal.
        assert_eq!(clean_in(&pending), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
