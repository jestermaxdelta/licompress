//! Test hooks of the `failpoints` feature. A marker in a file name makes reads of that source or
//! writes of that output fail in a set way. Without the feature every hook is a no-op.
//!
//! Source markers: `failread-N` (a read error at offset N and after), `shrink-N` (end of file at
//! N), `grow-N` (the size check after reading sees N more bytes), `mutate` (reads of the pack
//! phase see byte 0 flipped). Output markers: `failwrite-N` (a write error after N bytes) and
//! `diskfull-N` (ERROR_DISK_FULL after N bytes).

use std::path::Path;

#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct ReadFault {
    pub fail_at: Option<u64>,
    pub shrink_at: Option<u64>,
    pub grow: u64,
    pub mutate: bool,
}

#[cfg(feature = "failpoints")]
fn marker(path: &Path, key: &str) -> Option<u64> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let at = name.find(key)? + key.len();
    let digits: String = name[at..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

pub(crate) fn read_fault(path: &Path) -> ReadFault {
    #[cfg(feature = "failpoints")]
    {
        ReadFault {
            fail_at: marker(path, "failread-"),
            shrink_at: marker(path, "shrink-"),
            grow: marker(path, "grow-").unwrap_or(0),
            mutate: path.file_name().is_some_and(|n| n.to_string_lossy().contains("mutate")),
        }
    }
    #[cfg(not(feature = "failpoints"))]
    {
        let _ = path;
        ReadFault::default()
    }
}

/// (bytes allowed, Win32 error code) for an output path.
pub(crate) fn write_fault(path: &Path) -> Option<(u64, i32)> {
    #[cfg(feature = "failpoints")]
    {
        if let Some(n) = marker(path, "failwrite-") {
            return Some((n, 29)); // ERROR_WRITE_FAULT
        }
        marker(path, "diskfull-").map(|n| (n, crate::sys::ERROR_DISK_FULL))
    }
    #[cfg(not(feature = "failpoints"))]
    {
        let _ = path;
        None
    }
}
