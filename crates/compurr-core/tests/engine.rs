//! Round trips, names and places, metadata, damage, cancel and pause of the whole engine.

mod common;

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};

use common::*;
use compurr_core::format::{self, EntryKind};
use compurr_core::*;

fn mixed_tree(root: &Path) {
    write(&root.join("notes.txt"), &text(300_000, 1));
    write(&root.join("copy of notes.txt"), &text(300_000, 1));
    write(&root.join("noise.bin"), &noise(200_000, 2));
    write(&root.join("deep/er/still/data.csv"), &text(70_000, 3));
    write(&root.join("deep/empty.txt"), b"");
    write(&root.join("Übung 猫.txt"), b"unicode name");
    write(&root.join("tiny"), b"x");
    std::fs::create_dir_all(root.join("empty folder")).unwrap();
}

#[test]
fn both_profiles_round_trip_and_test_clean() {
    let t = Tmp::new("roundtrip");
    let src = t.join("Photos");
    mixed_tree(&src);
    let ctl = Control::new();
    for profile in [Profile::Balanced, Profile::Light] {
        let out = t.join(format!("{profile:?}"));
        let s = compress(std::slice::from_ref(&src), &Dest::Dir(out.clone()), &opts(profile), &ctl)
            .unwrap();
        assert_eq!(s.output, out.join("Photos.purr"));
        assert_eq!((s.files, s.dirs), (7, 5));
        assert!(s.bytes_out < s.bytes_in / 2, "{s:?}");
        assert_eq!(s.warning_count, 0, "{:?}", s.warnings);
        assert!(s.routes.iter().any(|r| r.route == Route::Dup && r.files == 1));
        assert_eq!(ctl.packed.load(Ordering::Relaxed), ctl.total.load(Ordering::Relaxed));
        assert_eq!(ctl.verified.load(Ordering::Relaxed), ctl.total.load(Ordering::Relaxed));
        assert_eq!(ctl.written.load(Ordering::Relaxed), s.bytes_out);
        let index = list(&s.output).unwrap();
        assert_eq!(
            archive_requirements(&s.output).unwrap(),
            (index.info.profile, decode_need(&index))
        );
        assert_eq!(index.info.profile, (profile == Profile::Balanced) as u8);
        let tested = test(&s.output, &opts(profile), &ctl).unwrap();
        assert_eq!(tested.bytes_out, s.bytes_in);
        let x = extract(&s.output, &Dest::Dir(out.join("x")), &opts(profile), &ctl).unwrap();
        assert_eq!(x.output, out.join("x").join("Photos"));
        assert_same_tree(&src, &x.output);
        // No part files or journals stay behind.
        assert_eq!(names(&out), ["Photos.purr", "x"]);
        assert_eq!(names(&out.join("x")), ["Photos"]);
    }
}

#[test]
fn short_repeats_use_a_small_dictionary_and_survive_unsampled_changes() {
    let t = Tmp::new("repeat");
    let src = t.join("repeats");
    let mut data = b"same record, same result\r\n".repeat(700_000);
    data[1_000_000..1_100_000].copy_from_slice(&noise(100_000, 75));
    write(&src.join("one.log"), &data);
    write(&src.join("two.log"), &data);
    let ctl = Control::new();
    let o = Options { budget_mib: 128, ..Options::default() };
    let s = compress(std::slice::from_ref(&src), &Dest::Dir(t.join("out")), &o, &ctl).unwrap();
    let index = list(&s.output).unwrap();
    assert_eq!(s.warning_count, 0);
    assert_eq!(index.chunks.len(), 1);
    assert_eq!(index.chunks[0].codec, format::Codec::Lzma2 { dict_size: 64 << 10 });
    assert_eq!(index.chunks[0].dec_len, data.len() as u64);
    let x = extract(&s.output, &Dest::Dir(t.join("x")), &o, &ctl).unwrap();
    assert_same_tree(&src, &x.output);
}

#[test]
fn padding_at_four_positions_does_not_force_a_small_dictionary() {
    let t = Tmp::new("padded");
    let src = t.join("mixed.bin");
    let mut data = noise(128 << 10, 32).repeat(16);
    let span = data.len() - (64 << 10);
    for i in 0..4 {
        let start = span * i / 3;
        data[start..start + (64 << 10)].fill(0);
    }
    write(&src, &data);
    let s = compress(&[src], &Dest::Dir(t.join("out")), &opts(Profile::Balanced), &Control::new())
        .unwrap();
    let index = list(&s.output).unwrap();
    assert_ne!(index.chunks[0].codec, format::Codec::Lzma2 { dict_size: 64 << 10 });
    assert!(s.bytes_out < 200_000);
}

#[test]
fn large_repeated_duplicate_crosses_a_chunk_boundary() {
    let t = Tmp::new("longrun");
    let src = t.join("logs");
    std::fs::create_dir(&src).unwrap();
    for name in ["one", "two"] {
        std::fs::File::create(src.join(name)).unwrap().set_len((65 << 20) + 1).unwrap();
    }
    let ctl = Control::new();
    let o = Options { budget_mib: 128, ..Options::default() };
    let s = compress(&[src], &Dest::Dir(t.join("out")), &o, &ctl).unwrap();
    assert_eq!(s.warning_count, 0);
    let index = list(&s.output).unwrap();
    assert_eq!(index.chunks.len(), 2);
    assert_eq!(index.entries.iter().filter(|e| e.dup_of.is_some()).count(), 1);
    assert_eq!(index.chunks[0].dec_len, 64 << 20);
    assert_eq!(index.chunks[1].dec_len, (1 << 20) + 1);
    assert!(index.chunks.iter().all(|c| c.codec == format::Codec::Lzma2 { dict_size: 64 << 10 }));
    test(&s.output, &o, &ctl).unwrap();
}

#[test]
fn tiny_digest_dedup_distinguishes_same_size_and_same_prefix() {
    let t = Tmp::new("tiny");
    let src = t.join("tiny");
    let sizes = [1, 4096, 4097, 65_536, 131_072, 131_073];
    for len in sizes {
        let mut data = vec![b'a'; len];
        write(&src.join(format!("{len}.JSON")), &data);
        write(&src.join(format!("{len}.copy.json")), &data);
        // At 128 KiB + 1 this byte is outside both samples.
        data[if len > 131_072 { 65_536 } else { len - 1 }] = b'b';
        write(&src.join(format!("{len}.different.Json")), &data);
    }
    let ctl = Control::new();
    let o = opts(Profile::Light);
    let s = compress(std::slice::from_ref(&src), &Dest::Dir(t.join("out")), &o, &ctl).unwrap();
    assert_eq!(s.warning_count, 0);
    assert!(s.routes.iter().any(|r| r.route == Route::Dup && r.files == sizes.len() as u64));
    let x = extract(&s.output, &Dest::Dir(t.join("x")), &o, &ctl).unwrap();
    assert_same_tree(&src, &x.output);
}

#[test]
fn threads_one_gives_identical_bytes() {
    let t = Tmp::new("determinism");
    let src = t.join("src");
    mixed_tree(&src);
    let ctl = Control::new();
    let o = Options { threads: 1, ..Options::default() };
    let a = compress(std::slice::from_ref(&src), &Dest::Dir(t.join("a")), &o, &ctl).unwrap();
    let b = compress(std::slice::from_ref(&src), &Dest::Dir(t.join("b")), &o, &ctl).unwrap();
    assert_eq!(std::fs::read(a.output).unwrap(), std::fs::read(b.output).unwrap());
}

#[test]
fn names_and_places_follow_section_12() {
    let t = Tmp::new("names");
    let file = t.join("in/report.docx");
    write(&file, &text(5000, 4));
    let ctl = Control::new();
    let o = Options::default();
    // One file: beside it, never overwriting.
    let a = compress(std::slice::from_ref(&file), &Dest::Auto, &o, &ctl).unwrap();
    let b = compress(std::slice::from_ref(&file), &Dest::Auto, &o, &ctl).unwrap();
    assert_eq!(a.output, t.join("in/report.docx.purr"));
    assert_eq!(b.output, t.join("in/report.docx (2).purr"));
    // A single top-level file extracts as that file, numbered when taken.
    let x = extract(&a.output, &Dest::Auto, &o, &ctl).unwrap();
    assert_eq!(x.output, t.join("in/report (2).docx"));
    assert_eq!(std::fs::read(&x.output).unwrap(), std::fs::read(&file).unwrap());
    // Several inputs: "<first> and N more", the later duplicate name gets " (2)".
    let other = t.join("other/report.docx");
    write(&other, b"second");
    let c = compress(&[file.clone(), other.clone()], &Dest::Dir(t.join("out")), &o, &ctl).unwrap();
    assert_eq!(c.output, t.join("out/report.docx and 1 more.purr"));
    assert_eq!(c.warnings.len(), 1);
    assert_eq!(c.warnings[0].kind, WarningKind::DuplicateName);
    let index = list(&c.output).unwrap();
    let tops: Vec<_> =
        index.entries.iter().map(|e| String::from_utf8_lossy(&e.name).into_owned()).collect();
    assert_eq!(tops, ["report.docx", "report (2).docx"]);
    // Several top-level entries: a folder named after the archive.
    let x = extract(&c.output, &Dest::Auto, &o, &ctl).unwrap();
    assert_eq!(x.output, t.join("out/report.docx and 1 more"));
    assert_eq!(names(&x.output), ["report (2).docx", "report.docx"]);
    // An archive not named .purr gives "<name> extracted".
    let renamed = t.join("out/backup.bin");
    std::fs::copy(&c.output, &renamed).unwrap();
    let x = extract(&renamed, &Dest::Auto, &o, &ctl).unwrap();
    assert_eq!(x.output, t.join("out/backup.bin extracted"));
    // Dest::File names the archive.
    let f = compress(std::slice::from_ref(&file), &Dest::File(t.join("named/x.purr")), &o, &ctl);
    assert!(matches!(f, Err(Error::Io { .. })), "the folder of Dest::File must exist");
    std::fs::create_dir_all(t.join("named")).unwrap();
    let f = compress(&[file], &Dest::File(t.join("named/x.purr")), &o, &ctl).unwrap();
    assert_eq!(f.output, t.join("named/x.purr"));
    assert_eq!(
        default_output_name(&[t.join("a"), t.join("b"), t.join("c")]).unwrap(),
        "a and 2 more.purr"
    );
}

#[test]
fn output_inside_the_input_is_skipped() {
    let t = Tmp::new("selfskip");
    let src = t.join("src");
    write(&src.join("a.txt"), &text(10_000, 5));
    let ctl = Control::new();
    let s =
        compress(std::slice::from_ref(&src), &Dest::Dir(src.clone()), &Options::default(), &ctl)
            .unwrap();
    assert_eq!(s.files, 1);
    assert!(s.warnings.iter().any(|w| w.kind == WarningKind::OutputSkipped), "{:?}", s.warnings);
}

#[test]
fn nothing_readable_is_nothing_to_do_and_leaves_nothing() {
    let t = Tmp::new("nothing");
    let ctl = Control::new();
    let r = compress(&[t.join("missing")], &Dest::Dir(t.join("out")), &Options::default(), &ctl);
    assert!(matches!(r, Err(Error::NothingToDo)), "{r:?}");
    assert!(names(&t.join("out")).is_empty());
    let r = compress(&[], &Dest::Auto, &Options::default(), &ctl);
    assert!(matches!(r, Err(Error::NothingToDo)));
    let not = t.join("not.purr");
    write(&not, b"PK\x03\x04 hello");
    assert!(matches!(
        extract(&not, &Dest::Auto, &Options::default(), &ctl),
        Err(Error::NotAnArchive(_))
    ));
    assert!(matches!(list(&not), Err(Error::NotAnArchive(_))));
    let cut = t.join("cut.purr");
    write(&cut, &format::MAGIC);
    assert!(matches!(test(&cut, &Options::default(), &ctl), Err(Error::Corrupt { .. })));
}

#[test]
fn a_locked_only_input_is_nothing_to_do() {
    use std::os::windows::fs::OpenOptionsExt;
    let t = Tmp::new("locked");
    let file = t.join("in/locked.txt");
    write(&file, &text(50_000, 6));
    // No sharing at all: the scan still sees it, every open for reading fails.
    let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
    let ctl = Control::new();
    for dest in [Dest::Dir(t.join("out")), Dest::Auto] {
        let r = compress(std::slice::from_ref(&file), &dest, &Options::default(), &ctl);
        assert!(matches!(r, Err(Error::NothingToDo)), "{r:?}");
        assert_eq!(r.unwrap_err().exit_code(), 10);
    }
    assert!(names(&t.join("out")).is_empty());
    assert_eq!(names(&t.join("in")), ["locked.txt"]);
    // Skipping the first file shifts both the parent and canonical file ids.
    for name in ["a", "b"] {
        write(&t.join("in/sub").join(name), b"two identical files");
    }
    let opts = Options::default();
    let packed = compress(&[t.join("in")], &Dest::Dir(t.join("out")), &opts, &ctl).unwrap();
    assert_eq!((packed.files, packed.warning_count), (2, 1));
    let entries = list(&packed.output).unwrap().entries;
    assert_eq!(entries[3].parent, Some(1));
    assert_eq!(entries[3].dup_of, Some(2));
    test(&packed.output, &opts, &ctl).unwrap();
    drop(lock);
}

#[test]
fn metadata_long_paths_and_odd_names_survive() {
    let t = Tmp::new("meta");
    let src = t.join("src");
    // A path well past 260 characters.
    let mut deep = src.clone();
    for i in 0..12 {
        deep.push(format!("folder number {i:02} with a long name"));
    }
    write(&deep.join("leaf.txt"), b"deep leaf");
    assert!(deep.as_os_str().len() > 300);
    // Names: an unpaired surrogate (not Unicode), a trailing space via the verbatim prefix.
    let odd = OsString::from_wide(&[0x61, 0xD800, 0x62]);
    write(&src.join(&odd), b"wtf-8 name");
    write(&src.join("spaces  and.dots.txt"), b"ok");
    // Attributes and times on a file and a folder.
    let ro = src.join("readonly.txt");
    write(&ro, b"read only");
    let hidden_dir = src.join("hidden folder");
    std::fs::create_dir_all(&hidden_dir).unwrap();
    write(&hidden_dir.join("inside.txt"), b"in");
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    std::fs::File::options().write(true).open(&ro).unwrap().set_modified(old).unwrap();
    set_attributes(&ro, 0x1); // READONLY
    set_attributes(&hidden_dir, 0x2 | 0x10); // HIDDEN
    let dir_time = std::fs::metadata(&hidden_dir).unwrap().last_write_time();

    let ctl = Control::new();
    let s =
        compress(std::slice::from_ref(&src), &Dest::Dir(t.join("out")), &Options::default(), &ctl)
            .unwrap();
    assert_eq!(s.warning_count, 0, "{:?}", s.warnings);
    let index = list(&s.output).unwrap();
    assert!(index.entries.iter().any(|e| e.name_is_wtf8));
    let x = extract(&s.output, &Dest::Dir(t.join("x")), &Options::default(), &ctl).unwrap();
    assert_eq!(x.warning_count, 0, "{:?}", x.warnings);
    let back = x.output.clone();
    assert_eq!(std::fs::read(back.join(&odd)).unwrap(), b"wtf-8 name");
    let rel = deep.strip_prefix(&src).unwrap();
    assert_eq!(std::fs::read(back.join(rel).join("leaf.txt")).unwrap(), b"deep leaf");
    let ro_back = back.join("readonly.txt");
    assert_eq!(attributes(&ro_back) & 0x7, 0x1);
    assert_eq!(std::fs::metadata(&ro_back).unwrap().modified().unwrap(), old);
    let dir_back = back.join("hidden folder");
    assert_eq!(attributes(&dir_back) & 0x7, 0x2);
    assert_eq!(std::fs::metadata(&dir_back).unwrap().last_write_time(), dir_time);
    let src_time = std::fs::metadata(&src).unwrap().last_write_time();
    assert_eq!(std::fs::metadata(&back).unwrap().last_write_time(), src_time);
}

#[test]
fn junctions_are_skipped_with_a_warning() {
    let t = Tmp::new("junction");
    let src = t.join("src");
    write(&src.join("real/a.txt"), b"a");
    write(&t.join("elsewhere/secret.txt"), b"not ours");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(src.join("link"))
        .arg(t.join("elsewhere"))
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    // A file symlink needs Developer Mode or elevation; test it only when it can be made.
    let file_link =
        std::os::windows::fs::symlink_file(src.join("real/a.txt"), src.join("flink")).is_ok();
    if !file_link {
        eprintln!("file symlink: not verified (cannot create one without elevation here)");
    }
    let ctl = Control::new();
    let s =
        compress(std::slice::from_ref(&src), &Dest::Dir(t.join("out")), &Options::default(), &ctl)
            .unwrap();
    let skipped = s.warnings.iter().filter(|w| w.kind == WarningKind::ReparsePointSkipped).count();
    assert_eq!(skipped, 1 + file_link as usize, "{:?}", s.warnings);
    let index = list(&s.output).unwrap();
    assert!(!index.entries.iter().any(|e| &*e.name == b"secret.txt" || &*e.name == b"link"));
    // The input itself being a junction is skipped too.
    let r = compress(&[src.join("link")], &Dest::Dir(t.join("out2")), &Options::default(), &ctl);
    assert!(matches!(r, Err(Error::NothingToDo)), "{r:?}");
}

#[test]
fn mark_of_the_web_is_copied_to_every_file() {
    let t = Tmp::new("motw");
    let src = t.join("src");
    write(&src.join("a.txt"), b"a");
    write(&src.join("d/b.txt"), b"b");
    let ctl = Control::new();
    let s =
        compress(std::slice::from_ref(&src), &Dest::Dir(t.join("out")), &Options::default(), &ctl)
            .unwrap();
    let mark = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    let mut stream = s.output.clone().into_os_string();
    stream.push(":Zone.Identifier");
    std::fs::write(PathBuf::from(stream), mark).unwrap();
    let x = extract(&s.output, &Dest::Dir(t.join("x")), &Options::default(), &ctl).unwrap();
    for f in ["a.txt", "d/b.txt"] {
        let mut st = x.output.join(f).into_os_string();
        st.push(":Zone.Identifier");
        assert_eq!(std::fs::read(PathBuf::from(st)).unwrap(), mark, "{f}");
    }
}

/// A hand-built archive with names Windows cannot hold.
#[test]
fn hostile_names_are_sanitised_on_extraction() {
    let t = Tmp::new("sanitise");
    let names_in: [&[u8]; 9] = [
        b"a<b>c.txt",
        b"CON",
        b"trail. ",
        b"Same",
        b"same",
        b"nul.txt",
        b"CONIN$",
        b"conout$.log",
        "COM\u{b9}".as_bytes(),
    ];
    let mut entries = vec![format::Entry {
        kind: EntryKind::Dir,
        parent: None,
        name: b"top".to_vec().into(),
        name_is_wtf8: false,
        size: 0,
        mtime: None,
        attrs: None,
        dup_of: None,
        changed_while_read: false,
    }];
    let mut extents = Vec::new();
    let mut stream = Vec::new();
    for (i, n) in names_in.iter().enumerate() {
        let body = format!("file {i}").into_bytes();
        entries.push(format::Entry {
            kind: EntryKind::File,
            parent: Some(0),
            name: n.to_vec().into(),
            name_is_wtf8: false,
            size: body.len() as u64,
            mtime: None,
            attrs: None,
            dup_of: None,
            changed_while_read: false,
        });
        extents.push(format::Extent {
            entry: i as u32 + 1,
            raw_off: 0,
            raw_len: body.len() as u64,
            transform: format::Transform::None,
            enc_len: body.len() as u64,
            mem_kib: 0,
            hash: format::hash128(&body),
        });
        stream.extend(body);
    }
    let mut index = format::Index {
        info: format::ArchiveInfo {
            writer: (0, 1, 0),
            profile: 1,
            max_unit_mem_kib: 0,
            max_open_mem_kib: 0,
        },
        entries,
        chunks: vec![format::Chunk {
            codec: format::Codec::Store,
            dec_len: stream.len() as u64,
            first_frame: 55,
            extents,
        }],
    };
    let mut w = format::Writer::new(Vec::new()).unwrap();
    w.data_frame(0, 0, true, &stream).unwrap();
    let (bytes, _) = w.finish(&mut index).unwrap();
    let archive = t.join("hostile.purr");
    write(&archive, &bytes);
    let ctl = Control::new();
    let x = extract(&archive, &Dest::Auto, &Options::default(), &ctl).unwrap();
    assert_eq!(x.output, t.join("top"));
    assert_eq!(
        names(&x.output),
        [
            "COM\u{b9}_",
            "CONIN$_",
            "CON_",
            "Same",
            "a_b_c.txt",
            "conout$_.log",
            "nul_.txt",
            "same (2)",
            "trail. _"
        ]
    );
    assert_eq!(x.warnings.iter().filter(|w| w.kind == WarningKind::NameSanitised).count(), 8);
}

/// Names of 242 to 255 units compress and extract (staging names are cut to fit), and an entry
/// name over 255 units is cut on extraction instead of failing the whole archive.
#[test]
fn long_names_fit_in_one_ntfs_name() {
    use std::os::windows::ffi::OsStrExt;
    let t = Tmp::new("longname");
    let ctl = Control::new();
    let o = Options::default();
    let len = |p: &Path| p.file_name().unwrap().encode_wide().count();

    // A 255-unit file name: the archive name keeps ".purr", a taken name is numbered.
    let file = t.join(format!("in/{}.txt", "y".repeat(251)));
    write(&file, b"long name");
    let a = compress(std::slice::from_ref(&file), &Dest::Auto, &o, &ctl).unwrap();
    assert_eq!(a.output, t.join(format!("in/{}.purr", "y".repeat(250))));
    let b = compress(std::slice::from_ref(&file), &Dest::Auto, &o, &ctl).unwrap();
    assert_eq!(b.output, t.join(format!("in/{} (2).purr", "y".repeat(246))));
    let x = extract(&a.output, &Dest::Auto, &o, &ctl).unwrap();
    assert_eq!(x.output, t.join(format!("in/{} (2).txt", "y".repeat(247))));
    assert_eq!(std::fs::read(&x.output).unwrap(), b"long name");
    let named = t.join(format!("in/{}.purr", "n".repeat(250)));
    let f = compress(std::slice::from_ref(&file), &Dest::File(named.clone()), &o, &ctl).unwrap();
    assert_eq!(f.output, named);
    // A chosen name over 255 units fails at create, before any work, and leaves nothing behind.
    let over = t.join(format!("in/{}.purr", "n".repeat(251)));
    match compress(std::slice::from_ref(&file), &Dest::File(over), &o, &ctl) {
        Err(Error::Io { op: "create", code: 206, .. }) => {}
        other => panic!("{other:?}"),
    }
    assert!(!part_files(&t.join("in")).iter().any(|n| n.contains(".part-")));

    // An archive named with 255 units and no ".purr": the result folders keep their suffix.
    let two = t.join("z".repeat(255));
    let pair = [file.clone(), t.join("in/two.txt")];
    write(&pair[1], b"two");
    compress(&pair, &Dest::File(two.clone()), &o, &ctl).unwrap();
    let x = extract(&two, &Dest::Auto, &o, &ctl).unwrap();
    assert_eq!(x.output, t.join(format!("{} extracted", "z".repeat(245))));
    let s = salvage(&two, &Dest::Auto, &o, &ctl).unwrap();
    assert_eq!(s.output, t.join(format!("{} salvaged", "z".repeat(246))));

    // Entry names over 255 units, by hand: cut, a file keeps its extension, collisions numbered.
    let top = "T".repeat(255);
    let names_in = [
        format!("{}.txt", "x".repeat(296)),
        format!("{}.txt", "x".repeat(300)),
        "x".repeat(765),
        format!("{}.", "d".repeat(300)),
    ];
    let mut entries = vec![format::Entry {
        kind: EntryKind::Dir,
        parent: None,
        name: top.as_bytes().to_vec().into(),
        name_is_wtf8: false,
        size: 0,
        mtime: None,
        attrs: None,
        dup_of: None,
        changed_while_read: false,
    }];
    let mut extents = Vec::new();
    let mut stream = Vec::new();
    for (i, n) in names_in.iter().enumerate() {
        let body = format!("file {i}").into_bytes();
        entries.push(format::Entry {
            kind: EntryKind::File,
            parent: Some(0),
            name: n.as_bytes().to_vec().into(),
            name_is_wtf8: false,
            size: body.len() as u64,
            mtime: None,
            attrs: None,
            dup_of: None,
            changed_while_read: false,
        });
        extents.push(format::Extent {
            entry: i as u32 + 1,
            raw_off: 0,
            raw_len: body.len() as u64,
            transform: format::Transform::None,
            enc_len: body.len() as u64,
            mem_kib: 0,
            hash: format::hash128(&body),
        });
        stream.extend(body);
    }
    let mut index = format::Index {
        info: format::ArchiveInfo {
            writer: (0, 1, 0),
            profile: 1,
            max_unit_mem_kib: 0,
            max_open_mem_kib: 0,
        },
        entries,
        chunks: vec![format::Chunk {
            codec: format::Codec::Store,
            dec_len: stream.len() as u64,
            first_frame: 55,
            extents,
        }],
    };
    let mut w = format::Writer::new(Vec::new()).unwrap();
    w.data_frame(0, 0, true, &stream).unwrap();
    let (bytes, _) = w.finish(&mut index).unwrap();
    let archive = t.join("over.purr");
    write(&archive, &bytes);
    assert!(test(&archive, &o, &ctl).is_ok());
    let x = extract(&archive, &Dest::Auto, &o, &ctl).unwrap();
    assert_eq!(x.output, t.join(&top));
    assert_eq!(
        names(&x.output),
        [
            format!("{}_", "d".repeat(254)),
            format!("{} (2).txt", "x".repeat(247)),
            format!("{}.txt", "x".repeat(251)),
            "x".repeat(255),
        ]
    );
    for (i, n) in names(&x.output).iter().enumerate() {
        assert_eq!(len(&x.output.join(n)), 255);
        let body = std::fs::read(x.output.join(n)).unwrap();
        assert!(body.starts_with(b"file "), "{i}");
    }
    assert_eq!(x.warnings.iter().filter(|w| w.kind == WarningKind::NameSanitised).count(), 4);
    // The same 255-unit top-level folder again: numbered within 255 units.
    let x2 = extract(&archive, &Dest::Auto, &o, &ctl).unwrap();
    assert_eq!(x2.output, t.join(format!("{} (2)", "T".repeat(251))));
    assert_eq!(len(&x2.output), 255);
}

fn salvage_case(t: &Tmp) -> (PathBuf, PathBuf) {
    let src = t.join("src");
    write(&src.join("t.txt"), &text(400_000, 7));
    write(&src.join("r.bin"), &noise(300_000, 8));
    write(&src.join("m.dat"), &[noise(20_000, 9), vec![7; 200_000]].concat());
    let ctl = Control::new();
    let s =
        compress(std::slice::from_ref(&src), &Dest::Dir(t.join("out")), &Options::default(), &ctl)
            .unwrap();
    (src, s.output)
}

#[test]
fn salvage_saves_every_undamaged_file() {
    let t = Tmp::new("salvage");
    let (src, archive) = salvage_case(&t);
    let index = list(&archive).unwrap();
    assert!(
        index.chunks.len() >= 3,
        "{:?}",
        index.chunks.iter().map(|c| c.codec).collect::<Vec<_>>()
    );
    // Damage one payload byte of the chunk that holds r.bin.
    let r = index.entries.iter().position(|e| &*e.name == b"r.bin").unwrap() as u32;
    let chunk = index.chunks.iter().find(|c| c.extents.iter().any(|e| e.entry == r)).unwrap();
    let mut bytes = std::fs::read(&archive).unwrap();
    bytes[chunk.first_frame as usize + 24 + 100] ^= 0x40;
    std::fs::write(&archive, &bytes).unwrap();

    let ctl = Control::new();
    match test(&archive, &Options::default(), &ctl) {
        Err(Error::Corrupt { entries, cause, .. }) => {
            assert_eq!(entries, ["src/r.bin"]);
            assert!(matches!(cause, format::FormatError::BadTag { .. }), "{cause:?}");
        }
        other => panic!("{other:?}"),
    }
    // Extraction is all-or-nothing.
    let r = extract(&archive, &Dest::Dir(t.join("x")), &Options::default(), &ctl);
    assert!(matches!(r, Err(Error::Corrupt { .. })), "{r:?}");
    assert!(names(&t.join("x")).is_empty());
    // Salvage writes the rest into "<name> salvaged".
    let s = salvage(&archive, &Dest::Dir(t.join("x")), &Options::default(), &ctl).unwrap();
    assert_eq!(s.output, t.join("x/src salvaged"));
    assert_eq!(s.warnings.len(), 1);
    assert_eq!(s.warnings[0].kind, WarningKind::Damaged);
    assert_eq!(s.files, 2);
    let back = s.output.join("src");
    assert_eq!(names(&back), ["m.dat", "t.txt"]);
    for f in ["m.dat", "t.txt"] {
        assert_eq!(std::fs::read(back.join(f)).unwrap(), std::fs::read(src.join(f)).unwrap());
    }
}

#[test]
fn a_damaged_index_cannot_be_salvaged() {
    let t = Tmp::new("badindex");
    let (_, archive) = salvage_case(&t);
    let mut bytes = std::fs::read(&archive).unwrap();
    let n = bytes.len();
    bytes[n - 64 - 10] ^= 1; // inside the last INDEX frame
    std::fs::write(&archive, &bytes).unwrap();
    let r = salvage(&archive, &Dest::Dir(t.join("x")), &Options::default(), &Control::new());
    assert!(matches!(r, Err(Error::Corrupt { .. })), "{r:?}");
    assert!(!t.join("x").exists(), "nothing is created for an archive whose index is damaged");
}

/// An archive whose one-pass need is above the budget is decoded chunk by chunk, with the same result.
#[test]
fn per_chunk_decoding_matches_one_pass() {
    let t = Tmp::new("perchunk");
    let src = t.join("src");
    // Two PPMd chunks (64 MiB and 16 MiB) start together on two workers, so both are open at once
    // and a single pass needs more than 128 MiB.
    for i in 0..10 {
        write(&src.join(format!("part{i}.txt")), &text(8 << 20, 100 + i));
    }
    let ctl = Control::new();
    let two = Options { threads: 2, ..Options::default() };
    // The chunks overlap only when both workers run at once; a worker starved by a loaded machine
    // can finish its chunk before the other writes its first frame. Then compress again.
    let mut tries = 0;
    let s = loop {
        tries += 1;
        let out = t.join(format!("out{tries}"));
        let s = compress(std::slice::from_ref(&src), &Dest::Dir(out), &two, &ctl).unwrap();
        let index = list(&s.output).unwrap();
        let raw = index.encode().len() as u64;
        let one_pass = (32 << 20) + 4 * raw + u64::from(index.info.max_open_mem_kib) * 1024;
        if one_pass > 128 << 20 {
            break s;
        }
        assert!(
            tries < 5,
            "max_open {} KiB, codecs {:?}",
            index.info.max_open_mem_kib,
            index.chunks.iter().map(|c| c.codec).collect::<Vec<_>>()
        );
    };
    let small = Options { budget_mib: 128, ..Options::default() };
    let big = Options { budget_mib: 1024, ..Options::default() };
    let a = extract(&s.output, &Dest::Dir(t.join("small")), &small, &ctl).unwrap();
    let b = extract(&s.output, &Dest::Dir(t.join("big")), &big, &ctl).unwrap();
    assert_same_tree(&src, &a.output);
    assert_same_tree(&src, &b.output);
    // Salvage always goes chunk by chunk, whatever the budget.
    let c = salvage(&s.output, &Dest::Dir(t.join("salvaged")), &big, &ctl).unwrap();
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    assert_same_tree(&src, &c.output.join("src"));
}

/// An index whose `first_frame` names the second frame of its chunk: the one-pass decoder (test)
/// and the per-chunk decoder (salvage) both call that chunk damaged and keep the other one.
#[test]
fn a_first_frame_past_the_chunks_first_frame_is_damage() {
    use format::{
        ArchiveInfo, Chunk, Codec, Entry, Extent, FRAME_INDEX, INDEX_CHUNK, Index, Transform,
        Writer, hash128,
    };
    let t = Tmp::new("firstframe");
    let entry = |name: &str, size| Entry {
        kind: EntryKind::File,
        parent: None,
        name: name.as_bytes().into(),
        name_is_wtf8: false,
        size,
        mtime: None,
        attrs: None,
        dup_of: None,
        changed_while_read: false,
    };
    let chunk = |entry, first_frame, bytes: &[u8]| Chunk {
        codec: Codec::Store,
        dec_len: bytes.len() as u64,
        first_frame,
        extents: vec![Extent {
            entry,
            raw_off: 0,
            raw_len: bytes.len() as u64,
            transform: Transform::None,
            enc_len: bytes.len() as u64,
            mem_kib: 0,
            hash: hash128(bytes),
        }],
    };
    let mut w = Writer::new(Vec::new()).unwrap();
    let a0 = w.data_frame(0, 0, true, b"hello").unwrap();
    let b0 = w.data_frame(1, 0, false, b"wor").unwrap();
    let b1 = w.data_frame(1, 1, true, b"ld!").unwrap();
    let mut index = Index {
        info: ArchiveInfo {
            writer: (0, 1, 0),
            profile: 1,
            max_unit_mem_kib: 0,
            max_open_mem_kib: 0,
        },
        entries: vec![entry("a.txt", 5), entry("b.txt", 6)],
        chunks: vec![chunk(0, a0, b"hello"), chunk(1, b0, b"world!")],
    };
    let (mut bytes, _) = w.finish(&mut index).unwrap();
    // The same archive with chunk 1's first_frame moved to its second frame: a new STORE index
    // frame and trailer.
    let n = bytes.len();
    let index_offset = u64::from_le_bytes(bytes[n - 64..n - 56].try_into().unwrap());
    bytes.truncate(index_offset as usize);
    index.chunks[1].first_frame = b1;
    let raw = index.encode();
    let mut head = [0u8; 24];
    head[0] = FRAME_INDEX;
    head[1] = 1;
    head[4..8].copy_from_slice(&INDEX_CHUNK.to_le_bytes());
    head[12..16].copy_from_slice(&(raw.len() as u32).to_le_bytes());
    let tag = blake3::Hasher::new().update(&head[..16]).update(&raw).finalize();
    head[16..24].copy_from_slice(&tag.as_bytes()[..8]);
    bytes.extend_from_slice(&head);
    bytes.extend_from_slice(&raw);
    let mut tr = [0u8; 64];
    tr[0..8].copy_from_slice(&index_offset.to_le_bytes());
    tr[8..16].copy_from_slice(&(raw.len() as u64).to_le_bytes());
    tr[16..24].copy_from_slice(&(bytes.len() as u64 + 64).to_le_bytes());
    tr[24..40].copy_from_slice(&hash128(&raw));
    let tag = blake3::hash(&tr[..48]);
    tr[48..56].copy_from_slice(&tag.as_bytes()[..8]);
    tr[56..64].copy_from_slice(&format::END_MAGIC);
    bytes.extend_from_slice(&tr);
    let archive = t.join("moved.purr");
    std::fs::write(&archive, &bytes).unwrap();

    let ctl = Control::new();
    let o = Options::default();
    assert_eq!(list(&archive).unwrap().chunks[1].first_frame, b1);
    match test(&archive, &o, &ctl) {
        Err(Error::Corrupt { entries, .. }) => assert_eq!(entries, ["b.txt"]),
        r => panic!("{r:?}"),
    }
    let s = salvage(&archive, &Dest::Dir(t.join("x")), &o, &ctl).unwrap();
    assert_eq!(s.warnings.len(), 1, "{:?}", s.warnings);
    assert_eq!(names(&s.output), ["a.txt"]);
}

fn big_input(t: &Tmp) -> PathBuf {
    let src = t.join("big");
    for i in 0..6 {
        write(&src.join(format!("f{i}.txt")), &text(8 << 20, 200 + i));
    }
    src
}

fn part_files(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|l| {
            l.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.contains(".part-") || n.ends_with(".purr"))
                .collect()
        })
        .unwrap_or_default()
}

/// Cancel at four fixed points and four random ones (packed or verified share): the part file is
/// gone and nothing is left. A 60 s hang guard, because `cargo test` asserts on no timing (PLAN
/// 14); the 2 s gate is the ignored test below. The seed is printed for a rerun.
#[test]
fn cancel_removes_the_part_file() {
    cancel_case(Duration::from_secs(60));
}

/// The 2 s gate of CONTRACTS 7. Timing: run alone with `--ignored` on a quiet machine.
#[test]
#[ignore]
fn cancel_removes_the_part_file_within_two_seconds() {
    cancel_case(Duration::from_secs(2));
}

fn cancel_case(limit: Duration) {
    let t = Tmp::new("cancel");
    let src = big_input(&t);
    type Point = Box<dyn Fn(&Control) -> bool>;
    let mut points: Vec<(String, Point, bool)> = vec![
        ("part file exists".into(), Box::new(|_| true), true),
        ("packing started".into(), Box::new(|c| c.packed.load(Ordering::Relaxed) > 0), true),
        (
            "packing half done".into(),
            Box::new(|c| {
                c.packed.load(Ordering::Relaxed) * 2 > c.total.load(Ordering::Relaxed).max(1)
            }),
            true,
        ),
        (
            "verifying".into(),
            Box::new(|c| c.phase.load(Ordering::Relaxed) == PHASE_VERIFYING),
            true,
        ),
    ];
    let seed = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos() as u64;
    eprintln!("cancel seed {seed}");
    for (k, r) in noise(4, seed).into_iter().enumerate() {
        // Per mille of the packed or the verified bytes, below 950.
        let share = u64::from(r) * 950 / 256;
        let verify = k % 2 == 1;
        let what = format!("{share} per mille {}", if verify { "verified" } else { "packed" });
        let point: Point = Box::new(move |c| {
            let done = if verify {
                if c.phase.load(Ordering::Relaxed) != PHASE_VERIFYING {
                    return false;
                }
                c.verified.load(Ordering::Relaxed)
            } else {
                c.packed.load(Ordering::Relaxed)
            };
            done * 1000 >= share * c.total.load(Ordering::Relaxed).max(1)
        });
        points.push((what, point, false));
    }
    for (k, (what, point, fixed)) in points.iter().enumerate() {
        let out = t.join(format!("out{k}"));
        std::fs::create_dir_all(&out).unwrap();
        let ctl = Control::new();
        std::thread::scope(|s| {
            let job = s.spawn(|| {
                compress(
                    std::slice::from_ref(&src),
                    &Dest::Dir(out.clone()),
                    &Options::default(),
                    &ctl,
                )
            });
            // Wait for the point (or the end of the job).
            loop {
                let part = !part_files(&out).is_empty();
                if job.is_finished() || (part && point(&ctl)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if job.is_finished() {
                // Only a random point may come after the end.
                assert!(!fixed, "the job ended before the cancel point {what}");
                job.join().unwrap().unwrap();
                return;
            }
            ctl.cancel.store(true, Ordering::Relaxed);
            let at = Instant::now();
            while !part_files(&out).is_empty() {
                assert!(at.elapsed() < limit, "part file still there at {what}");
                std::thread::sleep(Duration::from_millis(5));
            }
            let r = job.join().unwrap();
            assert!(matches!(r, Err(Error::Cancelled)), "{what}: {r:?}");
            assert!(part_files(&out).is_empty(), "{what}");
        });
    }
}

/// A part file that cannot be removed (another handle without delete sharing) keeps its journal,
/// so the next start's clean-up still finds it.
#[test]
fn a_part_that_cannot_be_removed_keeps_its_journal() {
    use std::os::windows::fs::OpenOptionsExt;
    let t = Tmp::new("keepjournal");
    let src = big_input(&t);
    let out = t.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let ctl = Control::new();
    let part = std::thread::scope(|s| {
        let job = s.spawn(|| {
            compress(std::slice::from_ref(&src), &Dest::Dir(out.clone()), &Options::default(), &ctl)
        });
        let part = loop {
            if let Some(name) = part_files(&out).first() {
                break out.join(name);
            }
            assert!(!job.is_finished());
            std::thread::sleep(Duration::from_millis(5));
        };
        // Read and write sharing only: every delete of the part fails while this is open.
        let hold = std::fs::OpenOptions::new().read(true).share_mode(3).open(&part).unwrap();
        ctl.cancel.store(true, Ordering::Relaxed);
        let r = job.join().unwrap();
        assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
        assert!(part.exists());
        drop(hold);
        part
    });
    let pending = data_dir().join("pending");
    // The journal holds the extended-length form; the part's name is unique.
    let part_name = part.file_name().unwrap().to_string_lossy().into_owned();
    let names_part = |j: &Path| {
        std::fs::read_to_string(j).is_ok_and(|text| text.trim_end().ends_with(&part_name))
    };
    let journal = std::fs::read_dir(&pending)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|j| names_part(j))
        .expect("the journal of the part that stayed");
    clean_stale_parts();
    assert!(!part.exists() && !journal.exists());
}

#[test]
fn pause_holds_progress_and_resume_finishes() {
    let t = Tmp::new("pause");
    let src = big_input(&t);
    let ctl = Control::new();
    std::thread::scope(|s| {
        let job = s.spawn(|| {
            compress(
                std::slice::from_ref(&src),
                &Dest::Dir(t.join("out")),
                &Options::default(),
                &ctl,
            )
        });
        while ctl.packed.load(Ordering::Relaxed) == 0 {
            assert!(!job.is_finished());
            std::thread::sleep(Duration::from_millis(5));
        }
        ctl.paused.store(true, Ordering::Relaxed);
        let at_pause = ctl.packed.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(800));
        let held = ctl.packed.load(Ordering::Relaxed);
        let finished = job.is_finished();
        // Resume before asserting: a failed assert would otherwise leave the job asleep in its
        // pause and the scope waiting for it forever.
        ctl.paused.store(false, Ordering::Relaxed);
        let s = job.join().unwrap().unwrap();
        // A worker (at most 8) may finish the one 64 KiB read it began before the pause, however
        // late it gets the CPU; nothing more. No bound on time.
        assert!(
            held - at_pause <= 8 * (64 << 10),
            "progress moved while paused: {at_pause} -> {held}"
        );
        assert!(!finished);
        assert_eq!(s.files, 6);
    });
}

/// CONTRACTS 7, "Chunk sizes": an LZMA2 chunk of the generic lane holds at most 16 MiB, PPMd7 and
/// zstd chunks up to 64 MiB, and the cut reads sizes and the codec only, never the worker count.
#[test]
fn lzma2_chunks_are_cut_at_16_mib_and_others_are_not() {
    use format::Codec;
    const CUT: u64 = 16 << 20;
    const EXE_LEN: usize = (17 << 20) + 12_345;
    const TXT_LEN: usize = 17 << 20;
    let t = Tmp::new("cut");
    let src = t.join("src");
    // A PE head makes the file an executable: LZMA2 behind the x86 filter, with no trial.
    let mut exe = vec![0u8; 256];
    exe[..2].copy_from_slice(b"MZ");
    exe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    exe[0x80..0x84].copy_from_slice(b"PE\0\0");
    exe[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
    let block = noise(4096, 9);
    while exe.len() < EXE_LEN {
        exe.extend_from_slice(&((exe.len() / 4096) as u32).to_le_bytes());
        exe.extend_from_slice(&block[4..]);
    }
    exe.truncate(EXE_LEN);
    write(&src.join("big.exe"), &exe);
    write(&src.join("big.txt"), &text(TXT_LEN, 5));
    // A duplicate of the cut file: dedup's range hashes must match the cut pieces, or the
    // canonical file would be reported as changed while it was read.
    write(&src.join("copy.exe"), &exe);

    let ctl = Control::new();
    let pack = |profile, threads: u32| {
        let o = Options { profile, threads, ..Options::default() };
        let out = t.join(format!("{profile:?}{threads}"));
        let s = compress(std::slice::from_ref(&src), &Dest::Dir(out), &o, &ctl).unwrap();
        assert_eq!(s.warning_count, 0, "{:?}", s.warnings);
        assert!(s.routes.iter().any(|r| r.route == Route::Dup && r.files == 1));
        (list(&s.output).unwrap(), s.output)
    };
    // Entry index by name, and the (chunk, extent) places of an entry's extents in file order.
    let places = |index: &format::Index, name: &str| {
        let entry = index.entries.iter().position(|e| &*e.name == name.as_bytes()).unwrap() as u32;
        let mut out = Vec::new();
        for (c, chunk) in index.chunks.iter().enumerate() {
            for x in chunk.extents.iter().filter(|x| x.entry == entry) {
                out.push((x.raw_off, x.raw_len, c));
            }
        }
        out.sort_unstable();
        out
    };

    let (one, _) = pack(Profile::Balanced, 1);
    for c in &one.chunks {
        if matches!(c.codec, Codec::Lzma2 { .. }) {
            assert!(c.dec_len <= CUT, "an LZMA2 chunk of {} bytes", c.dec_len);
        }
    }
    // The executable: 16 MiB in one LZMA2 chunk, the rest in the next.
    let exe_at = places(&one, "big.exe");
    assert_eq!(
        exe_at.iter().map(|p| (p.0, p.1)).collect::<Vec<_>>(),
        [(0, CUT), (CUT, EXE_LEN as u64 - CUT)]
    );
    assert_ne!(exe_at[0].2, exe_at[1].2, "one chunk per piece");
    for p in &exe_at {
        assert!(matches!(one.chunks[p.2].codec, Codec::Lzma2 { .. }));
    }
    // The text: one extent in one PPMd7 chunk, above the LZMA2 cut.
    let txt_at = places(&one, "big.txt");
    assert_eq!(txt_at.len(), 1, "{txt_at:?}");
    let txt_chunk = &one.chunks[txt_at[0].2];
    assert!(matches!(txt_chunk.codec, Codec::Ppmd7 { .. }));
    assert_eq!(txt_chunk.dec_len, TXT_LEN as u64);

    // More workers change the frame order only: the same chunks, codecs and extents.
    let (four, archive) = pack(Profile::Balanced, 4);
    let table = |index: &format::Index| -> Vec<_> {
        index.chunks.iter().map(|c| (c.codec, c.dec_len, c.extents.clone())).collect()
    };
    assert_eq!(table(&one), table(&four));
    let x = extract(&archive, &Dest::Dir(t.join("x")), &Options::default(), &ctl).unwrap();
    assert_same_tree(&src, &x.output);

    // Light: both files share one zstd chunk of more than 16 MiB.
    let (light, archive) = pack(Profile::Light, 1);
    assert_eq!(light.chunks.len(), 1);
    assert!(matches!(light.chunks[0].codec, Codec::Zstd { .. }));
    assert_eq!(light.chunks[0].dec_len, (EXE_LEN + TXT_LEN) as u64);
    let x = extract(&archive, &Dest::Dir(t.join("xl")), &Options::default(), &ctl).unwrap();
    assert_same_tree(&src, &x.output);
}
