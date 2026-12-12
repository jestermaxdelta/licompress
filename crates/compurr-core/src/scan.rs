//! The scan of a compress job: inputs and folders walked into the entry table (section 7, "Scan
//! and reparse points"; section 12, "Entries").

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use compurr_format::{Entry, EntryKind, name_from_wide, name_to_wide};

use crate::{Error, Job, WarningKind, Warnings};

/// Bytes the entry table is counted at per entry, plus its name (the TooManyFiles rule).
pub(crate) const ENTRY_COST: u64 = 240;

pub(crate) struct Tree {
    pub entries: Vec<Entry>,
    /// Entry index of each input and its extended-length path, in entry order.
    roots: Vec<(u32, PathBuf)>,
    /// Bytes the table is counted at.
    pub table_bytes: u64,
}

impl Tree {
    /// The extended-length path of an entry on disk.
    pub(crate) fn path(&self, entry: u32) -> PathBuf {
        let mut chain = Vec::new();
        let mut at = entry;
        while let Some(p) = self.entries[at as usize].parent {
            chain.push(at);
            at = p;
        }
        let root = self
            .roots
            .binary_search_by_key(&at, |r| r.0)
            .map(|i| self.roots[i].1.clone())
            .unwrap_or_default();
        let mut path = root;
        for &i in chain.iter().rev() {
            let name = &self.entries[i as usize].name;
            match std::str::from_utf8(name) {
                Ok(s) => path.push(s),
                Err(_) => path.push(OsString::from_wide(&name_to_wide(name))),
            }
        }
        path
    }
}

use crate::sys::code as win32;

/// Case-insensitive comparison of two paths, enough to recognise the job's own part file.
fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str().as_encoded_bytes().eq_ignore_ascii_case(b.as_os_str().as_encoded_bytes())
}

fn entry(parent: Option<u32>, name: &OsStr, meta: &std::fs::Metadata) -> Entry {
    let (name, name_is_wtf8) = match name.to_str() {
        Some(s) => (s.as_bytes().into(), false),
        None => name_from_wide(&name.encode_wide().collect::<Vec<_>>()),
    };
    let bits = (meta.file_attributes() & 7) as u8;
    let dir = meta.is_dir();
    Entry {
        kind: if dir { EntryKind::Dir } else { EntryKind::File },
        parent,
        name,
        name_is_wtf8,
        size: if dir { 0 } else { meta.file_size() },
        mtime: Some(meta.last_write_time()),
        attrs: (bits != 0).then_some(bits),
        dup_of: None,
        changed_while_read: false,
    }
}

/// Walks `inputs` (extended-length paths) into a table where every directory comes before its
/// children and siblings are sorted by name bytes.
pub(crate) fn scan(
    inputs: &[PathBuf],
    skip: &Path,
    budget: u64,
    job: &Job,
    warn: &Warnings,
) -> Result<Tree, Error> {
    let mut tree = Tree { entries: Vec::new(), roots: Vec::new(), table_bytes: 0 };
    let mut top_names = std::collections::HashSet::new();
    let ctl = job.ctl;
    let add = |tree: &mut Tree, entry: Entry| -> Result<u32, Error> {
        tree.table_bytes += ENTRY_COST + entry.name.len() as u64;
        if tree.table_bytes > budget / 2 {
            return Err(Error::TooManyFiles { files: tree.entries.len() as u64 });
        }
        match entry.kind {
            EntryKind::File => {
                ctl.files.fetch_add(1, Ordering::Relaxed);
                ctl.total.fetch_add(entry.size, Ordering::Relaxed);
            }
            EntryKind::Dir => {
                ctl.dirs.fetch_add(1, Ordering::Relaxed);
            }
        }
        tree.entries.push(entry);
        Ok((tree.entries.len() - 1) as u32)
    };
    let mut stack: Vec<(u32, PathBuf)> = Vec::new();
    for input in inputs {
        job.check()?;
        let meta = match std::fs::symlink_metadata(input) {
            Ok(m) => m,
            Err(e) => {
                warn.push(input, WarningKind::Unreadable(win32(&e)));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            warn.push(input, WarningKind::ReparsePointSkipped);
            continue;
        }
        if meta.is_file() && same_path(input, skip) {
            warn.push(input, WarningKind::OutputSkipped);
            continue;
        }
        // Later inputs whose name is taken get " (2)", " (3)", ... (case-insensitive).
        let base = crate::paths::input_name(input);
        let mut name = base.clone();
        let mut n = 1;
        while !top_names.insert(name.to_string_lossy().to_lowercase()) {
            n += 1;
            name = crate::paths::numbered(&base, n, meta.is_file());
        }
        if n > 1 {
            warn.push(input, WarningKind::DuplicateName);
        }
        let id = add(&mut tree, entry(None, &name, &meta))?;
        tree.roots.push((id, input.clone()));
        if meta.is_dir() {
            stack.push((id, input.clone()));
        }
        while let Some((dir_id, dir)) = stack.pop() {
            job.check()?;
            let list = match std::fs::read_dir(&dir) {
                Ok(l) => l,
                Err(e) => {
                    warn.push(&dir, WarningKind::Unreadable(win32(&e)));
                    continue;
                }
            };
            let mut children = Vec::new();
            for item in list {
                let item = match item {
                    Ok(i) => i,
                    Err(e) => {
                        warn.push(&dir, WarningKind::Unreadable(win32(&e)));
                        break;
                    }
                };
                let path = item.path();
                let meta = match item.metadata() {
                    Ok(m) => m,
                    Err(e) => {
                        warn.push(&path, WarningKind::Unreadable(win32(&e)));
                        continue;
                    }
                };
                if meta.file_type().is_symlink() {
                    warn.push(&path, WarningKind::ReparsePointSkipped);
                    continue;
                }
                if meta.is_file() && same_path(&path, skip) {
                    warn.push(&path, WarningKind::OutputSkipped);
                    continue;
                }
                // Directory times in a parent listing can be stale.
                let meta = if meta.is_dir() {
                    std::fs::symlink_metadata(&path).unwrap_or(meta)
                } else {
                    meta
                };
                children.push((entry(Some(dir_id), &item.file_name(), &meta), path));
            }
            children.sort_by(|a, b| a.0.name.cmp(&b.0.name));
            let mut dirs = Vec::new();
            for (child, path) in children {
                let is_dir = child.kind == EntryKind::Dir;
                let id = add(&mut tree, child)?;
                if is_dir {
                    dirs.push((id, path));
                }
            }
            // Popped in name order.
            stack.extend(dirs.into_iter().rev());
        }
    }
    Ok(tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Control;

    #[test]
    fn an_entry_table_past_half_the_budget_is_too_many_files() {
        let dir = std::env::temp_dir().join(format!(
            "compurr-scan-{}-{:08x}",
            std::process::id(),
            crate::journal::random_u32()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..300 {
            std::fs::write(dir.join(format!("{i:03}.txt")), b"x").unwrap();
        }
        let ctl = Control::new();
        let job = Job::new(&ctl, false);
        let warn = Warnings::new();
        let none = Path::new("");
        // 300 entries of about 247 bytes each pass half of 100,000 bytes.
        let r = scan(std::slice::from_ref(&dir), none, 100_000, &job, &warn);
        assert!(
            matches!(r, Err(Error::TooManyFiles { files }) if files < 300),
            "{:?}",
            r.map(|t| t.entries.len())
        );
        let tree = scan(std::slice::from_ref(&dir), none, 1 << 20, &job, &warn).unwrap();
        assert_eq!(tree.entries.len(), 301);
        // Siblings in name order, after their folder.
        assert_eq!(&*tree.entries[1].name, b"000.txt");
        assert_eq!(&*tree.entries[300].name, b"299.txt");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
