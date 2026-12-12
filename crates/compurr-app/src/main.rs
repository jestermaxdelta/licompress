//! `compurr.exe`: the tray and widget shell (docs/plan/CONTRACTS.md section 10), and the worker
//! (`--worker`, section 8) that the shell starts for each job.

#![windows_subsystem = "windows"]

mod app;
mod drop;
#[cfg(feature = "fake-worker")]
mod fake;
mod instance;
mod jobs;
mod menu;
mod settings;
mod shell;
mod strings;
mod testhook;
mod tray;
mod widget;

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LPARAM, WPARAM};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_COPYDATA,
};
use windows::core::{HSTRING, PCWSTR};

use instance::Names;

/// How long a second instance looks for the first one's window, and how often.
const FIND_TRIES: u32 = 40;
const FIND_EVERY: Duration = Duration::from_millis(50);

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let code = match args.first().and_then(|a| a.to_str()) {
        Some("--worker") => worker(&args[1..]),
        Some("--version") => {
            version();
            0
        }
        Some("--unregister") => {
            unregister();
            0
        }
        Some("--tray") => start(Vec::new(), true),
        // The system dialogs and the folder window of a result, each in its own short-lived
        // process (menu.rs, shell.rs).
        Some("--pick") => menu::pick_process(args.get(1).and_then(|a| a.to_str())),
        Some("--note") => menu::note_process(),
        Some("--reveal") => shell::reveal_process(args.get(1)),
        _ => start(
            args.iter()
                .filter(|a| !a.is_empty())
                .map(|a| std::path::absolute(a).unwrap_or_else(|_| PathBuf::from(a)))
                .collect(),
            false,
        ),
    };
    std::process::exit(code);
}

#[cfg(not(feature = "fake-worker"))]
fn worker(args: &[OsString]) -> i32 {
    i32::from(compurr_cli::run_process(args))
}

#[cfg(feature = "fake-worker")]
fn worker(args: &[OsString]) -> i32 {
    i32::from(fake::run(args))
}

/// Prints the version to a pipe or file, or else to the console of the process that started us.
fn version() {
    let line = format!("{} {}\n", strings::PRODUCT, env!("CARGO_PKG_VERSION"));
    let piped = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }.is_ok_and(|h| !h.is_invalid());
    if piped {
        let _ = std::io::stdout().write_all(line.as_bytes());
    } else if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok()
        && let Ok(mut con) = std::fs::OpenOptions::new().write(true).open("CONOUT$")
    {
        let _ = con.write_all(line.as_bytes());
    }
}

/// Removes every registry value, key and shortcut Compurr can write (CONTRACTS.md 11). In a test
/// namespace only its own key exists, because shell entries are never written there.
pub fn unregister() {
    let names = Names::new(instance::test_name());
    settings::reg::delete_tree(&names.reg_root);
    if names.test.is_some() {
        settings::reg::delete_if_empty(r"Software\Compurr-Test");
    } else {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
        shell::remove_all(&shell::Base::real());
    }
}

/// Starts the app, or hands `paths` to the instance that is already running.
fn start(paths: Vec<PathBuf>, tray: bool) -> i32 {
    let names = Names::new(instance::test_name());
    // Held until the process ends.
    let mutex = unsafe { CreateMutexW(None, false, &HSTRING::from(&names.mutex)) };
    let running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if mutex.is_err() || running {
        // `--tray` (autostart) leaves a running instance as it is.
        return if tray { 0 } else { forward(&names, &paths) };
    }
    app::run(names, paths, tray)
}

/// Sends `paths` (empty: "show Loaf") to the running instance. 0 when it got them, else 1.
fn forward(names: &Names, paths: &[PathBuf]) -> i32 {
    let payload = instance::encode(paths);
    let cds = COPYDATASTRUCT {
        dwData: instance::FORWARD,
        cbData: (payload.len() * 2) as u32,
        lpData: payload.as_ptr() as *mut _,
    };
    let class = HSTRING::from(&names.main_class);
    for _ in 0..FIND_TRIES {
        if let Ok(hwnd) = unsafe { FindWindowW(&class, PCWSTR::null()) } {
            let mut result = 0usize;
            let sent = unsafe {
                SendMessageTimeoutW(
                    hwnd,
                    WM_COPYDATA,
                    WPARAM(0),
                    LPARAM(&raw const cds as isize),
                    SMTO_ABORTIFHUNG,
                    5_000,
                    Some(&mut result),
                )
            };
            return if sent.0 != 0 && result != 0 { 0 } else { 1 };
        }
        std::thread::sleep(FIND_EVERY);
    }
    1
}
