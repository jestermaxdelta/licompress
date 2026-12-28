//! The whole command line of `purr.exe`, and the app's worker mode
//! (docs/plan/CONTRACTS.md section 8).

pub mod events;
mod sys;

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use compurr_core::format::EntryKind;
use compurr_core::{
    Control, Dest, Error, Options, PHASE_EXTRACTING, PHASE_PACKING, PHASE_SCANNING,
    PHASE_VERIFYING, Profile, Route, Summary, WarningKind,
};
use events::{Event, Op};

/// Section 8.1, word for word.
const HELP: &str = "\
purr c [options] PATH...        compress into one archive
purr x [-o DIR] ARCHIVE...      extract each archive
purr x --salvage [-o DIR] ARCHIVE...   save every undamaged file of a damaged archive into \"<name> salvaged\"
purr t ARCHIVE...               test each archive
purr l ARCHIVE                  list entries (path, size, route) as tab-separated text
purr auto [options] PATH...     what a drop does: extract each if every PATH is a .purr archive (by magic), else compress all
purr --version | --help

options for c and auto:
  --fast                quickest, and still smaller than ZIP (default)
  --balanced            smallest result, takes longer
  --budget MIB          job memory budget (default 0: 1/16 of the PC's memory, 256 to 1024)
  --threads N           worker threads (default automatic)
  --eco                 EcoQoS and half the workers
  --no-typed            generic lane only
  --safe                same as --no-typed --threads 1
  --no-verify           skip the verify pass (benchmark rows only; a usage error together with --events)
  -o PATH               c: output file. auto and x: destination folder
common:
  --budget MIB          also accepted by x and t: the memory budget for decoding
  --events              worker mode: protocol on stdout (8.2) instead of human text
  --json                one JSON object per finished operation on stdout (8.3) instead of human text
  --stdin-paths         read PATH lines from stdin (8.2) instead of the command line
";

const MIB: u64 = 1 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cmd {
    C,
    X,
    T,
    L,
    Auto,
}

#[derive(Debug)]
struct Args {
    cmd: Cmd,
    paths: Vec<PathBuf>,
    opts: Options,
    out: Option<PathBuf>,
    salvage: bool,
    events: bool,
    json: bool,
    stdin_paths: bool,
}

enum Parsed {
    Version,
    Help,
    Run(Args),
}

fn number(value: Option<&OsString>, name: &str) -> Result<u32, String> {
    value
        .and_then(|v| v.to_str())
        .and_then(|v| v.parse::<u32>().ok())
        .ok_or_else(|| format!("{name} needs a whole number"))
}

fn parse(args: &[OsString]) -> Result<Parsed, String> {
    let mut it = args.iter();
    let cmd = match it.next().map(|a| a.to_string_lossy()) {
        None => return Err("no command given".into()),
        Some(c) => match &*c {
            "c" => Cmd::C,
            "x" => Cmd::X,
            "t" => Cmd::T,
            "l" => Cmd::L,
            "auto" => Cmd::Auto,
            "--version" => return Ok(Parsed::Version),
            "--help" | "-h" | "/?" => return Ok(Parsed::Help),
            other => return Err(format!("unknown command {other}")),
        },
    };
    let mut a = Args {
        cmd,
        paths: Vec::new(),
        opts: Options { profile: Profile::Fast, ..Options::default() },
        out: None,
        salvage: false,
        events: false,
        json: false,
        stdin_paths: false,
    };
    let mut only_paths = false;
    while let Some(arg) = it.next() {
        let text = arg.to_string_lossy();
        if only_paths || !text.starts_with('-') || text == "-" {
            a.paths.push(PathBuf::from(arg));
            continue;
        }
        match &*text {
            "--" => only_paths = true,
            // `--light` is what 0.1.0 called it.
            "--fast" | "--light" => a.opts.profile = Profile::Fast,
            "--balanced" => a.opts.profile = Profile::Balanced,
            "--budget" => a.opts.budget_mib = number(it.next(), "--budget")?,
            "--threads" => a.opts.threads = number(it.next(), "--threads")?,
            "--eco" => a.opts.eco = true,
            "--no-typed" => a.opts.typed = false,
            "--safe" => {
                a.opts.typed = false;
                a.opts.threads = 1;
            }
            "--no-verify" => a.opts.verify = false,
            "-o" => a.out = Some(PathBuf::from(it.next().ok_or("-o needs a path")?)),
            "--events" => a.events = true,
            "--json" => a.json = true,
            "--stdin-paths" => a.stdin_paths = true,
            "--salvage" => a.salvage = true,
            other => return Err(format!("unknown option {other}")),
        }
    }
    if a.salvage && cmd != Cmd::X {
        return Err("--salvage goes with x only".into());
    }
    if a.events && !a.opts.verify {
        return Err("--no-verify cannot be used with --events".into());
    }
    if a.events && a.salvage {
        return Err("--salvage cannot be used with --events".into());
    }
    if a.events && a.json {
        return Err("--events and --json cannot be used together".into());
    }
    if a.events && cmd == Cmd::L {
        return Err("l has no worker mode".into());
    }
    if a.out.is_some() && matches!(cmd, Cmd::T | Cmd::L) {
        return Err("-o goes with c, x and auto".into());
    }
    if a.stdin_paths && !a.paths.is_empty() {
        return Err("--stdin-paths takes no paths on the command line".into());
    }
    if !a.stdin_paths && a.paths.is_empty() {
        return Err("no paths given".into());
    }
    if cmd == Cmd::L && (a.stdin_paths || a.paths.len() != 1) {
        return Err("l takes exactly one archive".into());
    }
    Ok(Parsed::Run(a))
}

/// The whole CLI, and the app's worker mode. `args` excludes the program name. Returns the exit code.
/// `stdin` is owned: with `--events` it moves to a detached reader thread (8.2). It is not read at
/// all unless `--events` or `--stdin-paths` is given.
pub fn run(
    args: &[OsString],
    stdin: Box<dyn BufRead + Send + 'static>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let a = match parse(args) {
        Ok(Parsed::Version) => {
            let _ = writeln!(stdout, "{}", env!("CARGO_PKG_VERSION"));
            return 0;
        }
        Ok(Parsed::Help) => {
            let _ = stdout.write_all(HELP.as_bytes());
            return 0;
        }
        Ok(Parsed::Run(a)) => a,
        Err(msg) => {
            // H is the first line of every --events session (8.2), a usage error included.
            if args.iter().any(|a| a == "--events") {
                let hello = events::format(&Event::Hello { version: events::PROTOCOL });
                let _ = writeln!(stdout, "{hello}");
                let _ = stdout.flush();
            }
            let _ =
                writeln!(stderr, "purr: {msg}\nRun \"purr --help\" for the commands and options.");
            return 2;
        }
    };
    let mut session =
        Session { out: stdout, err: stderr, events: a.events, json: a.json, archive: None };
    session.run(a, stdin)
}

/// Process entry of `purr.exe` and of `compurr.exe --worker`: puts the process into its own Job
/// Object (the memory limit of 8.4), installs the Ctrl+C handler, then calls `run` with
/// `Box::new(BufReader::new(std::io::stdin()))` and the locked standard output and error.
pub fn run_process(args: &[OsString]) -> u8 {
    sys::OWN_PROCESS.store(true, Ordering::Relaxed);
    let in_job = sys::enter_job();
    sys::install_ctrl_c();
    let stdin = Box::new(BufReader::new(std::io::stdin()));
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    if !in_job {
        let _ =
            writeln!(stderr, "purr: could not create a job object; running without a memory limit");
    }
    let code = run(args, stdin, &mut stdout, &mut stderr);
    let _ = stdout.flush();
    code
}

enum Job {
    Compress(Vec<PathBuf>),
    Extract(PathBuf),
    Test(PathBuf),
    List(PathBuf),
}

struct Session<'a> {
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
    events: bool,
    json: bool,
    /// Profile id and `decode_need` of the archive being extracted or tested.
    archive: Option<(u8, u64)>,
}

/// What the ticker printed last.
#[derive(Default)]
struct Ticks {
    scan: Option<(u64, u64)>,
    totals: bool,
    progress: Option<(u8, u64, u64, u64)>,
}

impl Session<'_> {
    fn line(&mut self, text: &str) {
        let _ = self.out.write_all(text.as_bytes());
        let _ = self.out.write_all(b"\n");
        let _ = self.out.flush();
    }

    fn event(&mut self, e: &Event) {
        let text = events::format(e);
        self.line(&text);
    }

    fn run(&mut self, mut a: Args, mut stdin: Box<dyn BufRead + Send + 'static>) -> u8 {
        let ctl = Arc::new(Control::new());
        if self.events {
            self.event(&Event::Hello { version: events::PROTOCOL });
        }
        let mut paths = std::mem::take(&mut a.paths);
        if a.stdin_paths {
            loop {
                let mut line = String::new();
                match stdin.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let l = line.trim_end_matches(['\r', '\n']);
                        if l.is_empty() {
                            break;
                        }
                        paths.push(events::decode_path(l));
                    }
                }
            }
            if paths.is_empty() {
                let _ = writeln!(self.err, "purr: no paths on standard input");
                return 2;
            }
        }
        if self.events {
            // The parent's commands: c cancel, p pause, r resume; end of input means it is gone.
            let ctl = Arc::clone(&ctl);
            std::thread::spawn(move || {
                let mut line = String::new();
                loop {
                    line.clear();
                    match stdin.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => match line.trim() {
                            "c" => ctl.cancel.store(true, Ordering::Relaxed),
                            "p" => ctl.paused.store(true, Ordering::Relaxed),
                            "r" => ctl.paused.store(false, Ordering::Relaxed),
                            _ => {}
                        },
                    }
                }
                ctl.cancel.store(true, Ordering::Relaxed);
            });
        } else {
            drop(stdin);
        }
        let paths: Vec<PathBuf> =
            paths.into_iter().map(|p| std::path::absolute(&p).unwrap_or(p)).collect();
        let jobs: Vec<Job> = match a.cmd {
            Cmd::C => vec![Job::Compress(paths)],
            Cmd::X => paths.into_iter().map(Job::Extract).collect(),
            Cmd::T => paths.into_iter().map(Job::Test).collect(),
            Cmd::L => paths.into_iter().map(Job::List).collect(),
            Cmd::Auto => {
                if paths.iter().all(|p| compurr_core::is_archive(p)) {
                    paths.into_iter().map(Job::Extract).collect()
                } else {
                    vec![Job::Compress(paths)]
                }
            }
        };
        let mut code = 0;
        for job in &jobs {
            if sys::CTRL_C.load(Ordering::Relaxed) {
                ctl.cancel.store(true, Ordering::Relaxed);
            }
            let c = self.job(job, &a, &ctl);
            code = code.max(c);
            if c == 7 {
                break;
            }
        }
        code
    }

    fn job(&mut self, job: &Job, a: &Args, ctl: &Control) -> u8 {
        ctl.reset_progress();
        let opts = &a.opts;
        let b = compurr_core::budget_bytes(opts);
        let (op, src) = match job {
            Job::Compress(p) => (Op::Compress, &p[0]),
            Job::Extract(p) => (Op::Extract, p),
            Job::Test(p) => (Op::Test, p),
            Job::List(p) => {
                // `l` reads only the index: the limit for reading one (8.4).
                sys::set_job_limit((b * 5 / 4).max(1536 * MIB));
                return self.list(p);
            }
        };
        // The memory limit of 8.4, first while the index is read, then from its stated need.
        let archive = if op == Op::Compress {
            None
        } else {
            sys::set_job_limit((b * 5 / 4).max(1536 * MIB));
            match compurr_core::Archive::open(src) {
                Ok(ar) => Some(ar),
                Err(e) => return self.failed(op, src, e, a),
            }
        };
        self.archive = archive.as_ref().map(compurr_core::Archive::requirements);
        sys::set_job_limit(b.max(self.archive.map_or(0, |(_, need)| need)) * 5 / 4);
        let dest = match (&a.out, op) {
            (Some(o), Op::Compress) if a.cmd == Cmd::C => Dest::File(o.clone()),
            (Some(o), _) => Dest::Dir(o.clone()),
            (None, _) => Dest::Auto,
        };
        let result = std::thread::scope(|s| {
            let (finished, completion) = std::sync::mpsc::channel::<()>();
            let handle = s.spawn(move || {
                // Closing this channel wakes the progress loop even before the thread exits.
                let _notify = finished;
                match (job, archive) {
                    (Job::Compress(p), None) => compurr_core::compress(p, &dest, opts, ctl),
                    (Job::Extract(_), Some(ar)) => ar.extract(&dest, opts, ctl, a.salvage),
                    (Job::Test(_), Some(ar)) => ar.test(opts, ctl),
                    _ => Err(Error::Internal("invalid archive job")),
                }
            });
            let mut ticks = Ticks::default();
            let mut hurried = false;
            loop {
                if sys::CTRL_C.load(Ordering::Relaxed) {
                    ctl.cancel.store(true, Ordering::Relaxed);
                }
                if !hurried && ctl.cancel.load(Ordering::Relaxed) {
                    sys::hurry();
                    hurried = true;
                }
                if self.events {
                    self.tick(ctl, &mut ticks);
                }
                if !matches!(
                    completion.recv_timeout(Duration::from_millis(100)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    break;
                }
            }
            if self.events {
                self.tick(ctl, &mut ticks);
            }
            handle.join().unwrap_or(Err(Error::Internal("the operation panicked")))
        });
        match result {
            Ok(summary) => self.done(op, src, &summary, a),
            Err(e) => self.failed(op, src, e, a),
        }
    }

    fn tick(&mut self, ctl: &Control, t: &mut Ticks) {
        let phase = ctl.phase.load(Ordering::Relaxed);
        let total = ctl.total.load(Ordering::Relaxed);
        if phase == PHASE_SCANNING {
            let now = (ctl.files.load(Ordering::Relaxed), total);
            if now.0 > 0 && t.scan != Some(now) {
                t.scan = Some(now);
                self.event(&Event::Scanning { files: now.0, bytes: now.1 });
            }
            return;
        }
        if !t.totals {
            t.totals = true;
            self.event(&Event::Totals {
                files: ctl.files.load(Ordering::Relaxed),
                dirs: ctl.dirs.load(Ordering::Relaxed),
                bytes: total,
            });
        }
        let done = match phase {
            // Every chunk is read back and checked right after it is packed.
            PHASE_PACKING => {
                let (packed, verified) = (&ctl.packed, &ctl.verified);
                (3 * packed.load(Ordering::Relaxed) + verified.load(Ordering::Relaxed)) / 4
            }
            PHASE_EXTRACTING => ctl.packed.load(Ordering::Relaxed),
            PHASE_VERIFYING => ctl.verified.load(Ordering::Relaxed),
            _ => return,
        };
        let now = (phase, done, total, ctl.written.load(Ordering::Relaxed));
        if t.progress != Some(now) {
            t.progress = Some(now);
            self.event(&Event::Progress { phase: now.0, done: now.1, total: now.2, out: now.3 });
        }
    }

    fn list(&mut self, archive: &Path) -> u8 {
        let index = match compurr_core::list(archive) {
            Ok(i) => i,
            Err(e) => {
                let _ = writeln!(self.err, "purr: {e}");
                return e.exit_code();
            }
        };
        let routes = compurr_core::file_routes(&index);
        // One row at a time: only one full path exists at any moment, however many entries the
        // index holds and however deep its tree is.
        let mut out = std::io::BufWriter::with_capacity(64 << 10, &mut *self.out);
        for (i, e) in index.entries.iter().enumerate() {
            let path = index.entry_path(i as u32);
            let row = match (e.kind, routes[i]) {
                (EntryKind::Dir, _) => writeln!(out, "{path}\t0\tdir"),
                (EntryKind::File, r) => {
                    writeln!(out, "{path}\t{}\t{}", e.size, r.unwrap_or(Route::Generic).name())
                }
            };
            // The reader went away (a closed pipe): nothing more to say.
            if row.is_err() {
                break;
            }
        }
        let _ = out.flush();
        0
    }

    fn done(&mut self, op: Op, src: &Path, s: &Summary, a: &Args) -> u8 {
        let damaged: Vec<&Path> = s
            .warnings
            .iter()
            .filter(|w| w.kind == WarningKind::Damaged)
            .map(|w| w.path.as_path())
            .collect();
        let code = if a.salvage {
            if damaged.is_empty() { 0 } else { 5 }
        } else if s.warning_count > 0 {
            1
        } else {
            0
        };
        if self.events {
            for w in &s.warnings {
                let (kind, code) = w.kind.code();
                self.event(&Event::Warning { kind, code, path: w.path.clone() });
            }
            self.event(&Event::Done {
                op,
                warnings: s.warning_count,
                fallbacks: s.fallbacks,
                bytes_in: s.bytes_in,
                bytes_out: s.bytes_out,
                files: s.files,
                dirs: s.dirs,
                ms: s.elapsed_ms,
                retried: s.retried_without_typed,
                src: src.to_owned(),
                path: s.output.clone(),
            });
        } else if self.json {
            let line = json_done(op, s, code, a, &damaged, self.archive);
            self.line(&line);
        } else {
            for w in &s.warnings {
                let _ = writeln!(self.err, "warning: {}: {}", describe(w.kind), w.path.display());
            }
            if s.warning_count > s.warnings.len() as u64 {
                let _ = writeln!(
                    self.err,
                    "warning: {} more warnings not shown",
                    s.warning_count - s.warnings.len() as u64
                );
            }
            let text = human(op, s, a.salvage, damaged.len());
            self.line(&text);
        }
        code
    }

    fn failed(&mut self, op: Op, src: &Path, e: Error, a: &Args) -> u8 {
        let code = e.exit_code();
        let path = e.path().map_or_else(|| src.to_owned(), Path::to_owned);
        if self.events {
            self.event(&Event::Failed { code, path, message: e.to_string() });
        } else if self.json {
            let line = format!(
                "{{\"op\":\"{}\",{}\"status\":\"error\",\"exit\":{code},\"path\":{},\"message\":{}}}",
                op_letter(op),
                if a.salvage { "\"salvage\":true," } else { "" },
                json_str(&path.to_string_lossy()),
                json_str(&e.to_string())
            );
            self.line(&line);
        } else {
            let _ = writeln!(self.err, "purr: {e}");
            if let Error::Corrupt { entries, .. } | Error::VerifyFailed { entries } = &e {
                for entry in entries.iter().take(20) {
                    let _ = writeln!(self.err, "  {entry}");
                }
            }
        }
        code
    }
}

fn op_letter(op: Op) -> char {
    match op {
        Op::Compress => 'c',
        Op::Extract => 'x',
        Op::Test => 't',
    }
}

fn describe(kind: WarningKind) -> String {
    match kind {
        WarningKind::Unreadable(code) => format!("could not read (Windows error {code}), left out"),
        WarningKind::ChangedWhileReading => "changed while it was read, stored as read".into(),
        WarningKind::ReparsePointSkipped => "link, junction or mount point, not followed".into(),
        WarningKind::DuplicateName => "name already taken, stored with a number".into(),
        WarningKind::NameSanitised => "name Windows cannot hold, changed".into(),
        WarningKind::MetadataNotApplied(code) => {
            format!("time or attributes not restored (Windows error {code})")
        }
        WarningKind::OutputSkipped => "the archive itself, left out".into(),
        WarningKind::Damaged => "damaged, left out".into(),
    }
}

fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 { format!("{bytes} bytes") } else { format!("{v:.1} {}", UNITS[u]) }
}

fn human(op: Op, s: &Summary, salvage: bool, damaged: usize) -> String {
    let what = format!("{} files and {} folders", s.files, s.dirs);
    match op {
        Op::Compress => format!(
            "Compressed {what} into {}: {} from {}, {}% saved.",
            s.output.display(),
            size(s.bytes_out),
            size(s.bytes_in),
            s.saved_percent()
        ),
        Op::Extract if salvage => format!(
            "Saved {what} into {}; {damaged} damaged files were left out.",
            s.output.display()
        ),
        Op::Extract => {
            format!("Extracted {what} into {} ({}).", s.output.display(), size(s.bytes_out))
        }
        Op::Test => format!("{} is intact: {what}, {}.", s.output.display(), size(s.bytes_out)),
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `archive`: profile id and decode need of the archive of an `x` or `t` line.
fn json_done(
    op: Op,
    s: &Summary,
    code: u8,
    a: &Args,
    damaged: &[&Path],
    archive: Option<(u8, u64)>,
) -> String {
    let o = &a.opts;
    let fast = match archive {
        Some((profile, _)) => profile == 0,
        None => o.profile == Profile::Fast,
    };
    let need = archive.map_or(String::new(), |(_, n)| format!("\"decode_need_bytes\":{n},"));
    // Only `c` runs typed encoders.
    let unit = if op == Op::Compress {
        format!("\"typed_unit_max_ms\":{},", s.typed_unit_max_ms)
    } else {
        String::new()
    };
    let routes: Vec<String> = s
        .routes
        .iter()
        .map(|r| {
            format!(
                "{{\"route\":\"{}\",\"files\":{},\"bytes_in\":{},\"bytes_out\":{}}}",
                r.route.name(),
                r.files,
                r.bytes_in,
                r.bytes_out
            )
        })
        .collect();
    let mut text = format!(
        "{{\"op\":\"{}\",{}\"status\":\"ok\",\"exit\":{code},\"output\":{},\"files\":{},\"dirs\":{},\
         \"bytes_in\":{},\"bytes_out\":{},\"warnings\":{},\"fallbacks\":{},\"retried_without_typed\":{},\
         \"pack_ms\":{},\"verify_ms\":{},\"elapsed_ms\":{},{unit}\"peak_commit_bytes\":{},{need}\"version\":\"{}\",\
         \"options\":{{\"profile\":\"{}\",\"budget_mib\":{},\"threads\":{},\"eco\":{},\"verify\":{},\"typed\":{}}},\
         \"routes\":[{}]",
        op_letter(op),
        if a.salvage { "\"salvage\":true," } else { "" },
        json_str(&s.output.to_string_lossy()),
        s.files,
        s.dirs,
        s.bytes_in,
        s.bytes_out,
        s.warning_count,
        s.fallbacks,
        s.retried_without_typed,
        s.pack_ms,
        s.verify_ms,
        s.elapsed_ms,
        sys::peak_commit(),
        env!("CARGO_PKG_VERSION"),
        if fast { "fast" } else { "balanced" },
        compurr_core::budget_bytes(o) >> 20,
        compurr_core::workers(o),
        o.eco,
        o.verify,
        o.typed,
        routes.join(",")
    );
    if a.salvage {
        let list: Vec<String> =
            damaged.iter().take(1000).map(|p| json_str(&p.to_string_lossy())).collect();
        text.push_str(&format!(",\"damaged\":[{}]", list.join(",")));
    }
    text.push('}');
    text
}

#[cfg(test)]
mod tests;
