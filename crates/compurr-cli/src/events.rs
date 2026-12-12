//! Worker protocol, version 1 (docs/plan/CONTRACTS.md 8.2): one event per line, UTF-8, fields
//! separated by one tab. Path fields use `encode_path`. Nothing is escaped, because a Windows
//! path cannot contain a tab or a line break.

use std::path::PathBuf;

pub use compurr_core::{decode_path, encode_path};

pub const PROTOCOL: u32 = 1;

/// 'c', 'x', 't'.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Compress,
    Extract,
    Test,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Event {
    Hello {
        version: u32,
    },
    Scanning {
        files: u64,
        bytes: u64,
    },
    Totals {
        files: u64,
        dirs: u64,
        bytes: u64,
    },
    Progress {
        phase: u8,
        done: u64,
        total: u64,
        out: u64,
    },
    Warning {
        kind: u8,
        code: u32,
        path: PathBuf,
    },
    Done {
        op: Op,
        warnings: u64,
        fallbacks: u64,
        bytes_in: u64,
        bytes_out: u64,
        files: u64,
        dirs: u64,
        ms: u64,
        retried: bool,
        src: PathBuf,
        path: PathBuf,
    },
    Failed {
        code: u8,
        path: PathBuf,
        message: String,
    },
}

/// One protocol line, without the newline.
pub fn format(event: &Event) -> String {
    match event {
        Event::Hello { version } => format!("H\t{version}"),
        Event::Scanning { files, bytes } => format!("S\t{files}\t{bytes}"),
        Event::Totals { files, dirs, bytes } => format!("T\t{files}\t{dirs}\t{bytes}"),
        Event::Progress { phase, done, total, out } => {
            format!("P\t{phase}\t{done}\t{total}\t{out}")
        }
        Event::Warning { kind, code, path } => {
            format!("W\t{kind}\t{code}\t{}", encode_path(path))
        }
        Event::Done {
            op,
            warnings,
            fallbacks,
            bytes_in,
            bytes_out,
            files,
            dirs,
            ms,
            retried,
            src,
            path,
        } => {
            let op = match op {
                Op::Compress => 'c',
                Op::Extract => 'x',
                Op::Test => 't',
            };
            format!(
                "D\t{op}\t{warnings}\t{fallbacks}\t{bytes_in}\t{bytes_out}\t{files}\t{dirs}\t{ms}\t{}\t{}\t{}",
                u8::from(*retried),
                encode_path(src),
                encode_path(path)
            )
        }
        Event::Failed { code, path, message } => {
            // The message is the last field; a line break or tab inside it would break the framing.
            let message = message.replace(['\t', '\r', '\n'], " ");
            format!("E\t{code}\t{}\t{message}", encode_path(path))
        }
    }
}

/// None for a line this version does not know (the reader ignores it).
pub fn parse(line: &str) -> Option<Event> {
    let (kind, rest) = line.split_once('\t')?;
    if kind == "E" {
        // The message runs to the end of the line.
        let mut fields = rest.splitn(3, '\t');
        return Some(Event::Failed {
            code: fields.next()?.parse().ok()?,
            path: decode_path(fields.next()?),
            message: fields.next()?.to_owned(),
        });
    }
    let fields: Vec<&str> = rest.split('\t').collect();
    fn num<T: std::str::FromStr>(field: &str) -> Option<T> {
        field.parse().ok()
    }
    Some(match (kind, fields.as_slice()) {
        ("H", [version]) => Event::Hello { version: num(version)? },
        ("S", [files, bytes]) => Event::Scanning { files: num(files)?, bytes: num(bytes)? },
        ("T", [files, dirs, bytes]) => {
            Event::Totals { files: num(files)?, dirs: num(dirs)?, bytes: num(bytes)? }
        }
        ("P", [phase, done, total, out]) => Event::Progress {
            phase: num(phase)?,
            done: num(done)?,
            total: num(total)?,
            out: num(out)?,
        },
        ("W", [kind, code, path]) => {
            Event::Warning { kind: num(kind)?, code: num(code)?, path: decode_path(path) }
        }
        (
            "D",
            [op, warnings, fallbacks, bytes_in, bytes_out, files, dirs, ms, retried, src, path],
        ) => Event::Done {
            op: match *op {
                "c" => Op::Compress,
                "x" => Op::Extract,
                "t" => Op::Test,
                _ => return None,
            },
            warnings: num(warnings)?,
            fallbacks: num(fallbacks)?,
            bytes_in: num(bytes_in)?,
            bytes_out: num(bytes_out)?,
            files: num(files)?,
            dirs: num(dirs)?,
            ms: num(ms)?,
            retried: match *retried {
                "0" => false,
                "1" => true,
                _ => return None,
            },
            src: decode_path(src),
            path: decode_path(path),
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    fn odd_path() -> PathBuf {
        // "C:\a" + an unpaired surrogate: not Unicode, so it travels as hex.
        PathBuf::from(OsString::from_wide(&[0x43, 0x3A, 0x5C, 0x61, 0xDC00]))
    }

    fn every_variant() -> Vec<(Event, String)> {
        vec![
            (Event::Hello { version: PROTOCOL }, "H\t1".into()),
            (
                Event::Scanning {
                    files: 12,
                    bytes: 3_456,
                },
                "S\t12\t3456".into(),
            ),
            (
                Event::Totals {
                    files: 12,
                    dirs: 3,
                    bytes: u64::MAX,
                },
                "T\t12\t3\t18446744073709551615".into(),
            ),
            (
                Event::Progress {
                    phase: 2,
                    done: 50,
                    total: 100,
                    out: 20,
                },
                "P\t2\t50\t100\t20".into(),
            ),
            (
                Event::Warning {
                    kind: 1,
                    code: 32,
                    path: PathBuf::from(r"C:\in\locked file.bin"),
                },
                "W\t1\t32\tC:\\in\\locked file.bin".into(),
            ),
            (
                Event::Warning {
                    kind: 3,
                    code: 0,
                    path: odd_path(),
                },
                "W\t3\t0\thex:43003a005c00610000dc".into(),
            ),
            (
                Event::Done {
                    op: Op::Compress,
                    warnings: 1,
                    fallbacks: 2,
                    bytes_in: 1_310_720,
                    bytes_out: 931_000,
                    files: 7,
                    dirs: 2,
                    ms: 1_160,
                    retried: true,
                    src: PathBuf::from(r"C:\in\report.docx"),
                    path: PathBuf::from(r"C:\in\report.docx and 6 more.purr"),
                },
                "D\tc\t1\t2\t1310720\t931000\t7\t2\t1160\t1\tC:\\in\\report.docx\tC:\\in\\report.docx and 6 more.purr"
                    .into(),
            ),
            (
                Event::Done {
                    op: Op::Extract,
                    warnings: 0,
                    fallbacks: 0,
                    bytes_in: 10,
                    bytes_out: 20,
                    files: 1,
                    dirs: 0,
                    ms: 5,
                    retried: false,
                    src: odd_path(),
                    path: PathBuf::from("hex:starts like the escape"),
                },
                format!(
                    "D\tx\t0\t0\t10\t20\t1\t0\t5\t0\thex:43003a005c00610000dc\t{}",
                    encode_path(std::path::Path::new("hex:starts like the escape"))
                ),
            ),
            (
                Event::Done {
                    op: Op::Test,
                    warnings: 0,
                    fallbacks: 0,
                    bytes_in: 0,
                    bytes_out: 0,
                    files: 0,
                    dirs: 0,
                    ms: 0,
                    retried: false,
                    src: PathBuf::from(r"D:\a.purr"),
                    path: PathBuf::from(r"D:\a.purr"),
                },
                "D\tt\t0\t0\t0\t0\t0\t0\t0\t0\tD:\\a.purr\tD:\\a.purr".into(),
            ),
            (
                Event::Failed {
                    code: 5,
                    path: PathBuf::from(r"C:\in\photos.purr"),
                    message: r"not an archive: C:\in\photos.purr".into(),
                },
                "E\t5\tC:\\in\\photos.purr\tnot an archive: C:\\in\\photos.purr".into(),
            ),
            (
                Event::Failed {
                    code: 9,
                    path: odd_path(),
                    message: String::new(),
                },
                "E\t9\thex:43003a005c00610000dc\t".into(),
            ),
        ]
    }

    #[test]
    fn every_variant_formats_and_parses_back() {
        for (event, line) in every_variant() {
            assert_eq!(format(&event), line);
            assert_eq!(parse(&line), Some(event));
        }
    }

    #[test]
    fn a_message_cannot_break_the_line() {
        let event = Event::Failed {
            code: 3,
            path: PathBuf::from(r"C:\x"),
            message: "first\tsecond\r\nthird".into(),
        };
        let line = format(&event);
        assert_eq!(line, "E\t3\tC:\\x\tfirst second  third");
        assert!(matches!(parse(&line), Some(Event::Failed { code: 3, .. })));
    }

    #[test]
    fn unknown_and_malformed_lines_are_ignored() {
        for line in [
            "",
            "H",
            "H\t",
            "H\tone",
            "H\t1\t2",
            "Z\t1",
            "S\t1",
            "P\t1\t2\t3",
            "P\t256\t2\t3\t4",
            "W\t1\t2",
            "D\tq\t0\t0\t0\t0\t0\t0\t0\t0\ta\tb",
            "D\tc\t0\t0\t0\t0\t0\t0\t0\t2\ta\tb",
            "D\tc\t0\t0\t0\t0\t0\t0\t0\t0\ta",
            "E\t5\tpath-without-message",
            "E\t300\ta\tb",
            "hello",
        ] {
            assert_eq!(parse(line), None, "{line:?}");
        }
    }
}
