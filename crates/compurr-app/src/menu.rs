//! The one menu (PLAN.md 10.2), shared by the tray icon and a right click on Loaf, and the system
//! dialogs it opens: file pickers and a `TaskDialog` shown only when the user asks. The dialogs
//! run in a short-lived `compurr.exe --pick` or `--note` process (`jobs::helper`): loaded into the
//! app, the shell's dialog code would stay resident for good (about 9 MB after one picker).

use std::io::{Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::UI::Controls::{
    TASKDIALOGCONFIG, TDCBF_CLOSE_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION, TaskDialogIndirect,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, HMENU, MENU_ITEM_FLAGS, MF_CHECKED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW, SetForegroundWindow, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, WM_NULL,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::strings as s;

pub const RESULT: u16 = 100;
pub const COMPRESS_FILES: u16 = 101;
pub const COMPRESS_FOLDER: u16 = 102;
pub const EXTRACT: u16 = 103;
pub const PAUSE: u16 = 110;
pub const CANCEL: u16 = 111;
pub const PINNED: u16 = 120;
pub const TOPMOST: u16 = 121;
pub const BALANCED: u16 = 130;
pub const LIGHT: u16 = 131;
/// Keep the existing command IDs 139..=142 stable.
pub const MEMORY: u16 = 138;
/// 0 lets the engine choose from the PC's memory.
pub const MEMORY_MIB: [u32; 5] = [0, 128, 256, 512, 1024];
/// 150, 151, 152: 64, 96, 128 DIP.
pub const SIZE: u16 = 150;
pub const SIZE_DIP: [u32; 3] = [64, 96, 128];
/// 160, 161, 162: Quiet 0, 1, 2.
pub const QUIET: u16 = 160;
/// 170, 171, 172: Motion 0, 1, 2.
pub const MOTION: u16 = 170;
pub const AUTOSTART: u16 = 180;
pub const SENDTO: u16 = 181;
pub const VERB: u16 = 182;
pub const ASSOC: u16 = 183;
pub const REMOVE: u16 = 184;
pub const ABOUT: u16 = 190;
pub const EXIT: u16 = 191;

/// Everything the menu shows.
#[derive(Clone, Debug, Default)]
pub struct Model {
    pub result: Option<String>,
    pub job: bool,
    pub paused: bool,
    pub pinned: bool,
    pub topmost: bool,
    pub light: bool,
    pub budget_mib: u32,
    pub size_dip: u32,
    pub quiet: u32,
    pub motion: u32,
    pub autostart: bool,
    pub sendto: bool,
    pub verb: bool,
    pub assoc: bool,
}

const NO_FLAGS: MENU_ITEM_FLAGS = MENU_ITEM_FLAGS(0);

fn add(menu: HMENU, flags: MENU_ITEM_FLAGS, id: u16, text: &str) {
    unsafe {
        let _ = AppendMenuW(menu, MF_STRING | flags, usize::from(id), &HSTRING::from(text));
    }
}

fn check(on: bool) -> MENU_ITEM_FLAGS {
    if on { MF_CHECKED } else { NO_FLAGS }
}

fn separator(menu: HMENU) {
    unsafe {
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    }
}

fn submenu(parent: HMENU, text: &str, items: &[(u16, &str, bool)]) {
    unsafe {
        let Ok(sub) = CreatePopupMenu() else { return };
        for &(id, label, on) in items {
            add(sub, check(on), id, label);
        }
        let _ = AppendMenuW(parent, MF_POPUP, sub.0 as usize, &HSTRING::from(text));
    }
}

fn choices<'a, const N: usize>(
    base: u16,
    labels: &[&'a str; N],
    selected: usize,
) -> [(u16, &'a str, bool); N] {
    std::array::from_fn(|i| (base + i as u16, labels[i], i == selected))
}

fn build(m: &Model) -> windows::core::Result<HMENU> {
    let menu = unsafe { CreatePopupMenu()? };
    if let Some(result) = &m.result {
        add(menu, NO_FLAGS, RESULT, result);
        separator(menu);
    }
    for (id, label) in [
        (COMPRESS_FILES, s::MENU_COMPRESS_FILES),
        (COMPRESS_FOLDER, s::MENU_COMPRESS_FOLDER),
        (EXTRACT, s::MENU_EXTRACT),
    ] {
        add(menu, NO_FLAGS, id, label);
    }
    separator(menu);
    let idle = if m.job { NO_FLAGS } else { MF_GRAYED };
    add(menu, idle, PAUSE, if m.paused { s::MENU_RESUME } else { s::MENU_PAUSE });
    add(menu, idle, CANCEL, s::MENU_CANCEL);
    separator(menu);
    add(menu, check(m.pinned), PINNED, s::MENU_PINNED);
    add(menu, check(m.topmost), TOPMOST, s::MENU_TOPMOST);
    submenu(
        menu,
        s::MENU_MODE,
        &[(BALANCED, s::MENU_BALANCED, !m.light), (LIGHT, s::MENU_LIGHT, m.light)],
    );
    let mem = MEMORY_MIB.iter().position(|&v| v == m.budget_mib).unwrap_or(0);
    submenu(menu, s::MENU_MEMORY, &choices(MEMORY, &s::MENU_MEMORY_CHOICES, mem));

    let settings = unsafe { CreatePopupMenu()? };
    let size = SIZE_DIP.iter().position(|&v| v == m.size_dip).unwrap_or(1);
    submenu(settings, s::MENU_SIZE, &choices(SIZE, &s::MENU_SIZE_CHOICES, size));
    submenu(settings, s::MENU_QUIET, &choices(QUIET, &s::MENU_QUIET_CHOICES, m.quiet as usize));
    submenu(
        settings,
        s::MENU_ANIMATIONS,
        &choices(MOTION, &s::MENU_MOTION_CHOICES, m.motion as usize),
    );
    for (on, id, label) in [
        (m.autostart, AUTOSTART, s::MENU_AUTOSTART),
        (m.sendto, SENDTO, s::MENU_SENDTO),
        (m.verb, VERB, s::MENU_VERB),
        (m.assoc, ASSOC, s::MENU_ASSOC),
    ] {
        add(settings, check(on), id, label);
    }
    separator(settings);
    add(settings, NO_FLAGS, REMOVE, s::MENU_REMOVE);
    unsafe {
        let _ = AppendMenuW(menu, MF_POPUP, settings.0 as usize, &HSTRING::from(s::MENU_SETTINGS));
    }
    separator(menu);
    add(menu, NO_FLAGS, ABOUT, s::MENU_ABOUT);
    add(menu, NO_FLAGS, EXIT, s::MENU_EXIT);
    Ok(menu)
}

/// Shows the menu at a screen point and returns the chosen command (0 for none).
pub fn show(owner: HWND, x: i32, y: i32, m: &Model) -> u16 {
    let Ok(menu) = build(m) else { return 0 };
    unsafe {
        // Without this the menu does not close on a click elsewhere.
        let _ = SetForegroundWindow(owner);
        let cmd = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_RETURNCMD, x, y, None, owner, None);
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        cmd.0 as u16
    }
}

/// A system dialog with a close button, opened only on request.
fn message(main: &str, content: &str) {
    let title = HSTRING::from(s::PRODUCT);
    let main = HSTRING::from(main);
    let content = HSTRING::from(content);
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        // Esc, Alt+F4 and the title bar close it too.
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        dwCommonButtons: TDCBF_CLOSE_BUTTON,
        pszWindowTitle: PCWSTR(title.as_ptr()),
        pszMainInstruction: PCWSTR(main.as_ptr()),
        pszContent: if content.is_empty() { PCWSTR::null() } else { PCWSTR(content.as_ptr()) },
        ..Default::default()
    };
    unsafe {
        let _ = TaskDialogIndirect(&config, None, None, None);
    }
}

/// What standard input of `compurr.exe --note` holds: the main line, then the content (UTF-8).
pub fn note_input(main: &str, content: &str) -> Vec<u8> {
    format!("{main}\n{content}").into_bytes()
}

/// `compurr.exe --note`: the dialog of `note_input`, in its own process.
pub fn note_process() -> i32 {
    let mut text = String::new();
    let _ = std::io::stdin().read_to_string(&mut text);
    let (main, content) = text.split_once('\n').unwrap_or((&text, ""));
    message(main, content);
    0
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pick {
    Files,
    Folder,
    Archives,
}

impl Pick {
    /// The argument of `compurr.exe --pick`.
    pub fn arg(self) -> &'static str {
        match self {
            Pick::Files => "files",
            Pick::Folder => "folder",
            Pick::Archives => "archives",
        }
    }
}

/// `compurr.exe --pick files|folder|archives`: the system picker in its own process. The chosen
/// paths go to standard output in the forwarding format (`instance::encode`); nothing when the
/// user cancelled.
pub fn pick_process(arg: Option<&str>) -> i32 {
    let Some(what) =
        [Pick::Files, Pick::Folder, Pick::Archives].into_iter().find(|p| Some(p.arg()) == arg)
    else {
        return 2;
    };
    if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
        return 1;
    }
    let paths = pick(what);
    if paths.is_empty() {
        return 0;
    }
    let bytes: Vec<u8> =
        crate::instance::encode(&paths).iter().flat_map(|u| u.to_le_bytes()).collect();
    i32::from(std::io::stdout().write_all(&bytes).is_err())
}

/// The system file picker. Empty when the user cancelled.
fn pick(what: Pick) -> Vec<PathBuf> {
    let run = || -> windows::core::Result<Vec<PathBuf>> {
        unsafe {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let mut options = dialog.GetOptions()? | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM;
            if what == Pick::Folder {
                options |= FOS_PICKFOLDERS;
            }
            dialog.SetOptions(options)?;
            if what == Pick::Archives {
                let spec = [COMDLG_FILTERSPEC { pszName: w!("*.purr"), pszSpec: w!("*.purr") }];
                dialog.SetFileTypes(&spec)?;
            }
            dialog.Show(None)?;
            let items = dialog.GetResults()?;
            let mut out = Vec::new();
            for i in 0..items.GetCount()? {
                let name = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
                out.push(PathBuf::from(std::ffi::OsString::from_wide(name.as_wide())));
                CoTaskMemFree(Some(name.0 as *const _));
            }
            Ok(out)
        }
    };
    run().unwrap_or_default()
}
