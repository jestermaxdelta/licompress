//! The job runner (CONTRACTS.md 10, "Jobs"). One job runs at a time; each is one
//! `compurr.exe --worker auto --events --stdin-paths ...` process inside a Job Object that kills it
//! when the app goes away. A reader thread turns its standard output into `Msg`s for the UI thread.
//!
//! `Session` is the pure part: what the protocol said about each input, the ring mapping, and the
//! worker exit table. Everything that touches a process is in `Worker`.

use std::borrow::Cow;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::os::windows::process::{ChildExt, CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;

use compurr_cli::events::{self, Event};
use compurr_mascot::Input;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED, ResumeThread};
use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

use crate::strings::{self, Text, Work};

/// What a session does, decided before the worker starts (the same rule as `purr auto`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Compress,
    Extract,
}

impl Kind {
    /// Extract when every input is a `.purr` archive by magic, else compress.
    pub fn of(inputs: &[PathBuf]) -> Kind {
        if !inputs.is_empty() && inputs.iter().all(|p| compurr_core::is_archive(p)) {
            Kind::Extract
        } else {
            Kind::Compress
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Done {
        bytes_in: u64,
        bytes_out: u64,
        warnings: u64,
        retried: bool,
        path: PathBuf,
    },
    Failed {
        code: u8,
        path: PathBuf,
        message: String,
    },
    /// The worker died with this operation in flight (and, for compress, also in safe mode).
    Died,
}

/// One operation of a session: the whole input list for compress, one archive for extract.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub src: PathBuf,
    pub outcome: Option<Outcome>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Next {
    Finished,
    /// Start a new worker for `worker_inputs()`, with `--safe` when `safe` is set.
    Restart,
}

/// At most this many warning paths are kept for the details dialog.
pub const KEEP_WARNINGS: usize = 50;

#[derive(Debug)]
pub struct Session {
    pub kind: Kind,
    pub inputs: Vec<PathBuf>,
    pub skipped: usize,
    pub items: Vec<Item>,
    pub safe: bool,
    pub cancelled: bool,
    pub warnings: Vec<String>,
    /// The ring fraction and phase of the last `P` line, for the tooltip.
    pub progress: Option<(Work, f32)>,
    totals_seen: bool,
}

/// The ring mapping of section 10: packing, which reads every part back as it goes, 0 to
/// 0.97, the last check 0.97 to 1 (lighter colour),
/// extracting 0 to 1. None for a phase without a ring.
pub fn ring(phase: u8, done: u64, total: u64) -> Option<(f32, bool)> {
    let r = if total == 0 { 0.0 } else { (done as f64 / total as f64).clamp(0.0, 1.0) as f32 };
    match phase {
        compurr_core::PHASE_PACKING => Some((0.97 * r, false)),
        compurr_core::PHASE_VERIFYING => Some((0.97 + 0.03 * r, true)),
        compurr_core::PHASE_EXTRACTING => Some((r, false)),
        _ => None,
    }
}

/// floor((1 - out / in) x 100); 0 when nothing was saved or `bytes_in` is 0.
pub fn saved_percent(bytes_in: u64, bytes_out: u64) -> u8 {
    if bytes_in == 0 || bytes_out >= bytes_in {
        return 0;
    }
    (u128::from(bytes_in - bytes_out) * 100 / u128::from(bytes_in)) as u8
}

/// What the UI shows once a session has finished.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// What Loaf is fed, in order.
    pub inputs: Vec<Input>,
    pub text: Option<Text>,
    /// The published result the pill and the result line open (first successful operation).
    pub open: Option<PathBuf>,
    pub failed: bool,
    pub warning_count: u64,
    pub warnings: Vec<String>,
    /// The safe-mode line of section 15 belongs in the report (only when nothing failed).
    pub safe_note: bool,
    /// A compress finished: the `.purr` association may now be written.
    pub archived: bool,
    /// The user cancelled the session (operations that had finished are still reported).
    pub cancelled: bool,
}

fn warning_line(kind: u8, code: u32, path: &Path) -> String {
    let reason = match kind {
        1 => "Skipped: cannot read. Retry when readable",
        2 => "Stored while changing. Retry from a stable copy",
        3 => "Skipped link or junction. Select the original",
        4 => "Stored with a numbered name",
        5 => "Renamed for Windows compatibility",
        6 => "Metadata could not be restored",
        7 => "Skipped the output archive itself",
        8 => "Skipped damaged file. Try a backup",
        _ => "Check the result before relying on this file",
    };
    format!("[W{kind}/{code}] {reason} — {}", path.display())
}

impl Report {
    pub fn warning_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.warning_count > 0 {
            lines.push(format!(
                "Warnings recorded — {}. Press Ctrl+C to copy this local review list.",
                self.warning_count
            ));
            let omitted = self.warning_count.saturating_sub(self.warnings.len() as u64);
            if omitted > 0 {
                lines.push(format!(
                    "{omitted} more omitted. Review the input folder before retrying."
                ));
            }
        }
        lines.extend(self.warnings.iter().cloned());
        lines
    }

    /// Test hook counter 13: bit 0 failed, bit 1 safe-mode note, bit 2 warnings, bit 3 cancelled.
    pub fn flags(&self) -> u32 {
        u32::from(self.failed)
            | u32::from(self.safe_note) << 1
            | u32::from(self.warning_count > 0) << 2
            | u32::from(self.cancelled) << 3
    }
}

impl Session {
    pub fn new(kind: Kind, inputs: Vec<PathBuf>) -> Session {
        let count = match kind {
            Kind::Compress => inputs.len().min(1),
            Kind::Extract => inputs.len(),
        };
        let items =
            inputs[..count].iter().map(|src| Item { src: src.clone(), outcome: None }).collect();
        Session {
            kind,
            inputs,
            skipped: 0,
            items,
            safe: false,
            cancelled: false,
            warnings: Vec::new(),
            progress: None,
            totals_seen: false,
        }
    }

    /// The paths the next worker gets: every input for compress, the archives without a result
    /// for extract.
    pub fn worker_inputs(&self) -> Vec<PathBuf> {
        match self.kind {
            Kind::Compress => self.inputs.clone(),
            Kind::Extract => {
                self.items.iter().filter(|i| i.outcome.is_none()).map(|i| i.src.clone()).collect()
            }
        }
    }

    fn next_open(&mut self) -> Option<&mut Item> {
        self.items.iter_mut().find(|i| i.outcome.is_none())
    }

    /// Book-keeping for one protocol line; returns the mascot input it causes, if any.
    pub fn on_event(&mut self, event: &Event) -> Option<Input> {
        match event {
            Event::Totals { .. } => {
                self.totals_seen = true;
                None
            }
            Event::Progress { phase, done, total, .. } => {
                if !self.totals_seen {
                    return Some(Input::JobProgress { fraction: None, verifying: false });
                }
                let (fraction, verifying) = ring(*phase, *done, *total)?;
                let work = match (*phase, verifying) {
                    (compurr_core::PHASE_EXTRACTING, _) => Work::Extracting,
                    (_, true) => Work::Checking,
                    _ => Work::Compressing,
                };
                self.progress = Some((work, fraction));
                Some(Input::JobProgress { fraction: Some(fraction), verifying })
            }
            Event::Warning { path, kind, code } => {
                if self.warnings.len() < KEEP_WARNINGS {
                    self.warnings.push(warning_line(*kind, *code, path));
                }
                None
            }
            Event::Done { warnings, bytes_in, bytes_out, retried, src, path, .. } => {
                let outcome = Outcome::Done {
                    bytes_in: *bytes_in,
                    bytes_out: *bytes_out,
                    warnings: *warnings,
                    retried: *retried,
                    path: path.clone(),
                };
                // The D line names its input; the groups also come in input order.
                let by_src = self.items.iter().position(|i| i.outcome.is_none() && &i.src == src);
                let item = match by_src {
                    Some(n) => Some(&mut self.items[n]),
                    None => self.next_open(),
                };
                if let Some(item) = item {
                    item.outcome = Some(outcome);
                }
                self.totals_seen = false;
                None
            }
            Event::Failed { code, path, message } => {
                if *code == 7 {
                    self.cancelled = true;
                } else if let Some(item) = self.next_open() {
                    item.outcome = Some(Outcome::Failed {
                        code: *code,
                        path: path.clone(),
                        message: message.clone(),
                    });
                }
                self.totals_seen = false;
                None
            }
            Event::Hello { .. } | Event::Scanning { .. } => None,
        }
    }

    /// The worker exit table of section 10. `code` is the process exit code (None if unknown).
    /// Returns what to do next and whether `clean_stale_parts()` must run now.
    pub fn on_exit(&mut self, code: Option<i32>) -> (Next, bool) {
        self.totals_seen = false;
        self.progress = None;
        if self.cancelled || code == Some(7) {
            self.cancelled = true;
            return (Next::Finished, false);
        }
        let Some(first) = self.items.iter().position(|i| i.outcome.is_none()) else {
            return (Next::Finished, false);
        };
        // The worker ended with work unfinished: a crash, the memory limit, or a kill.
        match self.kind {
            Kind::Compress if !self.safe => {
                self.safe = true;
                (Next::Restart, true)
            }
            Kind::Compress => {
                self.items[first].outcome = Some(Outcome::Died);
                (Next::Finished, true)
            }
            Kind::Extract => {
                self.items[first].outcome = Some(Outcome::Died);
                let more = self.items.iter().any(|i| i.outcome.is_none());
                (if more { Next::Restart } else { Next::Finished }, true)
            }
        }
    }

    /// What the UI shows for a finished session.
    pub fn report(&self) -> Report {
        let mut report = Report {
            warnings: self.warnings.clone(),
            cancelled: self.cancelled,
            ..Report::default()
        };
        if self.cancelled && self.items.iter().all(|i| i.outcome.is_none()) {
            // Nothing was created and there is nothing to show: the job ends and Loaf returns
            // to Sit (`Acknowledge` alone would leave it working). Archives that finished before
            // a cancel keep their results, reported below.
            report.inputs =
                vec![Input::JobDone { saved_percent: None, warnings: false }, Input::Acknowledge];
            return report;
        }
        let extracting = self.kind == Kind::Extract;
        let mut retried_any = false;
        let mut first_done: Option<(u64, u64, &Path)> = None;
        for item in &self.items {
            match &item.outcome {
                Some(Outcome::Done { bytes_in, bytes_out, warnings, retried, path }) => {
                    report.warning_count += warnings;
                    retried_any |= retried;
                    if first_done.is_none() {
                        first_done = Some((*bytes_in, *bytes_out, path));
                    }
                }
                Some(Outcome::Failed { code, path, message }) if !report.failed => {
                    report.failed = true;
                    report.text =
                        Some(strings::failure(*code, path, message, &self.inputs, extracting));
                }
                Some(Outcome::Died) if !report.failed => {
                    report.failed = true;
                    report.text = Some(if extracting {
                        strings::died_extracting(&item.src)
                    } else {
                        strings::died_compressing()
                    });
                }
                _ => {}
            }
        }
        if self.skipped > 0 {
            report.warnings.insert(
                0,
                format!(
                    "{} accepted, {} skipped. Save unsupported items to disk first.",
                    self.inputs.len(),
                    self.skipped
                ),
            );
            report.warning_count += 1;
        }
        report.open = first_done.map(|(_, _, p)| p.to_path_buf());
        if report.failed {
            report.inputs = vec![Input::JobFailed];
            return report;
        }
        let Some((bytes_in, bytes_out, path)) = first_done else {
            report.inputs = vec![Input::JobFailed];
            report.failed = true;
            report.text = Some(strings::died_compressing());
            return report;
        };
        let warnings = report.warning_count > 0;
        let saved = (!extracting).then(|| saved_percent(bytes_in, bytes_out));
        report.archived = !extracting;
        // "The archive is complete and was checked" is said only when nothing failed.
        report.safe_note = self.safe || retried_any;
        report.inputs = vec![Input::JobDone { saved_percent: saved, warnings }];
        report.text = Some(match saved {
            _ if warnings => strings::skipped(report.warning_count),
            Some(pct) => strings::compressed(path, pct),
            None => strings::extracted(path),
        });
        report
    }
}

/// A message from a reader thread to the UI thread.
#[derive(Debug)]
pub enum Msg {
    /// The input paths are written; commands may follow on standard input.
    Ready(u32),
    Event(u32, Event),
    Exit(u32, Option<i32>),
    /// A dialog helper (`--pick`, `--note`) closed; the paths it chose, if any.
    Helper(Vec<PathBuf>),
}

/// How the next worker is started.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub fast: bool,
    pub budget_mib: u32,
    pub eco: bool,
    pub safe: bool,
}

/// `--worker auto --events --stdin-paths [--balanced] --budget N [--eco] [--safe]` (section 8.1).
pub fn worker_args(o: &Options) -> Vec<Cow<'static, str>> {
    let mut args = Vec::with_capacity(9);
    args.extend(["--worker", "auto", "--events", "--stdin-paths"].map(Cow::Borrowed));
    if !o.fast {
        args.push(Cow::Borrowed("--balanced"));
    }
    args.push(Cow::Borrowed("--budget"));
    args.push(Cow::Owned(o.budget_mib.to_string()));
    if o.eco {
        args.push(Cow::Borrowed("--eco"));
    }
    if o.safe {
        args.push(Cow::Borrowed("--safe"));
    }
    args
}

/// A Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: closing it ends every process in it.
pub struct Job(HANDLE);

impl Job {
    /// `free_children`: what the process in the job starts itself stays outside the job.
    fn new(free_children: bool) -> std::io::Result<Job> {
        unsafe {
            let job = Job(CreateJobObjectW(None, None)?);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if free_children {
                info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
            }
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )?;
            Ok(job)
        }
    }

    /// Ends every process in the job at once.
    pub fn terminate(&self) {
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Starts `cmd` inside a new kill-on-close job. The process is created suspended and its one
/// thread is resumed only once the process is in the job, so it can never outlive the app; without
/// the job it does not run.
pub fn spawn_in_job(cmd: &mut Command, free_children: bool) -> std::io::Result<(Child, Job)> {
    let job = Job::new(free_children)?;
    let mut child = cmd.creation_flags(CREATE_NO_WINDOW.0 | CREATE_SUSPENDED.0).spawn()?;
    let process = HANDLE(child.as_raw_handle());
    let thread = HANDLE(child.main_thread_handle().as_raw_handle());
    let started = unsafe {
        AssignProcessToJobObject(job.0, process).is_ok() && ResumeThread(thread) != u32::MAX
    };
    if !started {
        let err = std::io::Error::last_os_error();
        let _ = child.kill();
        let _ = child.wait();
        return Err(err);
    }
    Ok((child, job))
}

/// Starts `compurr.exe ARGS` (a system dialog in its own short-lived process, so the dialog's
/// code never stays loaded in the app), writes `input` to its standard input, and sends
/// `Msg::Helper` with the paths it prints once it ends. Dropping the job ends it early.
pub fn helper(
    args: &[&str],
    input: Vec<u8>,
    tx: Sender<Msg>,
    wake: impl Fn() + Send + 'static,
) -> std::io::Result<Job> {
    let (mut child, job) = spawn_in_job(
        Command::new(std::env::current_exe()?)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
        false,
    )?;
    // The dialog may take the foreground (the app has it after a menu or a click on Loaf).
    unsafe {
        let _ = AllowSetForegroundWindow(child.id());
    }
    let mut stdin = child.stdin.take().expect("piped");
    let mut out = child.stdout.take().expect("piped");
    std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
        drop(stdin);
        let mut bytes = Vec::new();
        let _ = out.read_to_end(&mut bytes);
        let _ = child.wait();
        if tx.send(Msg::Helper(crate::instance::decode_bytes(&bytes))).is_ok() {
            wake();
        }
    });
    Ok(job)
}

/// Starts `compurr.exe --reveal PATH`, which opens the folder with `path` selected and ends
/// (CONTRACTS.md 10): the shell code for that never loads into the app. Dropping the job ends a
/// helper that is still running. A file manager the helper has to start is not part of the job,
/// so the folder window outlives both the helper and the app.
pub fn reveal(path: &Path) -> std::io::Result<Job> {
    let (child, job) = spawn_in_job(
        Command::new(std::env::current_exe()?)
            .arg("--reveal")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
        true,
    )?;
    // The folder window may take the foreground (the app has it after a click on Loaf).
    unsafe {
        let _ = AllowSetForegroundWindow(child.id());
    }
    Ok(job)
}

/// A running worker process.
pub struct Worker {
    pub id: u32,
    /// Process id (test hook counter 14).
    pub pid: u32,
    job: Job,
    stdin: Option<File>,
    ready: bool,
    pending: Vec<u8>,
}

impl Worker {
    /// Starts a worker for `inputs`. Its reader thread sends `Msg`s through `tx` and calls `wake`
    /// after each one.
    pub fn spawn(
        id: u32,
        inputs: Vec<PathBuf>,
        options: &Options,
        tx: Sender<Msg>,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Worker> {
        let args = worker_args(options);
        let (mut child, job) = spawn_in_job(
            Command::new(std::env::current_exe()?)
                .args(args.iter().map(Cow::as_ref))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
            false,
        )?;
        let pid = child.id();
        let paths_in = child.stdin.take().expect("piped");
        let commands = File::from(paths_in.as_handle().try_clone_to_owned()?);
        let out = child.stdout.take().expect("piped");
        std::thread::spawn(move || {
            let send = |m: Msg| {
                if tx.send(m).is_ok() {
                    wake();
                }
            };
            let mut w = BufWriter::new(paths_in);
            for p in &inputs {
                let _ = writeln!(w, "{}", events::encode_path(p));
            }
            let _ = writeln!(w);
            drop(w);
            send(Msg::Ready(id));
            let mut reader = BufReader::new(out);
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let text = String::from_utf8_lossy(&line);
                        if let Some(event) = events::parse(text.trim_end_matches(['\r', '\n'])) {
                            send(Msg::Event(id, event));
                        }
                    }
                }
            }
            let code = child.wait().ok().and_then(|s| s.code());
            send(Msg::Exit(id, code));
        });
        Ok(Worker { id, pid, job, stdin: Some(commands), ready: false, pending: Vec::new() })
    }

    /// Sends `c` (cancel), `p` (pause) or `r` (resume). Held back until the paths are written.
    pub fn command(&mut self, c: u8) {
        if !self.ready {
            self.pending.push(c);
            return;
        }
        if let Some(stdin) = self.stdin.as_mut() {
            let _ = stdin.write_all(&[c, b'\n']);
            let _ = stdin.flush();
        }
    }

    pub fn set_ready(&mut self) {
        self.ready = true;
        for c in std::mem::take(&mut self.pending) {
            self.command(c);
        }
    }

    /// Ends the worker at once (a cancel that was not obeyed within 2 s).
    pub fn terminate(&self) {
        self.job.terminate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compurr_cli::events::Op;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    fn done(src: &str, out: &str, retried: bool) -> Event {
        Event::Done {
            op: Op::Compress,
            warnings: 0,
            fallbacks: 0,
            bytes_in: 1000,
            bytes_out: 430,
            files: 1,
            dirs: 0,
            ms: 5,
            retried,
            src: p(src),
            path: p(out),
        }
    }

    fn xdone(src: &str, out: &str) -> Event {
        Event::Done {
            op: Op::Extract,
            warnings: 0,
            fallbacks: 0,
            bytes_in: 430,
            bytes_out: 1000,
            files: 1,
            dirs: 0,
            ms: 5,
            retried: false,
            src: p(src),
            path: p(out),
        }
    }

    #[test]
    fn ring_mapping_follows_section_10() {
        assert_eq!(ring(1, 0, 100), Some((0.0, false)));
        assert_eq!(ring(1, 50, 100), Some((0.485, false)));
        assert_eq!(ring(1, 100, 100), Some((0.97, false)));
        assert_eq!(ring(2, 0, 100), Some((0.97, true)));
        let (f, v) = ring(2, 50, 100).unwrap();
        assert!((f - 0.985).abs() < 1e-6 && v);
        assert_eq!(ring(2, 100, 100), Some((1.0, true)));
        assert_eq!(ring(4, 42, 100), Some((0.42, false)));
        assert_eq!(ring(4, 5, 0), Some((0.0, false)));
        assert_eq!(ring(4, 500, 100), Some((1.0, false)));
        assert_eq!(ring(0, 1, 2), None);
    }

    #[test]
    fn the_fraction_is_none_before_the_first_totals_line() {
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        let progress = Event::Progress { phase: 1, done: 5, total: 10, out: 1 };
        assert_eq!(
            s.on_event(&progress),
            Some(Input::JobProgress { fraction: None, verifying: false })
        );
        s.on_event(&Event::Totals { files: 1, dirs: 0, bytes: 10 });
        assert_eq!(
            s.on_event(&progress),
            Some(Input::JobProgress { fraction: Some(0.485), verifying: false })
        );
        assert_eq!(s.progress, Some((Work::Compressing, 0.485)));
    }

    #[test]
    fn a_clean_compress_reports_the_saving() {
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\x\Holiday"), p(r"C:\x\b")]);
        s.on_event(&done(r"C:\x\Holiday", r"C:\x\Holiday and 1 more.purr", false));
        assert_eq!(s.on_exit(Some(0)), (Next::Finished, false));
        let r = s.report();
        assert_eq!(r.inputs, vec![Input::JobDone { saved_percent: Some(57), warnings: false }]);
        assert_eq!(
            strings::tip(r.text.as_ref().unwrap()),
            "Compurr: Holiday and 1 more.purr is 57% smaller"
        );
        assert_eq!(r.open, Some(p(r"C:\x\Holiday and 1 more.purr")));
        assert!(!r.safe_note && r.archived && !r.failed);
    }

    #[test]
    fn compress_death_gets_one_safe_retry() {
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a"), p(r"C:\b")]);
        s.on_event(&Event::Totals { files: 2, dirs: 0, bytes: 10 });
        // 0xC0000005: access violation.
        assert_eq!(s.on_exit(Some(0xC000_0005_u32 as i32)), (Next::Restart, true));
        assert!(s.safe);
        assert_eq!(s.worker_inputs(), vec![p(r"C:\a"), p(r"C:\b")]);
        // The safe run finishes: done, with the safe-mode note.
        s.on_event(&done(r"C:\a", r"C:\a and 1 more.purr", false));
        assert_eq!(s.on_exit(Some(0)), (Next::Finished, false));
        let r = s.report();
        assert!(r.safe_note && !r.failed);
        assert!(matches!(r.inputs[..], [Input::JobDone { .. }]));
    }

    #[test]
    fn compress_death_in_safe_mode_fails() {
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        assert_eq!(s.on_exit(None), (Next::Restart, true));
        assert_eq!(s.on_exit(Some(-1)), (Next::Finished, true));
        let r = s.report();
        assert_eq!(r.inputs, vec![Input::JobFailed]);
        assert_eq!(r.text, Some(strings::died_compressing()));
        // No archive exists, so the safe-mode line ("The archive is complete...") is not said.
        assert!(r.failed && !r.safe_note && r.open.is_none() && !r.archived);
    }

    #[test]
    fn an_e_line_after_the_safe_retry_fails_without_the_note() {
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        assert_eq!(s.on_exit(None), (Next::Restart, true));
        s.on_event(&Event::Failed { code: 4, path: p(r"C:\a.purr"), message: "disk full".into() });
        assert_eq!(s.on_exit(Some(4)), (Next::Finished, false));
        let r = s.report();
        assert_eq!(r.inputs, vec![Input::JobFailed]);
        assert!(r.failed && !r.safe_note && !r.archived);
    }

    #[test]
    fn a_retried_done_line_adds_the_note() {
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        s.on_event(&done(r"C:\a", r"C:\a.purr", true));
        s.on_exit(Some(0));
        assert!(s.report().safe_note);
    }

    #[test]
    fn extract_death_of_the_second_of_three_archives() {
        let inputs = vec![p(r"C:\1.purr"), p(r"C:\2.purr"), p(r"C:\3.purr")];
        let mut s = Session::new(Kind::Extract, inputs);
        s.on_event(&xdone(r"C:\1.purr", r"C:\1"));
        s.on_event(&Event::Totals { files: 1, dirs: 0, bytes: 5 });
        // The worker dies while extracting 2.purr.
        assert_eq!(s.on_exit(Some(0xC000_0005_u32 as i32)), (Next::Restart, true));
        assert!(!s.safe);
        // The first archive keeps its result and is never run again; the third goes to a new worker.
        assert_eq!(s.worker_inputs(), vec![p(r"C:\3.purr")]);
        assert!(matches!(s.items[0].outcome, Some(Outcome::Done { .. })));
        assert_eq!(s.items[1].outcome, Some(Outcome::Died));
        s.on_event(&xdone(r"C:\3.purr", r"C:\3"));
        assert_eq!(s.on_exit(Some(0)), (Next::Finished, false));
        let r = s.report();
        assert_eq!(r.inputs, vec![Input::JobFailed]);
        assert_eq!(
            r.text.unwrap().full(),
            "Something went wrong while extracting \"2.purr\". Nothing was extracted."
        );
        assert!(matches!(s.items[2].outcome, Some(Outcome::Done { .. })));
        assert_eq!(r.open, Some(p(r"C:\1")));
    }

    #[test]
    fn extract_death_of_the_last_archive_does_not_restart() {
        let mut s = Session::new(Kind::Extract, vec![p(r"C:\1.purr"), p(r"C:\2.purr")]);
        s.on_event(&xdone(r"C:\1.purr", r"C:\1"));
        assert_eq!(s.on_exit(None), (Next::Finished, true));
        assert_eq!(s.items[1].outcome, Some(Outcome::Died));
    }

    #[test]
    fn an_e_line_fails_only_its_own_operation() {
        let mut s = Session::new(Kind::Extract, vec![p(r"C:\1.purr"), p(r"C:\2.purr")]);
        s.on_event(&Event::Failed { code: 5, path: p(r"C:\1.purr"), message: "damaged".into() });
        s.on_event(&xdone(r"C:\2.purr", r"C:\2"));
        assert_eq!(s.on_exit(Some(5)), (Next::Finished, false));
        let r = s.report();
        assert!(r.failed);
        assert_eq!(r.text.unwrap().full(), "\"1.purr\" is damaged. Nothing was extracted.");
        assert!(matches!(s.items[1].outcome, Some(Outcome::Done { .. })));
    }

    #[test]
    fn cancel_shows_nothing_and_does_not_retry() {
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        s.on_event(&Event::Failed { code: 7, path: p(r"C:\a"), message: "cancelled".into() });
        assert_eq!(s.on_exit(Some(7)), (Next::Finished, false));
        let r = s.report();
        assert_eq!(
            r.inputs,
            vec![Input::JobDone { saved_percent: None, warnings: false }, Input::Acknowledge]
        );
        assert_eq!(r.text, None);
        assert!(!r.failed && !r.safe_note && !r.archived && r.open.is_none());

        // A cancel the worker did not obey: the app ended it.
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        s.cancelled = true;
        assert_eq!(s.on_exit(Some(1)), (Next::Finished, false));
    }

    #[test]
    fn a_cancel_keeps_the_archives_already_extracted() {
        let inputs = vec![p(r"C:\1.purr"), p(r"C:\2.purr"), p(r"C:\3.purr")];
        let mut s = Session::new(Kind::Extract, inputs);
        s.on_event(&xdone(r"C:\1.purr", r"C:\1"));
        s.cancelled = true;
        s.on_event(&Event::Failed { code: 7, path: p(r"C:\2.purr"), message: "cancelled".into() });
        assert_eq!(s.on_exit(Some(7)), (Next::Finished, false));
        let r = s.report();
        assert_eq!(r.inputs, vec![Input::JobDone { saved_percent: None, warnings: false }]);
        assert_eq!(strings::tip(r.text.as_ref().unwrap()), "Compurr: 1 extracted");
        assert_eq!(r.open, Some(p(r"C:\1")));
        assert!(!r.failed && !r.archived && !r.safe_note);
        assert_eq!(s.items[1].outcome, None, "the cancelled archive has no result");
    }

    #[test]
    fn after_a_paused_cancel_loaf_stops_working_and_falls_asleep() {
        use compurr_mascot::{Anim, Mood, Motion, TrayState};
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        s.cancelled = true;
        s.on_exit(Some(7));
        let mut anim = Anim::new(Motion::Reduced, 1);
        let progress = Input::JobProgress { fraction: Some(0.3), verifying: false };
        anim.input(progress, 1_000);
        anim.input(Input::JobPaused(true), 1_500);
        assert_eq!(anim.pose(1_500).mood, Mood::Paused);

        let mut schedule = None;
        for input in s.report().inputs {
            schedule = Some(anim.input(input, 2_000));
        }
        let pose = anim.pose(2_000);
        assert!(
            !matches!(pose.mood, Mood::KneadA | Mood::KneadB | Mood::Paused),
            "{:?}",
            pose.mood
        );
        assert_eq!((pose.progress, pose.pill), (None, None));
        assert_eq!(anim.tray(), (TrayState::Idle, None));

        // The ambient wakes run out and Loaf sleeps with no timer armed.
        let mut now = 2_000;
        let mut schedule = schedule.unwrap();
        while let Some(ms) = schedule.next_tick_ms {
            now += u64::from(ms);
            assert!(now < 120_000, "still awake at {now} ms");
            schedule = anim.input(Input::Tick, now);
        }
        assert_eq!(anim.pose(now).mood, Mood::Sleep);
    }

    #[test]
    fn mixed_drop_is_visible_in_result() {
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        s.skipped = 1;
        s.on_event(&done(r"C:\a", r"C:\a.purr", false));
        s.on_exit(Some(0));
        let result = s.report();
        assert_eq!(result.warning_count, 1);
        assert!(result.warning_lines().join(" ").contains("1 accepted, 1 skipped"));
        assert!(warning_line(4, 0, &p("example")).contains("Stored"));
    }

    #[test]
    fn warnings_and_codes() {
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        for n in 0..60 {
            s.on_event(&Event::Warning { kind: 1, code: 5, path: p(&format!(r"C:\a\{n}")) });
        }
        let Event::Done {
            op,
            fallbacks,
            bytes_in,
            bytes_out,
            files,
            dirs,
            ms,
            retried,
            src,
            path,
            ..
        } = done(r"C:\a", r"C:\a.purr", false)
        else {
            unreachable!()
        };
        s.on_event(&Event::Done {
            op,
            warnings: 60,
            fallbacks,
            bytes_in,
            bytes_out,
            files,
            dirs,
            ms,
            retried,
            src,
            path,
        });
        s.on_exit(Some(1));
        let r = s.report();
        assert_eq!(r.warnings.len(), KEEP_WARNINGS);
        assert_eq!(r.warning_count, 60);
        let lines = r.warning_lines();
        assert!(lines[1].contains("10 more omitted"));
        assert_eq!(lines.iter().filter(|s| s.contains("[W1/5] Skipped")).count(), 50);
        assert_eq!(strings::tip(r.text.as_ref().unwrap()), "Compurr: 60 warnings");
        assert_eq!(r.inputs, vec![Input::JobDone { saved_percent: Some(57), warnings: true }]);
    }

    #[test]
    fn saved_percent_rounds_down() {
        assert_eq!(saved_percent(1000, 430), 57);
        assert_eq!(saved_percent(1000, 995), 0);
        assert_eq!(saved_percent(1000, 2000), 0);
        assert_eq!(saved_percent(0, 0), 0);
        assert_eq!(saved_percent(u64::MAX, 0), 100);
    }

    #[test]
    fn worker_arguments_follow_section_8() {
        let o = Options { fast: false, budget_mib: 256, eco: false, safe: false };
        assert_eq!(
            worker_args(&o).join(" "),
            "--worker auto --events --stdin-paths --balanced --budget 256"
        );
        let o = Options { fast: true, budget_mib: 1024, eco: true, safe: true };
        assert_eq!(
            worker_args(&o).join(" "),
            "--worker auto --events --stdin-paths --budget 1024 --eco --safe"
        );
    }

    #[test]
    fn report_flags_are_the_bits_of_counter_13() {
        // Clean.
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        s.on_event(&done(r"C:\a", r"C:\a.purr", false));
        s.on_exit(Some(0));
        assert_eq!(s.report().flags(), 0);
        // Failed: bit 0.
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        s.on_event(&Event::Failed { code: 4, path: p(r"C:\a.purr"), message: "disk full".into() });
        s.on_exit(Some(4));
        assert_eq!(s.report().flags(), 1);
        // One dead worker, then a safe retry that finishes: bit 1.
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        s.on_exit(None);
        s.on_event(&done(r"C:\a", r"C:\a.purr", false));
        s.on_exit(Some(0));
        assert_eq!(s.report().flags(), 2);
        // Two dead workers: failed, and no safe-mode note.
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        s.on_exit(None);
        s.on_exit(None);
        assert_eq!(s.report().flags(), 1);
        // Warnings: bit 2.
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        let Event::Done {
            op,
            fallbacks,
            bytes_in,
            bytes_out,
            files,
            dirs,
            ms,
            retried,
            src,
            path,
            ..
        } = done(r"C:\a", r"C:\a.purr", false)
        else {
            unreachable!()
        };
        s.on_event(&Event::Done {
            op,
            warnings: 3,
            fallbacks,
            bytes_in,
            bytes_out,
            files,
            dirs,
            ms,
            retried,
            src,
            path,
        });
        s.on_exit(Some(1));
        assert_eq!(s.report().flags(), 4);
        // Cancelled with nothing finished, and cancelled after one archive of two: bit 3.
        let mut s = Session::new(Kind::Compress, vec![p(r"C:\a")]);
        s.cancelled = true;
        s.on_exit(Some(7));
        assert_eq!(s.report().flags(), 8);
        let mut s = Session::new(Kind::Extract, vec![p(r"C:\1.purr"), p(r"C:\2.purr")]);
        s.on_event(&xdone(r"C:\1.purr", r"C:\1"));
        s.cancelled = true;
        s.on_exit(Some(7));
        assert_eq!(s.report().flags(), 8);
    }

    fn ended(child: &mut Child) -> Option<std::process::ExitStatus> {
        for _ in 0..400 {
            if let Ok(Some(status)) = child.try_wait() {
                return Some(status);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        None
    }

    #[test]
    fn a_child_is_resumed_inside_its_job_and_ends_with_it() {
        use windows::Win32::System::JobObjects::IsProcessInJob;
        let shell = std::env::var_os("ComSpec").expect("ComSpec");
        let quiet = |cmd: &mut Command| {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        };

        // Resumed: the child runs to its own exit code.
        let mut cmd = Command::new(&shell);
        cmd.args(["/c", "exit", "7"]).stdin(Stdio::null());
        quiet(&mut cmd);
        let (mut child, _job) = spawn_in_job(&mut cmd, false).unwrap();
        assert_eq!(
            ended(&mut child).expect("the child ran").code(),
            Some(7),
            "the child's own exit code"
        );

        // In the job, and gone when the job is closed. `cmd /k` waits on its standard input,
        // which stays open for as long as `child` holds the pipe.
        let mut cmd = Command::new(&shell);
        cmd.arg("/k").stdin(Stdio::piped());
        quiet(&mut cmd);
        let (mut child, job) = spawn_in_job(&mut cmd, false).unwrap();
        let mut inside = windows::core::BOOL(0);
        unsafe {
            IsProcessInJob(HANDLE(child.as_raw_handle()), Some(job.0), &mut inside).unwrap();
        }
        assert!(inside.as_bool(), "the child is in its job");
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(child.try_wait().unwrap().is_none(), "still waiting for input");
        drop(job);
        assert!(ended(&mut child).is_some(), "closing the job ends the child");
    }

    /// Not a pass/fail check: prints how long `spawn_in_job` holds the calling thread (the UI
    /// thread in the app). Run alone: `cargo test -p compurr-app --release -- --ignored --nocapture
    /// spawn_time`.
    #[test]
    #[ignore = "timing, printed for the report"]
    fn spawn_time() {
        let exe = std::env::current_exe().unwrap();
        let mut ms: Vec<f64> = (0..15)
            .map(|_| {
                let mut cmd = Command::new(&exe);
                cmd.args(["--exact", "no-such-test"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let started = std::time::Instant::now();
                let (mut child, _job) = spawn_in_job(&mut cmd, false).unwrap();
                let took = started.elapsed().as_secs_f64() * 1e3;
                let _ = child.wait();
                took
            })
            .collect();
        ms.sort_by(f64::total_cmp);
        println!(
            "spawn_in_job over {} runs: min {:.1} ms, median {:.1} ms, max {:.1} ms",
            ms.len(),
            ms[0],
            ms[ms.len() / 2],
            ms[ms.len() - 1]
        );
    }
}
