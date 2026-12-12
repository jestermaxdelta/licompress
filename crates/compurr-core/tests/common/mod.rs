//! Helpers shared by the engine's integration tests. Every test works in its own temp folder.

#![allow(dead_code)]

use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use compurr_core::{Options, Profile};

/// A fresh folder under the system temp folder, removed with everything in it on drop.
pub struct Tmp(pub PathBuf);

impl Tmp {
    pub fn new(tag: &str) -> Tmp {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "compurr-core-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Tmp(dir)
    }

    pub fn join(&self, p: impl AsRef<Path>) -> PathBuf {
        self.0.join(p)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        clear_attributes(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn set_attributes(path: &Path, attrs: u32) {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: NUL-terminated string.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::SetFileAttributesW(wide.as_ptr(), attrs)
    };
    assert_ne!(ok, 0, "SetFileAttributesW {}", path.display());
}

pub fn attributes(path: &Path) -> u32 {
    std::fs::symlink_metadata(path).unwrap().file_attributes()
}

fn clear_attributes(dir: &Path) {
    let Ok(list) = std::fs::read_dir(dir) else {
        return;
    };
    for item in list.flatten() {
        let p = item.path();
        let _ = std::panic::catch_unwind(|| set_attributes(&p, 0x80));
        if item.file_type().is_ok_and(|t| t.is_dir()) {
            clear_attributes(&p);
        }
    }
}

pub fn write(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

/// Deterministic pseudo-random bytes.
pub fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

/// Deterministic English-like text.
pub fn text(len: usize, seed: u64) -> Vec<u8> {
    const WORDS: [&str; 40] = [
        "the", "cat", "sat", "on", "a", "warm", "loaf", "of", "bread", "and", "purred", "softly",
        "while", "rain", "fell", "over", "quiet", "town", "every", "morning", "baker", "opened",
        "small", "shop", "near", "river", "where", "children", "played", "until", "evening",
        "lamps", "glowed", "yellow", "across", "old", "stones", "people", "walked", "home",
    ];
    let r = noise(len / 2 + 16, seed);
    let mut out = Vec::with_capacity(len + 16);
    let mut i = 0;
    while out.len() < len {
        let w = WORDS[(r[i % r.len()] as usize * 7 + r[(i + 1) % r.len()] as usize) % WORDS.len()];
        out.extend_from_slice(w.as_bytes());
        out.push(match r[(i + 2) % r.len()] % 16 {
            0 => b'.',
            1 => b',',
            2 => b'\n',
            _ => b' ',
        });
        i += 3;
    }
    out.truncate(len);
    out
}

pub fn opts(profile: Profile) -> Options {
    Options { profile, ..Options::default() }
}

/// Every file and folder under `a` and `b`, by relative path, compared byte for byte.
pub fn assert_same_tree(a: &Path, b: &Path) {
    let la = listing(a);
    let lb = listing(b);
    assert_eq!(
        la.iter().map(|x| &x.0).collect::<Vec<_>>(),
        lb.iter().map(|x| &x.0).collect::<Vec<_>>(),
        "{} vs {}",
        a.display(),
        b.display()
    );
    for ((p, da), (_, db)) in la.iter().zip(&lb) {
        assert_eq!(da, db, "content of {}", p.display());
    }
}

fn listing(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for item in std::fs::read_dir(&dir).unwrap() {
            let item = item.unwrap();
            let p = item.path();
            let rel = p.strip_prefix(root).unwrap().to_owned();
            if item.file_type().unwrap().is_dir() {
                out.push((rel, None));
                stack.push(p);
            } else {
                out.push((rel, Some(std::fs::read(&p).unwrap())));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Names in a folder.
pub fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}
