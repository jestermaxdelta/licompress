//! Single instance and the test namespace (CONTRACTS.md 10 and 11.4): the names that depend on
//! `COMPURR_TEST`, the `WM_COPYDATA` path payload, and the collect window that turns paths forwarded
//! by several second instances into one job.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

/// `dwData` of a forwarded path list.
pub const FORWARD: usize = 0x5252_5550;
/// `dwData` of the test drop (section 10, test hooks).
pub const TEST_DROP: usize = 0x5452_5550;
/// Largest payload in bytes.
pub const MAX_PAYLOAD: usize = 1 << 20;

/// The test namespace of 11.4 from the raw value of `COMPURR_TEST`: 1 to 32 characters of
/// `A-Z a-z 0-9 _ -`, every other character read as `_`. None when unset or empty.
pub fn test_name() -> Option<String> {
    let raw = std::env::var_os("COMPURR_TEST")?;
    let name: String = raw
        .to_string_lossy()
        .chars()
        .take(32)
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    (!name.is_empty()).then_some(name)
}

/// Every name that `COMPURR_TEST` changes.
#[derive(Clone, Debug)]
pub struct Names {
    pub test: Option<String>,
    pub mutex: String,
    pub main_class: String,
    pub loaf_class: String,
    /// Under `HKEY_CURRENT_USER`.
    pub reg_root: String,
}

impl Names {
    pub fn new(test: Option<String>) -> Names {
        match &test {
            Some(t) => Names {
                mutex: format!(r"Local\Compurr.Instance.v1.Test.{t}"),
                main_class: format!("CompurrMainTest_{t}"),
                loaf_class: format!("CompurrLoafTest_{t}"),
                reg_root: format!(r"Software\Compurr-Test\{t}"),
                test,
            },
            None => Names {
                mutex: r"Local\Compurr.Instance.v1".into(),
                main_class: "CompurrMain".into(),
                loaf_class: "CompurrLoaf".into(),
                reg_root: r"Software\Compurr".into(),
                test,
            },
        }
    }
}

/// UTF-16 paths, each NUL-terminated, then one more NUL. Paths that would take the payload past
/// `MAX_PAYLOAD` are left out. An empty list encodes as a single NUL ("show Loaf").
pub fn encode(paths: &[PathBuf]) -> Vec<u16> {
    let mut out = Vec::new();
    let mut wide = Vec::new();
    for p in paths {
        wide.clear();
        wide.extend(p.as_os_str().encode_wide());
        if wide.is_empty() || wide.contains(&0) {
            continue;
        }
        if (out.len() + wide.len() + 2) * 2 > MAX_PAYLOAD {
            break;
        }
        out.extend_from_slice(&wide);
        out.push(0);
    }
    out.push(0);
    out
}

/// Inverse of `encode`. Stops at the first empty string or at the end of the buffer.
pub fn decode(units: &[u16]) -> Vec<PathBuf> {
    units
        .split(|&u| u == 0)
        .take_while(|s| !s.is_empty())
        .map(|s| PathBuf::from(OsString::from_wide(s)))
        .collect()
}

/// Reads a payload out of the bytes of a `COPYDATASTRUCT` (an odd last byte is ignored).
pub fn decode_bytes(bytes: &[u8]) -> Vec<PathBuf> {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&b| u16::from_le_bytes(b)).collect();
    decode(&units)
}

/// The collect window of section 10: a job is queued 150 ms after the last arrival, the wait
/// restarts on each arrival, and it never lasts more than 2 s from the first path.
#[derive(Default, Debug)]
pub struct Collect {
    first_ms: Option<u64>,
    last_ms: u64,
    paths: Vec<PathBuf>,
}

pub const COLLECT_QUIET_MS: u64 = 150;
pub const COLLECT_MAX_MS: u64 = 2_000;

impl Collect {
    /// Adds paths that arrived at `now_ms`; returns the milliseconds to wait before `take`.
    pub fn add(&mut self, now_ms: u64, paths: Vec<PathBuf>) -> u64 {
        self.first_ms.get_or_insert(now_ms);
        self.last_ms = now_ms;
        self.paths.extend(paths);
        self.due_in(now_ms).unwrap_or(0)
    }

    /// Milliseconds until the job is due, 0 when it is due now, None when nothing is collected.
    pub fn due_in(&self, now_ms: u64) -> Option<u64> {
        let first = self.first_ms?;
        let due = (self.last_ms + COLLECT_QUIET_MS).min(first + COLLECT_MAX_MS);
        Some(due.saturating_sub(now_ms))
    }

    pub fn take(&mut self) -> Vec<PathBuf> {
        self.first_ms = None;
        std::mem::take(&mut self.paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_round_trips() {
        let paths = vec![
            PathBuf::from(r"C:\a\report.docx"),
            PathBuf::from(r"\\server\share\Übung 猫 🐈.txt"),
            PathBuf::from(OsString::from_wide(&[0x43, 0x3A, 0x5C, 0xD800, 0x62])),
        ];
        let units = encode(&paths);
        assert_eq!(units.last(), Some(&0));
        assert_eq!(&units[units.len() - 2..], &[0, 0]);
        assert_eq!(decode(&units), paths);
        let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(decode_bytes(&bytes), paths);
    }

    #[test]
    fn an_empty_list_means_show_loaf() {
        assert_eq!(encode(&[]), vec![0]);
        assert!(decode(&[0]).is_empty());
        assert!(decode(&[]).is_empty());
        assert!(decode_bytes(&[]).is_empty());
    }

    #[test]
    fn the_payload_stays_within_one_mib() {
        let long = PathBuf::from(format!(r"C:\{}", "x".repeat(30_000)));
        let paths = vec![long; 40];
        let units = encode(&paths);
        assert!(units.len() * 2 <= MAX_PAYLOAD);
        let back = decode(&units);
        assert!(!back.is_empty() && back.len() < 40);
    }

    #[test]
    fn collect_waits_150_ms_after_the_last_arrival() {
        let mut c = Collect::default();
        assert_eq!(c.due_in(0), None);
        assert_eq!(c.add(1_000, vec!["a".into()]), 150);
        assert_eq!(c.add(1_100, vec!["b".into()]), 150);
        assert_eq!(c.due_in(1_200), Some(50));
        assert_eq!(c.due_in(1_250), Some(0));
        assert_eq!(c.take(), vec![PathBuf::from("a"), PathBuf::from("b")]);
        assert_eq!(c.due_in(1_300), None);
    }

    #[test]
    fn collect_never_waits_more_than_2_s_from_the_first_path() {
        let mut c = Collect::default();
        c.add(0, vec!["0".into()]);
        for t in (100..=1_900).step_by(100) {
            c.add(t, vec![t.to_string().into()]);
        }
        assert_eq!(c.due_in(1_900), Some(100));
        assert_eq!(c.add(1_950, vec!["late".into()]), 50);
        assert_eq!(c.due_in(2_000), Some(0));
        assert_eq!(c.take().len(), 21);
        // A new collection starts its own 2 s.
        assert_eq!(c.add(5_000, vec!["n".into()]), 150);
    }

    #[test]
    fn names_follow_the_test_namespace() {
        let n = Names::new(Some("app-7f3a".into()));
        assert_eq!(n.mutex, r"Local\Compurr.Instance.v1.Test.app-7f3a");
        assert_eq!(n.main_class, "CompurrMainTest_app-7f3a");
        assert_eq!(n.loaf_class, "CompurrLoafTest_app-7f3a");
        assert_eq!(n.reg_root, r"Software\Compurr-Test\app-7f3a");
        let n = Names::new(None);
        assert_eq!(n.mutex, r"Local\Compurr.Instance.v1");
        assert_eq!(n.main_class, "CompurrMain");
        assert_eq!(n.reg_root, r"Software\Compurr");
    }
}
