//! Shell entries of CONTRACTS.md 11.2, all per user and all reversible: autostart, the `.purr`
//! association, Send to and the right-click verb. The app never calls these in a test namespace;
//! the unit tests point them at a private registry path and folder through `Base`.

use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, IPersistFile,
};
use windows::Win32::UI::Shell::{
    FOLDERID_SendTo, IShellLinkW, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
    SHChangeNotify, SHGetKnownFolderPath, SHOpenFolderAndSelectItems, SHParseDisplayName,
    ShellLink,
};
use windows::core::{HSTRING, Interface};

use crate::settings::reg;
use crate::strings;

const PROGID: &str = "Compurr.Archive";
const KEY_NAME: &str = "Compurr";

/// Where the entries live: `HKCU\<software>\...` and the Send to folder.
pub struct Base {
    pub software: String,
    pub sendto: PathBuf,
    /// Tell Explorer about association changes (not in tests).
    pub notify: bool,
}

impl Base {
    pub fn real() -> Base {
        let sendto = unsafe { SHGetKnownFolderPath(&FOLDERID_SendTo, KF_FLAG_DEFAULT, None) }
            .map(|p| unsafe {
                use std::os::windows::ffi::OsStringExt;
                let path = PathBuf::from(std::ffi::OsString::from_wide(p.as_wide()));
                CoTaskMemFree(Some(p.0 as *const _));
                path
            })
            .unwrap_or_default();
        Base { software: "Software".into(), sendto, notify: true }
    }

    fn classes(&self) -> String {
        format!(r"{}\Classes", self.software)
    }

    fn run(&self) -> String {
        format!(r"{}\Microsoft\Windows\CurrentVersion\Run", self.software)
    }

    fn verb_keys(&self) -> [String; 2] {
        [
            format!(r"{}\Classes\*\shell\{KEY_NAME}", self.software),
            format!(r"{}\Classes\Directory\shell\{KEY_NAME}", self.software),
        ]
    }

    fn link(&self) -> PathBuf {
        self.sendto.join(format!("{KEY_NAME}.lnk"))
    }
}

/// The path of this executable as the shell entries quote it (without `\\?\`).
pub fn exe() -> String {
    let p = std::env::current_exe().unwrap_or_default();
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Entry {
    Autostart,
    Assoc,
    SendTo,
    Verb,
}

pub const ENTRIES: [Entry; 4] = [Entry::Autostart, Entry::Assoc, Entry::SendTo, Entry::Verb];

pub fn present(b: &Base, e: Entry) -> bool {
    match e {
        Entry::Autostart => reg::get_sz(&b.run(), Some(KEY_NAME)).is_some(),
        Entry::Assoc => {
            reg::get_sz(&format!(r"{}\Classes\.purr", b.software), None).as_deref() == Some(PROGID)
        }
        Entry::SendTo => b.link().is_file(),
        Entry::Verb => reg::key_exists(&format!(r"{}\Classes\*\shell\{KEY_NAME}", b.software)),
    }
}

/// Writes (`on`) or removes one entry. True when it is in the wanted state afterwards.
pub fn set(b: &Base, e: Entry, on: bool, exe: &str) -> bool {
    match (e, on) {
        (Entry::Autostart, true) => {
            reg::set_sz(&b.run(), Some(KEY_NAME), &format!("\"{exe}\" --tray"));
        }
        (Entry::Autostart, false) => reg::delete_value(&b.run(), KEY_NAME),
        (Entry::Assoc, true) => {
            let c = b.classes();
            reg::set_sz(&format!(r"{c}\.purr"), None, PROGID);
            reg::set_sz(&format!(r"{c}\{PROGID}\DefaultIcon"), None, &format!("\"{exe}\",0"));
            reg::set_sz(
                &format!(r"{c}\{PROGID}\shell\open\command"),
                None,
                &format!("\"{exe}\" \"%1\""),
            );
            assoc_changed(b);
        }
        (Entry::Assoc, false) => {
            let c = b.classes();
            if present(b, Entry::Assoc) {
                reg::delete_tree(&format!(r"{c}\.purr"));
            }
            reg::delete_tree(&format!(r"{c}\{PROGID}"));
            assoc_changed(b);
        }
        (Entry::SendTo, true) => {
            let _ = write_link(&b.link(), exe);
        }
        (Entry::SendTo, false) => {
            let _ = std::fs::remove_file(b.link());
        }
        (Entry::Verb, true) => {
            let cmd = format!("\"{exe}\" \"%1\"");
            for key in b.verb_keys() {
                reg::set_sz(&key, None, strings::VERB);
                reg::set_sz(&key, Some("MultiSelectModel"), "Player");
                reg::set_sz(&format!(r"{key}\command"), None, &cmd);
            }
        }
        (Entry::Verb, false) => {
            for key in b.verb_keys() {
                reg::delete_tree(&key);
            }
        }
    }
    present(b, e) == on
}

/// Removes every entry (the `--unregister` part that is not the settings key).
pub fn remove_all(b: &Base) {
    for e in ENTRIES {
        set(b, e, false, "");
    }
}

/// Points every entry that exists at `exe` (the executable moved since they were written).
pub fn repoint(b: &Base, exe: &str) {
    for e in ENTRIES {
        if present(b, e) {
            set(b, e, true, exe);
        }
    }
}

fn assoc_changed(b: &Base) {
    if b.notify {
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    }
}

fn write_link(path: &Path, exe: &str) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe))?;
        let file: IPersistFile = link.cast()?;
        file.Save(&HSTRING::from(path), true)
    }
}

/// Opens the folder that holds `path` in Explorer with `path` selected. False when it could not.
fn open_selected(path: &Path) -> bool {
    unsafe {
        let mut pidl = std::ptr::null_mut();
        if SHParseDisplayName(&HSTRING::from(path), None, &mut pidl, 0, None).is_err() {
            return false;
        }
        let opened = SHOpenFolderAndSelectItems(pidl, None, 0).is_ok();
        CoTaskMemFree(Some(pidl as *const _));
        opened
    }
}

/// `compurr.exe --reveal PATH`: the folder window of a result, asked for from a short-lived
/// process of its own (`jobs::reveal`), so the shell's folder code never loads into the app.
/// Exit code 0 when the folder opened, 1 when it could not, 2 without a path.
pub fn reveal_process(path: Option<&std::ffi::OsString>) -> i32 {
    let Some(path) = path else { return 2 };
    if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
        return 1;
    }
    i32::from(!open_selected(Path::new(path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_is_written_and_removed_again() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let root = format!(r"Software\Compurr-Test\app-unit-shell-{}", std::process::id());
        let folder =
            std::env::temp_dir().join(format!("compurr-app-unit-shell-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let b =
            Base { software: format!(r"{root}\Software"), sendto: folder.clone(), notify: false };
        let exe = r"C:\Tools\compurr.exe";
        for e in ENTRIES {
            assert!(!present(&b, e), "{e:?}");
            assert!(set(&b, e, true, exe), "{e:?}");
            assert!(present(&b, e), "{e:?}");
        }
        assert_eq!(
            reg::get_sz(&b.run(), Some(KEY_NAME)).as_deref(),
            Some(r#""C:\Tools\compurr.exe" --tray"#)
        );
        assert_eq!(
            reg::get_sz(&format!(r"{}\{PROGID}\shell\open\command", b.classes()), None).as_deref(),
            Some(r#""C:\Tools\compurr.exe" "%1""#)
        );
        let [file_verb, dir_verb] = b.verb_keys();
        for key in [&file_verb, &dir_verb] {
            assert_eq!(reg::get_sz(key, None).as_deref(), Some("Compress with Compurr"));
            assert_eq!(reg::get_sz(key, Some("MultiSelectModel")).as_deref(), Some("Player"));
        }
        repoint(&b, r"D:\New\compurr.exe");
        assert_eq!(
            reg::get_sz(&format!(r"{file_verb}\command"), None).as_deref(),
            Some(r#""D:\New\compurr.exe" "%1""#)
        );
        remove_all(&b);
        for e in ENTRIES {
            assert!(!present(&b, e), "{e:?}");
        }
        assert!(!reg::key_exists(&format!(r"{}\{PROGID}", b.classes())));
        assert!(reg::delete_tree(&root));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
