//! Settings under `HKCU\<root>` (CONTRACTS.md 11.1; the root is `Software\Compurr`, or
//! `Software\Compurr-Test\<name>` in a test namespace). Read once at start-up; a value is written
//! only at the moment it changes, never at idle or on exit.

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    REG_VALUE_TYPE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteKeyW,
    RegDeleteTreeW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::{HSTRING, PCWSTR};

pub const PROFILE: &str = "Profile";
pub const BUDGET: &str = "BudgetMiB";
pub const PINNED: &str = "Pinned";
pub const TOPMOST: &str = "Topmost";
pub const SIZE: &str = "SizeDip";
pub const QUIET: &str = "Quiet";
pub const MOTION: &str = "Motion";
pub const POS_CORNER: &str = "PosCorner";
pub const POS_DX: &str = "PosDx";
pub const POS_DY: &str = "PosDy";
pub const ASSOC_DONE: &str = "AssocDone";
pub const POS_MONITOR: &str = "PosMonitor";
pub const EXE_PATH: &str = "ExePath";

/// Every DWORD value with its default and the values it may take (empty: any).
const DWORDS: [(&str, u32, &[u32]); 11] = [
    (PROFILE, 1, &[0, 1]),
    (BUDGET, 256, &crate::menu::MEMORY_MIB),
    (PINNED, 1, &[0, 1]),
    (TOPMOST, 1, &[0, 1]),
    (SIZE, 96, &[64, 96, 128]),
    (QUIET, 0, &[0, 1, 2]),
    (MOTION, 0, &[0, 1, 2]),
    (POS_CORNER, 3, &[0, 1, 2, 3]),
    (POS_DX, 24, &[]),
    (POS_DY, 24, &[]),
    (ASSOC_DONE, 0, &[0, 1]),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    root: String,
    dwords: [u32; DWORDS.len()],
    pub pos_monitor: String,
    pub exe_path: String,
}

fn slot(name: &str) -> usize {
    DWORDS.iter().position(|(n, _, _)| *n == name).expect("a value of CONTRACTS.md 11.1")
}

impl Settings {
    /// Reads every value under `HKCU\<root>`; a missing or out-of-range value takes its default.
    pub fn load(root: &str) -> Settings {
        let mut dwords = DWORDS.map(|(_, d, _)| d);
        let Some(key) = reg::open_read(root) else {
            return Settings {
                root: root.to_owned(),
                dwords,
                pos_monitor: String::new(),
                exe_path: String::new(),
            };
        };
        for (i, (name, default, allowed)) in DWORDS.iter().enumerate() {
            dwords[i] = reg::get_dword_at(key, None, name)
                .filter(|v| allowed.is_empty() || allowed.contains(v))
                .unwrap_or(*default);
        }
        let pos_monitor = reg::get_sz_at(key, None, Some(POS_MONITOR)).unwrap_or_default();
        let exe_path = reg::get_sz_at(key, None, Some(EXE_PATH)).unwrap_or_default();
        unsafe {
            let _ = RegCloseKey(key);
        }
        Settings { root: root.to_owned(), dwords, pos_monitor, exe_path }
    }

    pub fn get(&self, name: &str) -> u32 {
        self.dwords[slot(name)]
    }

    pub fn on(&self, name: &str) -> bool {
        self.get(name) != 0
    }

    /// Stores a DWORD and writes it, only if it changed and is a value it may take.
    pub fn set(&mut self, name: &str, value: u32) {
        let i = slot(name);
        let allowed = DWORDS[i].2;
        if self.dwords[i] == value || !(allowed.is_empty() || allowed.contains(&value)) {
            return;
        }
        self.dwords[i] = value;
        reg::set_dword(&self.root, name, value);
    }

    /// Stores `PosMonitor` or `ExePath`, written only if it changed.
    pub fn set_text(&mut self, name: &str, value: &str) {
        let field = match name {
            POS_MONITOR => &mut self.pos_monitor,
            _ => &mut self.exe_path,
        };
        if field != value {
            *field = value.to_owned();
            reg::set_sz(&self.root, Some(name), value);
        }
    }

    #[cfg(test)]
    pub fn defaults(root: &str) -> Settings {
        Settings {
            root: root.to_owned(),
            dwords: DWORDS.map(|(_, d, _)| d),
            pos_monitor: String::new(),
            exe_path: String::new(),
        }
    }
}

/// Small helpers over `HKEY_CURRENT_USER`. Paths are relative to it.
pub mod reg {
    use super::*;

    fn pcwstr(s: &Option<HSTRING>) -> PCWSTR {
        s.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()))
    }

    fn open(path: &str, access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Option<HKEY> {
        let mut key = HKEY::default();
        let r = unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, access, &mut key)
        };
        r.is_ok().then_some(key)
    }

    pub(super) fn open_read(path: &str) -> Option<HKEY> {
        open(path, KEY_READ)
    }

    fn open_for_write(path: &str) -> Option<HKEY> {
        let mut key = HKEY::default();
        let r = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(path),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
        };
        r.is_ok().then_some(key)
    }

    fn write(path: &str, name: Option<&str>, kind: REG_VALUE_TYPE, data: &[u8]) -> bool {
        let Some(key) = open_for_write(path) else {
            return false;
        };
        let name = name.map(HSTRING::from);
        unsafe {
            let ok = RegSetValueExW(key, pcwstr(&name), None, kind, Some(data)).is_ok();
            let _ = RegCloseKey(key);
            ok
        }
    }

    pub fn set_dword(path: &str, name: &str, value: u32) -> bool {
        write(path, Some(name), REG_DWORD, &value.to_le_bytes())
    }

    /// `name` None is the key's default value.
    pub fn set_sz(path: &str, name: Option<&str>, value: &str) -> bool {
        let mut bytes = Vec::with_capacity((value.len() + 1) * 2);
        bytes.extend(value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        write(path, name, REG_SZ, &bytes)
    }

    pub(super) fn get_dword_at(key: HKEY, subkey: Option<&str>, name: &str) -> Option<u32> {
        let subkey = subkey.map(HSTRING::from);
        let (mut value, mut size) = (0u32, 4u32);
        let r = unsafe {
            RegGetValueW(
                key,
                pcwstr(&subkey),
                &HSTRING::from(name),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut value).cast()),
                Some(&mut size),
            )
        };
        r.is_ok().then_some(value)
    }

    #[cfg(test)]
    pub fn get_dword(path: &str, name: &str) -> Option<u32> {
        get_dword_at(HKEY_CURRENT_USER, Some(path), name)
    }

    pub(super) fn get_sz_at(key: HKEY, subkey: Option<&str>, name: Option<&str>) -> Option<String> {
        let subkey = subkey.map(HSTRING::from);
        let name = name.map(HSTRING::from);
        let (psub, pname) = (pcwstr(&subkey), pcwstr(&name));
        let mut size = 0u32;
        unsafe {
            RegGetValueW(key, psub, pname, RRF_RT_REG_SZ, None, None, Some(&mut size)).ok().ok()?;
            let mut buf = vec![0u16; (size as usize).div_ceil(2)];
            RegGetValueW(
                key,
                psub,
                pname,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
            .ok()
            .ok()?;
            let len = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..len]))
        }
    }

    /// `name` None is the key's default value.
    pub fn get_sz(path: &str, name: Option<&str>) -> Option<String> {
        get_sz_at(HKEY_CURRENT_USER, Some(path), name)
    }

    pub fn key_exists(path: &str) -> bool {
        open(path, KEY_READ).is_some_and(|key| {
            unsafe {
                let _ = RegCloseKey(key);
            }
            true
        })
    }

    pub fn delete_value(path: &str, name: &str) {
        if let Some(key) = open(path, KEY_SET_VALUE) {
            unsafe {
                let _ = RegDeleteValueW(key, &HSTRING::from(name));
                let _ = RegCloseKey(key);
            }
        }
    }

    /// Deletes a key with everything below it. True when it is gone afterwards.
    pub fn delete_tree(path: &str) -> bool {
        let p = HSTRING::from(path);
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &p);
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &p);
        }
        !key_exists(path)
    }

    /// Deletes a key only if it has no subkeys and no values left.
    pub fn delete_if_empty(path: &str) {
        unsafe {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(tag: &str) -> String {
        format!(r"Software\Compurr-Test\app-unit-{tag}-{}", std::process::id())
    }

    #[test]
    fn a_missing_key_gives_the_defaults_and_writes_nothing() {
        let root = root("defaults");
        let s = Settings::load(&root);
        assert_eq!(s, Settings::defaults(&root));
        assert_eq!(s.get(PROFILE), 1);
        assert_eq!(s.get(BUDGET), 256);
        assert!(s.on(PINNED) && s.on(TOPMOST));
        assert_eq!((s.get(SIZE), s.get(POS_CORNER)), (96, 3));
        assert_eq!((s.get(POS_DX), s.get(POS_DY)), (24, 24));
        assert!(!reg::key_exists(&root));
    }

    #[test]
    fn settings_round_trip_in_a_test_namespace() {
        let root = root("roundtrip");
        let mut s = Settings::load(&root);
        s.set(PROFILE, 0);
        s.set(BUDGET, 128);
        assert_eq!(Settings::load(&root).get(BUDGET), 128);
        s.set(BUDGET, 1024);
        s.set(PINNED, 0);
        s.set(TOPMOST, 0);
        s.set(SIZE, 128);
        s.set(QUIET, 2);
        s.set(MOTION, 1);
        s.set(POS_CORNER, 0);
        s.set(POS_DX, 300);
        s.set(POS_DY, 7);
        s.set(ASSOC_DONE, 1);
        s.set_text(POS_MONITOR, r"\\.\DISPLAY1");
        s.set_text(EXE_PATH, r"C:\Tools\compurr.exe");
        // Values outside the contract are refused.
        s.set(BUDGET, 300);
        s.set(SIZE, 100);
        let back = Settings::load(&root);
        assert_eq!(back, s);
        assert_eq!(back.get(BUDGET), 1024);
        assert_eq!(reg::get_dword(&root, SIZE), Some(128));
        assert_eq!(reg::get_sz(&root, Some(POS_MONITOR)).as_deref(), Some(r"\\.\DISPLAY1"));

        // Only changed values are written: a value set to what it already is stays absent.
        let root2 = format!("{root}-2");
        let mut t = Settings::load(&root2);
        t.set(PROFILE, 1);
        assert!(!reg::key_exists(&root2));
        t.set(QUIET, 1);
        assert_eq!(reg::get_dword(&root2, QUIET), Some(1));
        assert_eq!(reg::get_dword(&root2, PROFILE), None);

        assert!(reg::delete_tree(&root));
        assert!(reg::delete_tree(&root2));
        assert_eq!(Settings::load(&root), Settings::defaults(&root));
    }

    #[test]
    fn out_of_range_values_in_the_registry_read_as_defaults() {
        let root = root("range");
        reg::set_dword(&root, SIZE, 77);
        reg::set_dword(&root, MOTION, 9);
        let s = Settings::load(&root);
        assert_eq!((s.get(SIZE), s.get(MOTION)), (96, 0));
        assert!(reg::delete_tree(&root));
    }
}
