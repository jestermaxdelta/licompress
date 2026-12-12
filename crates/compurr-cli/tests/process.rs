//! `purr.exe` as a real child process: the Job Object, the standard handles and the worker protocol
//! over pipes. Each child gets a COMPURR_TEST name of its own, and its data folder is removed after.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use compurr_cli::events::{self, Event};

struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let dir = std::env::temp_dir().join(format!(
            "compurr-cli-{tag}-{}-{}",
            std::process::id(),
            next()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Tmp(dir)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn next() -> u32 {
    static N: AtomicU32 = AtomicU32::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

fn text(len: usize, seed: u64) -> Vec<u8> {
    const WORDS: [&str; 12] = [
        "loaf", "purr", "bread", "warm", "rain", "town", "river", "lamp", "stone", "baker",
        "quiet", "soft",
    ];
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(WORDS[(x >> 40) as usize % WORDS.len()].as_bytes());
        out.push(b' ');
    }
    out.truncate(len);
    out
}

/// A child `purr.exe` with a test name of its own; its data folder goes when this is dropped.
struct Purr {
    name: String,
}

impl Purr {
    fn new() -> Purr {
        Purr { name: format!("engine-t{}-{}", std::process::id(), next()) }
    }

    /// The `purr.exe` cargo built for this test, or the one COMPURR_PURR_EXE names (a release
    /// build, for the real-run checks).
    fn command(&self, args: &[&std::ffi::OsStr]) -> Command {
        let exe = std::env::var_os("COMPURR_PURR_EXE")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_purr").into());
        let mut c = Command::new(exe);
        c.args(args).env("COMPURR_TEST", &self.name);
        c
    }
}

impl Drop for Purr {
    fn drop(&mut self) {
        if let Some(base) = std::env::var_os("LOCALAPPDATA") {
            let _ = std::fs::remove_dir_all(Path::new(&base).join("Compurr-Test").join(&self.name));
        }
    }
}

/// Waits for the child; kills it and fails after `limit`.
fn finish(mut child: Child, limit: Duration) -> u8 {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code().unwrap_or(-1) as u8;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            panic!("purr.exe did not finish within {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A panic inside the engine (with the fault-injection feature the PURRPANI file panics in its
/// typed unit) prints its message from a worker thread while the main thread holds the locked
/// standard error. The process still finishes, and the file goes generic.
#[test]
fn a_panic_on_a_worker_thread_does_not_hang_the_process() {
    let t = Tmp::new("pani");
    let src = t.0.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("panics.bin"), [b"PURRPANI".as_slice(), &text(30_000, 1)].concat())
        .unwrap();
    std::fs::write(src.join("plain.txt"), text(200_000, 2)).unwrap();
    let purr = Purr::new();
    let out = t.0.join("x.purr");
    let child = purr
        .command(&[
            "c".as_ref(),
            "--json".as_ref(),
            "-o".as_ref(),
            out.as_os_str(),
            src.as_os_str(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The pipe is drained so the child never waits on a full pipe either.
    let mut child = child;
    let err = child.stderr.take().unwrap();
    let drain = std::thread::spawn(move || std::io::read_to_string(err).unwrap_or_default());
    assert_eq!(finish(child, Duration::from_secs(120)), 0);
    drain.join().unwrap();
    assert!(out.is_file());
}

/// One input that no one may open (share mode 0): exit 10 and no archive, part or journal left.
#[test]
fn a_locked_only_input_exits_10_and_writes_nothing() {
    use std::os::windows::fs::OpenOptionsExt;
    let t = Tmp::new("locked");
    let file = t.0.join("locked.txt");
    std::fs::write(&file, text(20_000, 3)).unwrap();
    let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
    let purr = Purr::new();
    let dest = t.0.join("out");
    std::fs::create_dir_all(&dest).unwrap();
    let out = dest.join("x.purr");
    let child = purr
        .command(&["c".as_ref(), "-o".as_ref(), out.as_os_str(), file.as_os_str()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert_eq!(finish(child, Duration::from_secs(60)), 10);
    drop(lock);
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
    let pending = Path::new(&std::env::var_os("LOCALAPPDATA").unwrap())
        .join("Compurr-Test")
        .join(&purr.name)
        .join("pending");
    assert_eq!(std::fs::read_dir(pending).map_or(0, |l| l.count()), 0);
}

/// The part file goes after `c`. A 60 s hang guard, because `cargo test` asserts on no timing
/// (PLAN 14); the 2 s gate is the ignored test below.
#[test]
fn worker_mode_over_pipes_parses_and_cancels() {
    pipes_case(Duration::from_secs(60));
}

/// The 2 s cancel gate of CONTRACTS 7 on the real process. Timing: run alone with `--ignored`.
#[test]
#[ignore]
fn worker_mode_over_pipes_parses_and_cancels_within_two_seconds() {
    pipes_case(Duration::from_secs(2));
}

fn pipes_case(limit: Duration) {
    let t = Tmp::new("pipes");
    let src = t.0.join("src");
    std::fs::create_dir_all(&src).unwrap();
    for i in 0..6 {
        std::fs::write(src.join(format!("part {i}.txt")), text(8 << 20, 10 + i)).unwrap();
    }
    let purr = Purr::new();
    let dest = t.0.join("out");
    let mut child = purr
        .command(&[
            "auto".as_ref(),
            "--events".as_ref(),
            "--stdin-paths".as_ref(),
            "-o".as_ref(),
            dest.as_os_str(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}\n", events::encode_path(&src)).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let reader = std::thread::spawn(move || {
        for line in stdout.lines() {
            let line = line.unwrap();
            let event = events::parse(&line).unwrap_or_else(|| panic!("unparsed line {line:?}"));
            if tx.send(event).is_err() {
                break;
            }
        }
    });
    let mut seen = Vec::new();
    // Cancel once packing is under way.
    loop {
        let e = rx.recv_timeout(Duration::from_secs(60)).expect("no progress line");
        let progress = matches!(e, Event::Progress { phase: 1, .. });
        seen.push(e);
        if progress {
            break;
        }
    }
    writeln!(stdin, "c").unwrap();
    let start = Instant::now();
    let parts = || std::fs::read_dir(&dest).map(|l| l.flatten().count()).unwrap_or(0);
    while parts() > 0 {
        assert!(start.elapsed() < limit, "part file still there");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(stdin);
    assert_eq!(finish(child, Duration::from_secs(60)), 7);
    reader.join().unwrap();
    seen.extend(rx.try_iter());
    assert_eq!(seen[0], Event::Hello { version: 1 });
    assert!(matches!(seen.last(), Some(Event::Failed { code: 7, .. })), "{seen:?}");
}
