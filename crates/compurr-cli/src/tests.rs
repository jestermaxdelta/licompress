//! The command line run in-process: arguments, exit codes, human, `--json` and `--events` output.

use super::*;
use std::io::{Cursor, Read};
use std::os::windows::ffi::OsStringExt;
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// A fresh folder under the system temp folder, removed on drop.
struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "compurr-cli-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Tmp(dir)
    }

    fn join(&self, p: impl AsRef<Path>) -> PathBuf {
        self.0.join(p)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// Compressible text that is not trivially repetitive.
fn text(len: usize, seed: u64) -> Vec<u8> {
    const WORDS: [&str; 16] = [
        "loaf", "purr", "bread", "warm", "rain", "town", "river", "lamp", "stone", "baker",
        "quiet", "yellow", "evening", "shop", "morning", "soft",
    ];
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(WORDS[(x >> 40) as usize % WORDS.len()].as_bytes());
        out.push(if x.is_multiple_of(11) { b'\n' } else { b' ' });
    }
    out.truncate(len);
    out
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

fn p(path: &Path) -> OsString {
    path.as_os_str().to_owned()
}

/// Runs the CLI with no standard input; returns (exit, stdout, stderr).
fn purr(args: &[OsString]) -> (u8, String, String) {
    purr_in(args, "")
}

fn purr_in(args: &[OsString], input: &str) -> (u8, String, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(args, Box::new(Cursor::new(input.as_bytes().to_vec())), &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

/// A standard input that blocks until the test sends a line or drops the sender.
struct Pipe {
    rx: Receiver<String>,
    buf: Vec<u8>,
    pos: usize,
}

fn pipe() -> (Sender<String>, Pipe) {
    let (tx, rx) = channel();
    (tx, Pipe { rx, buf: Vec::new(), pos: 0 })
}

impl Read for Pipe {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = {
            let avail = self.fill_buf()?;
            let n = avail.len().min(out.len());
            out[..n].copy_from_slice(&avail[..n]);
            n
        };
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for Pipe {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.pos == self.buf.len() {
            self.buf = self.rx.recv().map(String::into_bytes).unwrap_or_default();
            self.pos = 0;
        }
        Ok(&self.buf[self.pos..])
    }

    fn consume(&mut self, n: usize) {
        self.pos += n;
    }
}

/// Standard output shared with the test while `run` is still going.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn events(&self) -> Vec<Event> {
        let text = String::from_utf8(self.0.lock().unwrap().clone()).unwrap();
        text.lines()
            .map(|l| events::parse(l).unwrap_or_else(|| panic!("unparsed line {l:?}")))
            .collect()
    }
}

/// Starts `run` with `--events` on its own thread.
fn worker(args: Vec<OsString>) -> (Sender<String>, Shared, std::thread::JoinHandle<u8>) {
    let (tx, stdin) = pipe();
    let out = Shared::default();
    let o = out.clone();
    let h = std::thread::spawn(move || {
        let mut o = o;
        let mut err = Vec::new();
        run(&args, Box::new(stdin), &mut o, &mut err)
    });
    (tx, out, h)
}

/// Polls until `f` holds; panics after a minute.
fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(60), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// About 48 MiB of text in six files: big enough that a job is still running when commands arrive.
fn big_input(t: &Tmp) -> PathBuf {
    let src = t.join("big");
    for i in 0..6 {
        write(&src.join(format!("part {i}.txt")), &text(8 << 20, 100 + i));
    }
    src
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        let Ok(list) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in list.flatten() {
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                out.push(e.path());
            }
        }
    }
    out
}

#[test]
fn version_prints_the_workspace_version() {
    let (code, out, _) = purr(&os(&["--version"]));
    assert_eq!(code, 0);
    assert_eq!(out.trim(), env!("CARGO_PKG_VERSION"));
}

#[test]
fn help_lists_every_command() {
    let (code, out, _) = purr(&os(&["--help"]));
    assert_eq!(code, 0);
    for c in ["purr c ", "purr x ", "purr x --salvage", "purr t ", "purr l ", "purr auto "] {
        assert!(out.contains(c), "{c}");
    }
}

#[test]
fn usage_errors_exit_2() {
    for args in [
        vec![],
        vec!["z", "a"],
        vec!["c", "--fast", "a"],
        vec!["c"],
        vec!["c", "--budget"],
        vec!["c", "--budget", "lots", "a"],
        vec!["c", "--salvage", "a"],
        vec!["auto", "--events", "--no-verify", "a"],
        vec!["x", "--events", "--salvage", "a"],
        vec!["x", "--events", "--json", "a"],
        vec!["l", "a", "b"],
        vec!["l", "--events", "a"],
        vec!["t", "-o", "d", "a"],
        vec!["c", "--stdin-paths", "a"],
    ] {
        let (code, out, err) = purr(&os(&args));
        assert_eq!(code, 2, "{args:?}");
        // The H line comes first whenever --events is asked for (8.2), even before a usage error.
        let hello = if args.contains(&"--events") { "H\t1\n" } else { "" };
        assert_eq!(out, hello, "{args:?}");
        assert!(err.contains("purr --help"), "{args:?}: {err}");
    }
}

#[test]
fn compress_test_list_and_extract_round_trip() {
    let t = Tmp::new("round");
    let src = t.join("Holiday");
    write(&src.join("notes.txt"), &text(300_000, 1));
    write(&src.join("copy.txt"), &text(300_000, 1));
    write(&src.join("sub/empty.bin"), b"");
    std::fs::create_dir_all(src.join("empty dir")).unwrap();
    let archive = t.join("Holiday.purr");
    let (code, out, err) = purr(&[os(&["c", "-o"]), vec![p(&archive), p(&src)]].concat());
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("Compressed 3 files and 3 folders into"), "{out}");
    assert!(archive.is_file());

    let (code, out, _) = purr(&[os(&["t"]), vec![p(&archive)]].concat());
    assert_eq!(code, 0);
    assert!(out.contains("is intact"), "{out}");

    let (code, out, _) = purr(&[os(&["l"]), vec![p(&archive)]].concat());
    assert_eq!(code, 0);
    let rows: Vec<Vec<&str>> = out.lines().map(|l| l.split('\t').collect()).collect();
    assert!(rows.iter().all(|r| r.len() == 3), "{out}");
    let row = |path: &str| {
        rows.iter().find(|r| r[0] == path).unwrap_or_else(|| panic!("{path} in {out}"))
    };
    assert_eq!(row("Holiday")[2], "dir");
    assert_eq!(row("Holiday/empty dir")[2], "dir");
    assert_eq!(row("Holiday/notes.txt")[1], "300000");
    // copy.txt sorts first, so it is the canonical and notes.txt the duplicate.
    assert_eq!(row("Holiday/copy.txt")[2], "generic");
    assert_eq!(row("Holiday/notes.txt")[2], "dup");
    assert_eq!(row("Holiday/sub/empty.bin")[1], "0");

    let dest = t.join("out");
    let (code, _, err) = purr(&[os(&["x", "-o"]), vec![p(&dest), p(&archive)]].concat());
    assert_eq!(code, 0, "{err}");
    for f in ["notes.txt", "copy.txt", "sub/empty.bin"] {
        assert_eq!(
            std::fs::read(dest.join("Holiday").join(f)).unwrap(),
            std::fs::read(src.join(f)).unwrap(),
            "{f}"
        );
    }
    assert!(dest.join("Holiday/empty dir").is_dir());
}

#[test]
fn json_lines_have_the_section_8_3_shape() {
    let t = Tmp::new("json");
    let src = t.join("a.txt");
    write(&src, &text(200_000, 2));
    let dest = t.join("out");
    let (code, out, _) = purr(
        &[
            os(&["c", "--json", "--light", "--threads", "2", "--budget", "300", "-o"]),
            vec![p(&t.join("a.purr")), p(&src)],
        ]
        .concat(),
    );
    assert_eq!(code, 0);
    assert_eq!(out.lines().count(), 1);
    let line = out.trim();
    for key in [
        "{\"op\":\"c\",\"status\":\"ok\",\"exit\":0,\"output\":",
        "\"files\":1,\"dirs\":0,",
        "\"bytes_in\":200000,",
        "\"warnings\":0,\"fallbacks\":0,\"retried_without_typed\":false,",
        "\"pack_ms\":",
        "\"verify_ms\":",
        "\"elapsed_ms\":",
        // Light runs no typed unit.
        ",\"typed_unit_max_ms\":0,",
        "\"peak_commit_bytes\":",
        &format!("\"version\":\"{}\"", env!("CARGO_PKG_VERSION")),
        "\"options\":{\"profile\":\"light\",\"budget_mib\":300,\"threads\":2,\"eco\":false,\"verify\":true,\"typed\":true}",
        "\"routes\":[{\"route\":\"generic\",\"files\":1,\"bytes_in\":200000,\"bytes_out\":",
    ] {
        assert!(line.contains(key), "{key} in {line}");
    }
    assert!(line.ends_with("}]}"), "{line}");
    assert!(line.contains(&json_str(&t.join("a.purr").to_string_lossy())));

    let (code, out, _) = purr(
        &[os(&["x", "--json", "--salvage", "-o"]), vec![p(&dest), p(&t.join("a.purr"))]].concat(),
    );
    assert_eq!(code, 0);
    assert!(
        out.starts_with("{\"op\":\"x\",\"salvage\":true,\"status\":\"ok\",\"exit\":0,"),
        "{out}"
    );
    assert!(out.trim_end().ends_with(",\"damaged\":[]}"), "{out}");
    // x and t describe the archive: its profile and its decode need.
    let need = compurr_core::decode_need(&compurr_core::list(&t.join("a.purr")).unwrap());
    assert!(out.contains("\"profile\":\"light\""), "{out}");
    assert!(out.contains(&format!(",\"decode_need_bytes\":{need},")), "{out}");
    assert!(!out.contains("typed_unit_max_ms"), "{out}");
    let (code, out, _) = purr(&[os(&["t", "--json"]), vec![p(&t.join("a.purr"))]].concat());
    assert_eq!(code, 0);
    assert!(out.contains(&format!(",\"decode_need_bytes\":{need},")), "{out}");
    assert!(!out.contains("typed_unit_max_ms"), "{out}");

    let missing = t.join("missing.purr");
    let (code, out, _) = purr(&[os(&["t", "--json"]), vec![p(&missing)]].concat());
    assert_eq!(code, 3);
    assert_eq!(
        out.trim(),
        format!(
            "{{\"op\":\"t\",\"status\":\"error\",\"exit\":3,\"path\":{},\"message\":{}}}",
            json_str(&missing.to_string_lossy()),
            json_str(&compurr_core::list(&missing).unwrap_err().to_string())
        )
    );
}

/// 16-bit mono PCM at 44.1 kHz: a saw tone and a little noise.
fn wav(frames: u32) -> Vec<u8> {
    let data_len = frames * 2;
    let mut w = b"RIFF".to_vec();
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt \x10\0\0\0");
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&44_100u32.to_le_bytes());
    w.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    for i in 0..frames {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let saw = ((i * 20) % 2000) as i32 - 1000;
        let sample = saw * 8 + (x >> 60) as i32;
        w.extend_from_slice(&(sample as i16).to_le_bytes());
    }
    w
}

/// 8.3: the `ok` line of `c` carries the longest typed `encode` call of the job in milliseconds,
/// rounded up, so it is above 0 exactly when a typed unit ran.
#[test]
fn the_c_line_reports_the_longest_typed_unit() {
    let t = Tmp::new("unitms");
    let src = t.join("tone.wav");
    write(&src, &wav(44_100));
    let value = |line: &str| -> u64 {
        let key = "\"typed_unit_max_ms\":";
        let at = line.find(key).unwrap_or_else(|| panic!("no {key} in {line}"));
        let digits: String =
            line[at + key.len()..].chars().take_while(char::is_ascii_digit).collect();
        digits.parse().unwrap()
    };
    let (code, out, err) =
        purr(&[os(&["c", "--json", "-o"]), vec![p(&t.join("typed.purr")), p(&src)]].concat());
    assert_eq!(code, 0, "{err}");
    let ms = value(out.trim());
    // The PCM route is a ship-gate switch: the unit is timed only when the route ran.
    if out.contains("\"route\":\"pcm\"") {
        assert!((1..60_000).contains(&ms), "{out}");
    } else {
        assert_eq!(ms, 0, "{out}");
    }
    // No typed unit runs with typed routes off.
    let (code, out, err) = purr(
        &[os(&["c", "--json", "--no-typed", "-o"]), vec![p(&t.join("plain.purr")), p(&src)]]
            .concat(),
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(value(out.trim()), 0, "{out}");
}

#[test]
fn json_strings_are_escaped() {
    assert_eq!(json_str("a\"b\\c\nd\u{1}é"), "\"a\\\"b\\\\c\\nd\\u0001é\"");
}

#[test]
fn several_archives_give_the_highest_exit_code_and_salvage_exits_5() {
    let t = Tmp::new("many");
    let src = t.join("src");
    write(&src.join("a.txt"), &text(400_000, 3));
    write(&src.join("b.txt"), &text(400_000, 4));
    let good = t.join("good.purr");
    assert_eq!(purr(&[os(&["c", "-o"]), vec![p(&good), p(&src)]].concat()).0, 0);
    let mut bytes = std::fs::read(&good).unwrap();
    bytes[1000] ^= 0x40;
    let bad = t.join("bad.purr");
    std::fs::write(&bad, &bytes).unwrap();
    let not = t.join("not.purr");
    std::fs::write(&not, b"just some text").unwrap();

    let dest = t.join("out");
    let (code, out, err) =
        purr(&[os(&["x", "-o"]), vec![p(&dest), p(&not), p(&bad), p(&good)]].concat());
    assert_eq!(code, 5, "{out}{err}");
    // The good archive after the two bad ones was still extracted; the damaged one left nothing.
    assert_eq!(files_under(&dest).len(), 2, "{:?}", files_under(&dest));

    let saved = t.join("saved");
    let (code, out, err) =
        purr(&[os(&["x", "--salvage", "-o"]), vec![p(&saved), p(&bad)]].concat());
    assert_eq!(code, 5, "{out}{err}");
    assert!(err.contains("damaged, left out"), "{err}");
    let kept = files_under(&saved);
    assert!(kept.len() < 2, "{kept:?}");
    for f in kept {
        let name = f.file_name().unwrap().to_owned();
        assert_eq!(std::fs::read(&f).unwrap(), std::fs::read(src.join(name)).unwrap());
    }
    assert!(saved.join("bad salvaged").is_dir());

    let (code, _, _) =
        purr(&[os(&["x", "--salvage", "-o"]), vec![p(&t.join("s2")), p(&good)]].concat());
    assert_eq!(code, 0);
}

#[test]
fn auto_extracts_archives_and_compresses_anything_else() {
    let t = Tmp::new("auto");
    let a = t.join("a.txt");
    write(&a, &text(50_000, 5));
    let out1 = t.join("one");
    let (code, _, err) = purr(&[os(&["auto", "-o"]), vec![p(&out1), p(&a)]].concat());
    assert_eq!(code, 0, "{err}");
    let archive = out1.join("a.txt.purr");
    assert!(archive.is_file());
    let out2 = t.join("two");
    let (code, _, err) = purr(&[os(&["auto", "-o"]), vec![p(&out2), p(&archive)]].concat());
    assert_eq!(code, 0, "{err}");
    assert_eq!(std::fs::read(out2.join("a.txt")).unwrap(), text(50_000, 5));
    // An archive together with a plain file is a compress of both.
    let out3 = t.join("three");
    let (code, _, err) = purr(&[os(&["auto", "-o"]), vec![p(&out3), p(&archive), p(&a)]].concat());
    assert_eq!(code, 0, "{err}");
    assert_eq!(files_under(&out3).len(), 1);
}

#[test]
fn stdin_paths_take_encoded_names_and_a_job_without_events_runs_to_the_end() {
    let t = Tmp::new("stdin");
    // A name that is not valid Unicode travels as hex.
    let odd = t.0.join(OsString::from_wide(&[0x6F, 0x64, 0x64, 0xD800, 0x2E, 0x74, 0x78, 0x74]));
    write(&odd, &text(20_000, 6));
    let plain = t.join("plain.txt");
    write(&plain, &text(20_000, 7));
    let dest = t.join("out");
    std::fs::create_dir_all(&dest).unwrap();
    let input = format!("{}\n{}\n\nc\n", events::encode_path(&odd), events::encode_path(&plain));
    assert!(input.contains("hex:"));
    // Without --events the `c` after the empty line is never read, and end of input means nothing.
    let (code, out, err) = purr_in(
        &[os(&["c", "--stdin-paths", "-o"]), vec![p(&dest.join("both.purr"))]].concat(),
        &input,
    );
    assert_eq!(code, 0, "{out}{err}");
    let x = t.join("x");
    let (code, _, _) = purr(&[os(&["x", "-o"]), vec![p(&x), p(&dest.join("both.purr"))]].concat());
    assert_eq!(code, 0);
    let folder = x.join("both");
    assert_eq!(std::fs::read(folder.join(odd.file_name().unwrap())).unwrap(), text(20_000, 6));
    // A job whose standard input is already at its end runs normally.
    let (code, _, _) =
        purr_in(&[os(&["c", "-o"]), vec![p(&dest.join("p.purr")), p(&plain)]].concat(), "");
    assert_eq!(code, 0);
    let (code, _, err) = purr_in(&os(&["c", "--stdin-paths"]), "");
    assert_eq!(code, 2, "{err}");
}

#[test]
fn events_report_progress_and_finish_with_d() {
    let t = Tmp::new("events");
    let src = t.join("src");
    write(&src.join("a.txt"), &text(3 << 20, 8));
    write(&src.join("b.txt"), &text(1 << 20, 9));
    let dest = t.join("out");
    let (tx, out, h) =
        worker([os(&["auto", "--events", "--stdin-paths", "-o"]), vec![p(&dest)]].concat());
    tx.send(format!("{}\n\n", events::encode_path(&src))).unwrap();
    let code = h.join().unwrap();
    drop(tx);
    assert_eq!(code, 0);
    let ev = out.events();
    assert_eq!(ev[0], Event::Hello { version: 1 });
    let totals: Vec<&Event> = ev.iter().filter(|e| matches!(e, Event::Totals { .. })).collect();
    assert_eq!(totals, [&Event::Totals { files: 2, dirs: 1, bytes: 4 << 20 }]);
    let Some(Event::Done { op, files, src: s, path, .. }) = ev.last() else {
        panic!("{ev:?}");
    };
    assert_eq!((*op, *files, s), (Op::Compress, 2, &src));
    assert_eq!(path, &dest.join("src.purr"));
    for e in &ev {
        if let Event::Progress { phase, done, total, .. } = e {
            assert!(matches!(phase, 1 | 2), "{e:?}");
            assert!(done <= total, "{e:?}");
        }
    }
}

#[test]
fn events_pause_resume_and_cancel_by_command_and_by_end_of_input() {
    let t = Tmp::new("commands");
    let src = big_input(&t);
    let args =
        |dest: &Path| [os(&["auto", "--events", "--stdin-paths", "-o"]), vec![p(dest)]].concat();
    let finished = |out: &Shared| {
        out.events().iter().any(|e| matches!(e, Event::Done { .. } | Event::Failed { .. }))
    };

    // p holds the job, r lets it finish.
    let dest = t.join("paused");
    let (tx, out, h) = worker(args(&dest));
    tx.send(format!("{}\n\n", events::encode_path(&src))).unwrap();
    wait_for("packing to start", || {
        out.events().iter().any(|e| matches!(e, Event::Progress { .. }))
    });
    tx.send("p\n".into()).unwrap();
    // Paused, the output stops growing; a job that is not paused would print progress and finish.
    let mut last = (0, Instant::now());
    wait_for("the output to settle", || {
        let n = out.0.lock().unwrap().len();
        if n != last.0 {
            last = (n, Instant::now());
        }
        last.1.elapsed() > Duration::from_millis(500)
    });
    assert!(!finished(&out), "{:?}", out.events());
    tx.send("r\n".into()).unwrap();
    assert_eq!(h.join().unwrap(), 0);
    assert!(matches!(out.events().last(), Some(Event::Done { .. })));
    drop(tx);

    // c cancels: the part file goes, then E with code 7 and nothing left behind.
    for by_eof in [false, true] {
        let dest = t.join(format!("cancel {by_eof}"));
        let (tx, out, h) = worker(args(&dest));
        tx.send(format!("{}\n\n", events::encode_path(&src))).unwrap();
        wait_for("the part file", || !files_under(&dest).is_empty());
        if by_eof {
            drop(tx);
        } else {
            tx.send("c\n".into()).unwrap();
        }
        // No timing assert in cargo test (PLAN 14): the 2 s gate is tests/process.rs, ignored.
        wait_for("the part file to go", || files_under(&dest).is_empty());
        let code = h.join().unwrap();
        assert_eq!(code, 7);
        let ev = out.events();
        assert!(matches!(ev.last(), Some(Event::Failed { code: 7, .. })), "{ev:?}");
        assert!(files_under(&dest).is_empty(), "{:?}", files_under(&dest));
    }
}
