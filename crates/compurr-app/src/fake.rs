//! Cargo feature `fake-worker` (development only, CONTRACTS.md 10): `compurr.exe --worker` reads
//! the paths from standard input and plays a scripted, protocol-correct job over about 5 s,
//! honouring `c`, `p` and `r`. `COMPURR_FAKE` picks the script: unset or `ok`; `warn` (two `W`
//! lines, exit 1); `fail` (an `E` line with code 4); `crash` (exit 0xC0000005 halfway, every time);
//! `crash-once` (crashes unless `--safe` is present). No file is read beyond its size, none is written.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use compurr_cli::events::{self, Event, Op};

const STEP: Duration = Duration::from_millis(100);
const CRASH: i32 = 0xC000_0005_u32 as i32;

struct Script {
    out: std::io::StdoutLock<'static>,
    cancel: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    crash: bool,
}

impl Script {
    fn emit(&mut self, event: Event) {
        let _ = writeln!(self.out, "{}", events::format(&event));
        let _ = self.out.flush();
    }

    /// One 100 ms step. Returns false when the job was cancelled.
    fn step(&mut self) -> bool {
        std::thread::sleep(STEP);
        while self.paused.load(Ordering::Relaxed) && !self.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        !self.cancel.load(Ordering::Relaxed)
    }

    fn cancelled(&mut self, src: &Path) -> u8 {
        self.emit(Event::Failed { code: 7, path: src.to_path_buf(), message: "cancelled".into() });
        7
    }

    /// Phase `phase` from 0 to `total` in `steps` steps; None when cancelled. Crashes halfway
    /// when the script says so.
    fn phase(&mut self, phase: u8, total: u64, steps: u64, out: u64) -> Option<()> {
        for n in 1..=steps {
            if !self.step() {
                return None;
            }
            if self.crash && n == steps / 2 {
                std::process::exit(CRASH);
            }
            self.emit(Event::Progress {
                phase,
                done: total * n / steps,
                total,
                out: out * n / steps,
            });
        }
        Some(())
    }
}

fn size_of_input(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| if m.is_dir() { 4096 } else { m.len() }).unwrap_or(0)
}

fn output_for(inputs: &[PathBuf]) -> PathBuf {
    let first = &inputs[0];
    let name = first
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Drive".into());
    let name = match inputs.len() {
        1 => format!("{name}.purr"),
        n => format!("{name} and {} more.purr", n - 1),
    };
    first.parent().unwrap_or(first).join(name)
}

pub fn run(args: &[OsString]) -> u8 {
    let script = std::env::var("COMPURR_FAKE").unwrap_or_default();
    let safe = args.iter().any(|a| a == "--safe");
    let stdin = std::io::stdin();
    let mut inputs = Vec::new();
    loop {
        let mut line = String::new();
        match stdin.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let line = line.trim_end_matches(['\r', '\n']);
                if line.is_empty() {
                    break;
                }
                inputs.push(events::decode_path(line));
            }
        }
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let paused = Arc::new(AtomicBool::new(false));
    {
        let (cancel, paused) = (cancel.clone(), paused.clone());
        std::thread::spawn(move || {
            for line in std::io::stdin().lines() {
                match line.as_deref().map(str::trim) {
                    Ok("c") => break,
                    Ok("p") => paused.store(true, Ordering::Relaxed),
                    Ok("r") => paused.store(false, Ordering::Relaxed),
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            // `c`, or the end of input: the parent is gone.
            cancel.store(true, Ordering::Relaxed);
        });
    }
    let mut s = Script {
        out: std::io::stdout().lock(),
        cancel,
        paused,
        crash: script == "crash" || (script == "crash-once" && !safe),
    };
    s.emit(Event::Hello { version: events::PROTOCOL });
    if inputs.is_empty() {
        s.emit(Event::Failed { code: 10, path: PathBuf::new(), message: "nothing to do".into() });
        return 10;
    }
    let started = Instant::now();
    let extract = inputs.iter().all(|p| compurr_core::is_archive(p));
    if extract {
        for src in &inputs {
            let total = size_of_input(src) * 2 + 1;
            s.emit(Event::Totals { files: 1, dirs: 0, bytes: total });
            if s.phase(compurr_core::PHASE_EXTRACTING, total, 20, total).is_none() {
                return s.cancelled(src);
            }
            let result = src.with_extension("");
            s.emit(Event::Done {
                op: Op::Extract,
                warnings: 0,
                fallbacks: 0,
                bytes_in: total / 2,
                bytes_out: total,
                files: 1,
                dirs: 0,
                ms: started.elapsed().as_millis() as u64,
                retried: false,
                src: src.clone(),
                path: result,
            });
        }
        return 0;
    }

    let src = inputs[0].clone();
    let total: u64 = inputs.iter().map(|p| size_of_input(p)).sum::<u64>().max(1);
    let out = total * 43 / 100;
    for n in 1..=3u64 {
        if !s.step() {
            return s.cancelled(&src);
        }
        s.emit(Event::Scanning { files: n, bytes: total * n / 3 });
    }
    s.emit(Event::Totals { files: inputs.len() as u64, dirs: 0, bytes: total });
    if s.phase(compurr_core::PHASE_PACKING, total, 30, out).is_none()
        || s.phase(compurr_core::PHASE_VERIFYING, total, 20, out).is_none()
    {
        return s.cancelled(&src);
    }
    match script.as_str() {
        "fail" => {
            let dest = src.parent().unwrap_or(&src).to_path_buf();
            s.emit(Event::Failed { code: 4, path: dest, message: "not enough space".into() });
            return 4;
        }
        "warn" => {
            for name in ["locked.txt", "gone.txt"] {
                s.emit(Event::Warning { kind: 1, code: 32, path: src.join(name) });
            }
        }
        _ => {}
    }
    let warnings = if script == "warn" { 2 } else { 0 };
    s.emit(Event::Done {
        op: Op::Compress,
        warnings,
        fallbacks: 0,
        bytes_in: total,
        bytes_out: out,
        files: inputs.len() as u64,
        dirs: 0,
        ms: started.elapsed().as_millis() as u64,
        retried: false,
        src,
        path: output_for(&inputs),
    });
    u8::from(warnings > 0)
}
