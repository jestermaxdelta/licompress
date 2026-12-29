//! Injected faults: the `failpoints` feature (I/O errors by file name) and the `fault-injection`
//! feature of compurr-typed (PURRFAIL, PURRPANI). Run with
//! `--features compurr-core/fault-injection,compurr-core/failpoints`.

#![cfg(any(feature = "failpoints", feature = "fault-injection"))]

mod common;

use common::*;
use compurr_core::format::{DISCARD, EntryKind};
use compurr_core::*;

fn entry<'a>(index: &'a format::Index, name: &str) -> Option<(u32, &'a format::Entry)> {
    index
        .entries
        .iter()
        .enumerate()
        .find(|(_, e)| &*e.name == name.as_bytes())
        .map(|(i, e)| (i as u32, e))
}

#[cfg(feature = "failpoints")]
#[test]
fn write_errors_and_a_full_disk_leave_no_file() {
    let t = Tmp::new("writefault");
    let src = t.join("src");
    write(&src.join("a.txt"), &text(400_000, 1));
    write(&src.join("b.bin"), &noise(300_000, 2));
    let ctl = Control::new();
    let out = t.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let r = compress(
        std::slice::from_ref(&src),
        &Dest::File(out.join("x diskfull-5000.purr")),
        &Options::default(),
        &ctl,
    );
    assert!(
        matches!(&r, Err(Error::DiskFull { path }) if path.ends_with("x diskfull-5000.purr")),
        "{r:?}"
    );
    assert_eq!(r.as_ref().unwrap_err().exit_code(), 4);
    let r = compress(
        std::slice::from_ref(&src),
        &Dest::File(out.join("y failwrite-100.purr")),
        &Options::default(),
        &ctl,
    );
    assert!(matches!(r, Err(Error::Io { code: 29, .. })), "{r:?}");
    // The index write fails too: the limit sits just below the end.
    let ok = compress(
        std::slice::from_ref(&src),
        &Dest::Dir(t.join("probe")),
        &Options::default(),
        &ctl,
    )
    .unwrap();
    let late = format!("z diskfull-{}.purr", ok.bytes_out - 10);
    let r = compress(&[src], &Dest::File(out.join(late)), &Options::default(), &ctl);
    assert!(matches!(r, Err(Error::DiskFull { .. })), "{r:?}");
    assert!(names(&out).is_empty(), "{:?}", names(&out));
}

#[cfg(feature = "failpoints")]
#[test]
fn a_read_error_mid_file_drops_the_file_and_discards_its_bytes() {
    let t = Tmp::new("readfault");
    let src = t.join("src");
    // Same codec and class, so they share one chunk; the failing file sits between the others.
    write(&src.join("a.txt"), &text(300_000, 3));
    write(&src.join("b failread-200000.txt"), &text(500_000, 4));
    write(&src.join("c.txt"), &text(300_000, 5));
    let ctl = Control::new();
    let s =
        compress(std::slice::from_ref(&src), &Dest::Dir(t.join("out")), &Options::default(), &ctl)
            .unwrap();
    assert_eq!(s.files, 2);
    assert_eq!(s.warnings.len(), 1, "{:?}", s.warnings);
    assert_eq!(s.warnings[0].kind, WarningKind::Unreadable(33));
    assert!(s.warnings[0].path.ends_with("b failread-200000.txt"));
    let index = list(&s.output).unwrap();
    assert!(entry(&index, "b failread-200000.txt").is_none());
    let discards: u64 = index
        .chunks
        .iter()
        .flat_map(|c| &c.extents)
        .filter(|e| e.entry == DISCARD)
        .map(|e| e.raw_len)
        .sum();
    assert_eq!(discards, 200_000);
    let x = extract(&s.output, &Dest::Dir(t.join("x")), &Options::default(), &ctl).unwrap();
    assert_eq!(names(&x.output), ["a.txt", "c.txt"]);
    for f in ["a.txt", "c.txt"] {
        assert_eq!(std::fs::read(x.output.join(f)).unwrap(), std::fs::read(src.join(f)).unwrap());
    }
    // Light: zstd pads the missing bytes, which are discarded as well.
    let l = compress(
        std::slice::from_ref(&src),
        &Dest::Dir(t.join("light")),
        &opts(Profile::Fast),
        &ctl,
    )
    .unwrap();
    let x = extract(&l.output, &Dest::Dir(t.join("lx")), &Options::default(), &ctl).unwrap();
    assert_eq!(names(&x.output), ["a.txt", "c.txt"]);
}

#[cfg(feature = "failpoints")]
#[test]
fn files_that_shrink_or_grow_are_stored_as_read_and_flagged() {
    let t = Tmp::new("changes");
    let src = t.join("src");
    let body = text(5_000, 6);
    write(&src.join("s shrink-1000.txt"), &body);
    write(&src.join("empty shrink-0.txt"), &body);
    write(&src.join("g grow-10.txt"), &body);
    let ctl = Control::new();
    for profile in [Profile::Balanced, Profile::Fast] {
        let s = compress(
            std::slice::from_ref(&src),
            &Dest::Dir(t.join(format!("{profile:?}"))),
            &opts(profile),
            &ctl,
        )
        .unwrap();
        let changed =
            s.warnings.iter().filter(|w| w.kind == WarningKind::ChangedWhileReading).count();
        assert_eq!(changed, 3, "{:?}", s.warnings);
        let index = list(&s.output).unwrap();
        let (_, empty) = entry(&index, "empty shrink-0.txt").unwrap();
        assert_eq!((empty.size, empty.changed_while_read), (0, true));
        let (_, shrunk) = entry(&index, "s shrink-1000.txt").unwrap();
        let (_, grown) = entry(&index, "g grow-10.txt").unwrap();
        assert_eq!((shrunk.size, shrunk.changed_while_read), (1000, true));
        assert_eq!((grown.size, grown.changed_while_read), (5000, true));
        let x = extract(
            &s.output,
            &Dest::Dir(t.join(format!("x{profile:?}"))),
            &Options::default(),
            &ctl,
        )
        .unwrap();
        assert_eq!(std::fs::read(x.output.join("s shrink-1000.txt")).unwrap(), &body[..1000]);
        assert_eq!(std::fs::read(x.output.join("g grow-10.txt")).unwrap(), body);
    }
}

#[cfg(feature = "failpoints")]
#[test]
fn a_canonical_that_changes_after_dedup_demotes_its_duplicates() {
    let t = Tmp::new("mutate");
    let src = t.join("src");
    let body = noise(100_000, 7);
    write(&src.join("a mutate.bin"), &body);
    write(&src.join("b.bin"), &body);
    write(&src.join("c.bin"), &body);
    // A control pair that stays a duplicate.
    write(&src.join("d.txt"), &text(50_000, 8));
    write(&src.join("e.txt"), &text(50_000, 8));
    let ctl = Control::new();
    let s =
        compress(std::slice::from_ref(&src), &Dest::Dir(t.join("out")), &Options::default(), &ctl)
            .unwrap();
    let index = list(&s.output).unwrap();
    let (a, ea) = entry(&index, "a mutate.bin").unwrap();
    assert!(ea.changed_while_read);
    for n in ["b.bin", "c.bin"] {
        assert_eq!(entry(&index, n).unwrap().1.dup_of, None, "{n}");
    }
    let (d, _) = entry(&index, "d.txt").unwrap();
    assert_eq!(entry(&index, "e.txt").unwrap().1.dup_of, Some(d));
    assert!(s.warnings.iter().any(|w| w.kind == WarningKind::ChangedWhileReading && w.path.ends_with("a mutate.bin")));
    let _ = a;
    let x = extract(&s.output, &Dest::Dir(t.join("x")), &Options::default(), &ctl).unwrap();
    let mut flipped = body.clone();
    flipped[0] ^= 1;
    assert_eq!(std::fs::read(x.output.join("a mutate.bin")).unwrap(), flipped);
    assert_eq!(std::fs::read(x.output.join("b.bin")).unwrap(), body);
    assert_eq!(std::fs::read(x.output.join("c.bin")).unwrap(), body);
    assert_eq!(std::fs::read(x.output.join("e.txt")).unwrap(), text(50_000, 8));
}

#[cfg(feature = "fault-injection")]
#[test]
fn purrfail_is_caught_by_verify_and_redone_without_typed() {
    let t = Tmp::new("purrfail");
    let src = t.join("src");
    let bad = [b"PURRFAIL".as_slice(), &noise(5_000, 9)].concat();
    let good = [b"PURRTEST".as_slice(), &text(20_000, 10)].concat();
    write(&src.join("bad.bin"), &bad);
    write(&src.join("good.bin"), &good);
    let ctl = Control::new();
    let s =
        compress(std::slice::from_ref(&src), &Dest::Dir(t.join("out")), &Options::default(), &ctl)
            .unwrap();
    assert!(s.retried_without_typed);
    // The longest typed unit of either attempt, rounded up to a whole millisecond.
    assert!(s.typed_unit_max_ms >= 1);
    let index = list(&s.output).unwrap();
    let (b, _) = entry(&index, "bad.bin").unwrap();
    let (g, _) = entry(&index, "good.bin").unwrap();
    let typed_of = |e: u32| {
        index.chunks.iter().flat_map(|c| &c.extents).any(|x| x.entry == e && x.transform.is_typed())
    };
    assert!(!typed_of(b), "the failing file went generic");
    assert!(typed_of(g), "the good file kept its typed extent");
    assert_eq!(index.required_features(), format::FEATURE_TEST);
    let x = extract(&s.output, &Dest::Dir(t.join("x")), &Options::default(), &ctl).unwrap();
    assert_eq!(std::fs::read(x.output.join("bad.bin")).unwrap(), bad);
    assert_eq!(std::fs::read(x.output.join("good.bin")).unwrap(), good);
}

#[cfg(feature = "fault-injection")]
#[test]
fn purrpani_becomes_a_fallback() {
    let t = Tmp::new("purrpani");
    let src = t.join("src");
    let body = [b"PURRPANI".as_slice(), &text(30_000, 11)].concat();
    write(&src.join("panics.bin"), &body);
    let ctl = Control::new();
    let s =
        compress(std::slice::from_ref(&src), &Dest::Dir(t.join("out")), &Options::default(), &ctl)
            .unwrap();
    assert_eq!(s.fallbacks, 1);
    assert!(!s.retried_without_typed);
    let index = list(&s.output).unwrap();
    assert!(index.chunks.iter().flat_map(|c| &c.extents).all(|x| !x.transform.is_typed()));
    assert!(index.entries.iter().all(|e| e.kind == EntryKind::Dir || e.size == body.len() as u64));
    let x = extract(&s.output, &Dest::Dir(t.join("x")), &Options::default(), &ctl).unwrap();
    assert_eq!(std::fs::read(x.output.join("panics.bin")).unwrap(), body);
}

#[cfg(feature = "failpoints")]
#[test]
fn damage_after_the_chunk_checks_is_found_before_publishing() {
    let t = Tmp::new("lateflip");
    let src = t.join("src");
    write(&src.join("a.bin"), &noise(3 << 20, 5));
    let ctl = Control::new();
    let ok =
        compress(std::slice::from_ref(&src), &Dest::Dir(t.join("ok")), &Options::default(), &ctl)
            .unwrap();
    let out = t.join("out");
    std::fs::create_dir_all(&out).unwrap();
    // In the first frame, in the middle of the data, and in the end of the file.
    for at in [100, ok.bytes_out / 2, ok.bytes_out - 3] {
        let r = compress(
            std::slice::from_ref(&src),
            &Dest::File(out.join(format!("x flipbyte-{at}.purr"))),
            &Options::default(),
            &ctl,
        );
        assert!(matches!(r, Err(Error::VerifyFailed { .. })), "{at}: {r:?}");
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
    }
}

#[cfg(feature = "failpoints")]
#[test]
fn a_panic_ends_the_job_without_a_cancel() {
    let t = Tmp::new("latepanic");
    let src = t.join("src");
    write(&src.join("a.txt"), &text(100_000, 1));
    let out = t.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let dest = Dest::File(out.join("x panicdone.purr"));
    std::thread::spawn(move || {
        tx.send(compress(&[src], &dest, &Options::default(), &Control::new())).unwrap();
    });
    let r = rx.recv_timeout(std::time::Duration::from_secs(60)).expect("the job hangs");
    assert!(matches!(r, Err(Error::Internal(_))), "{r:?}");
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
}

#[cfg(feature = "fault-injection")]
#[test]
fn text_left_over_by_typed_files_counts_towards_the_fast_text_limit() {
    let t = Tmp::new("textlimit");
    let src = t.join("src");
    for i in 0..24 {
        for tag in ["PURETEXT", "PURRFAIL"] {
            let mut raw = vec![b'a'; 512 << 10];
            raw[..12].copy_from_slice(format!("{tag}{i:04}").as_bytes());
            write(&src.join(format!("{tag}_{i}.txt")), &raw);
        }
    }
    let ctl = Control::new();
    let opts = Options { profile: Profile::Fast, ..Default::default() };
    let s = compress(&[src], &Dest::Dir(t.join("out")), &opts, &ctl).unwrap();
    assert_eq!(s.fallbacks, 24);
    let index = list(&s.output).unwrap();
    let ppmd: u64 = index
        .chunks
        .iter()
        .filter(|c| matches!(c.codec, format::Codec::Ppmd7 { .. }))
        .map(|c| c.dec_len)
        .sum();
    assert_eq!(ppmd, 16 << 20);
}
