//! Path helpers shared with the worker protocol and the journal: the path field encoding, and
//! where Compurr keeps its own files (docs/plan/CONTRACTS.md 7, 11.3, 11.4).

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

const HEX_PREFIX: &str = "hex:";

/// Path field encoding of the worker protocol and the journal: the path as UTF-8 when it is valid
/// Unicode and does not start with "hex:", otherwise "hex:" followed by the lowercase hex of its
/// UTF-16LE code units.
pub fn encode_path(path: &Path) -> String {
    match path.to_str() {
        Some(s) if !s.starts_with(HEX_PREFIX) => s.to_owned(),
        _ => {
            let mut out = String::from(HEX_PREFIX);
            for unit in path.as_os_str().encode_wide() {
                let [lo, hi] = unit.to_le_bytes();
                out.push_str(&format!("{lo:02x}{hi:02x}"));
            }
            out
        }
    }
}

/// Inverse of `encode_path`. A field that starts with "hex:" but does not hold whole UTF-16 units
/// in hex is taken as it stands.
pub fn decode_path(field: &str) -> PathBuf {
    field
        .strip_prefix(HEX_PREFIX)
        .and_then(hex_units)
        .map(|units| PathBuf::from(OsString::from_wide(&units)))
        .unwrap_or_else(|| PathBuf::from(field))
}

fn hex_units(hex: &str) -> Option<Vec<u16>> {
    let (units, rest) = hex.as_bytes().as_chunks::<4>();
    if !rest.is_empty() {
        return None;
    }
    let digit = |b: u8| char::from(b).to_digit(16).map(|d| d as u16);
    units
        .iter()
        .map(|c| {
            let lo = (digit(c[0])? << 4) | digit(c[1])?;
            let hi = (digit(c[2])? << 4) | digit(c[3])?;
            Some((hi << 8) | lo)
        })
        .collect()
}

/// The absolute extended-length form of a path (`\\?\C:\…`, `\\?\UNC\…`), made once at the edge
/// and kept through every Win32 call (section 12, "Paths").
pub(crate) fn extended(path: &Path) -> std::io::Result<PathBuf> {
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    if units.starts_with(&wide_str(r"\\?\")) {
        return Ok(path.to_owned());
    }
    let abs = std::path::absolute(path)?;
    let abs: Vec<u16> = abs.as_os_str().encode_wide().collect();
    let mut out = wide_str(r"\\?\");
    if abs.starts_with(&wide_str(r"\\.\")) {
        return Ok(PathBuf::from(OsString::from_wide(&abs)));
    } else if let Some(rest) = abs.strip_prefix(&wide_str(r"\\")[..]) {
        out.extend(wide_str(r"UNC\"));
        out.extend_from_slice(rest);
    } else {
        out.extend_from_slice(&abs);
    }
    Ok(PathBuf::from(OsString::from_wide(&out)))
}

/// A path as the user sees it: the extended-length prefix removed.
pub fn display(path: &Path) -> PathBuf {
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    let out = if let Some(rest) = units.strip_prefix(&wide_str(r"\\?\UNC\")[..]) {
        [wide_str(r"\\"), rest.to_vec()].concat()
    } else if let Some(rest) = units.strip_prefix(&wide_str(r"\\?\")[..]) {
        rest.to_vec()
    } else {
        units
    };
    PathBuf::from(OsString::from_wide(&out))
}

fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// The most UTF-16 units one name (one path component) can have on NTFS.
pub(crate) const NAME_UNITS_MAX: usize = 255;

/// The units `.part-<8 hex>` adds to a name.
pub(crate) const PART_SUFFIX_UNITS: usize = 14;

/// `units` cut to at most `max` units (`max` above 32). A file keeps an extension of up to 32
/// units (the last dot and what follows); the rest loses its end, never half a surrogate pair.
pub(crate) fn fit(units: &[u16], max: usize, is_file: bool) -> Vec<u16> {
    if units.len() <= max {
        return units.to_vec();
    }
    let ext_at = units
        .iter()
        .rposition(|&u| u == u16::from(b'.'))
        .filter(|&i| is_file && i > 0 && units.len() - i <= 32);
    let (stem, ext) = units.split_at(ext_at.unwrap_or(units.len()));
    let mut end = max - ext.len();
    if (0xD800..0xDC00).contains(&stem[end - 1]) {
        end -= 1;
    }
    [&stem[..end], ext].concat()
}

/// `name` cut so that `room` more units still fit in one NTFS name.
pub(crate) fn fit_name(name: &OsStr, room: usize, is_file: bool) -> OsString {
    let units: Vec<u16> = name.encode_wide().collect();
    OsString::from_wide(&fit(&units, NAME_UNITS_MAX - room, is_file))
}

/// `name` with ` (n)` added: before the last extension of a file (`report.docx (2).purr`), at the
/// end of a folder name. The name is cut first when the result would not fit in one NTFS name.
pub(crate) fn numbered(name: &OsStr, n: u32, is_file: bool) -> OsString {
    let tag = wide_str(&format!(" ({n})"));
    let all: Vec<u16> = name.encode_wide().collect();
    let units = fit(&all, NAME_UNITS_MAX - tag.len(), is_file);
    let dot = if is_file {
        units.iter().rposition(|&u| u == u16::from(b'.')).filter(|&i| i > 0)
    } else {
        None
    };
    let out = match dot {
        Some(i) => [&units[..i], &tag, &units[i..]].concat(),
        None => [&units[..], &tag].concat(),
    };
    OsString::from_wide(&out)
}

/// The name an input gets in the archive and in output names: its last component, `Drive D` for
/// a drive root, the share name for a share root.
pub(crate) fn input_name(path: &Path) -> OsString {
    if let Some(name) = path.file_name() {
        return name.to_owned();
    }
    use std::path::{Component, Prefix};
    match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                OsString::from(format!("Drive {}", char::from(d).to_ascii_uppercase()))
            }
            Prefix::UNC(_, share) | Prefix::VerbatimUNC(_, share) => share.to_owned(),
            _ => OsString::from("Drive"),
        },
        _ => OsString::from("Drive"),
    }
}

/// True for `C:\`, `\\?\C:\` and share roots: paths without a last component.
pub(crate) fn is_root(path: &Path) -> bool {
    path.file_name().is_none()
}

/// The file name `Dest::Auto` would pick before collision numbering (section 12). No I/O.
pub fn default_output_name(inputs: &[PathBuf]) -> Option<OsString> {
    let first = inputs.first()?;
    let mut name = input_name(first);
    if inputs.len() > 1 {
        name.push(format!(" and {} more", inputs.len() - 1));
    }
    name.push(".");
    name.push(crate::EXTENSION);
    Some(fit_name(&name, 0, true))
}

/// `%LOCALAPPDATA%\Compurr`, or `%LOCALAPPDATA%\Compurr-Test\<name>` when COMPURR_TEST is set (11.4).
/// Not created by this call.
pub fn data_dir() -> PathBuf {
    // Skeleton: the environment variable stands in for FOLDERID_LocalAppData.
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let test = std::env::var_os("COMPURR_TEST");
    data_dir_in(&base, test.as_deref().and_then(test_name).as_deref())
}

fn data_dir_in(base: &Path, test: Option<&str>) -> PathBuf {
    match test {
        Some(name) => base.join(format!("{}-Test", crate::PRODUCT)).join(name),
        None => base.join(crate::PRODUCT),
    }
}

/// The test namespace of 11.4 from the raw value of COMPURR_TEST: at most 32 characters of
/// `A-Z a-z 0-9 _ -`, every other character read as `_`. None when the value is empty.
fn test_name(raw: &OsStr) -> Option<String> {
    let name: String = raw
        .to_string_lossy()
        .chars()
        .take(32)
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn wide(units: &[u16]) -> PathBuf {
        PathBuf::from(OsString::from_wide(units))
    }

    #[test]
    fn unicode_paths_are_written_as_they_are() {
        for text in [r"C:\Users\someone\report.docx", r"\\server\share\Übung 猫 🐈.txt", "relative"]
        {
            assert_eq!(encode_path(Path::new(text)), text);
            assert_eq!(decode_path(text), Path::new(text));
        }
    }

    #[test]
    fn a_non_unicode_path_round_trips_as_hex() {
        // "C:\a" + an unpaired high surrogate + "b"
        let path = wide(&[0x43, 0x3A, 0x5C, 0x61, 0xD800, 0x62]);
        assert!(path.to_str().is_none());
        let field = encode_path(&path);
        assert_eq!(field, "hex:43003a005c00610000d86200");
        assert_eq!(decode_path(&field), path);
    }

    #[test]
    fn a_path_that_starts_with_hex_round_trips() {
        for text in ["hex:", "hex:6100", "hex:notes.txt", r"hex:\folder\file"] {
            let path = Path::new(text);
            let field = encode_path(path);
            assert!(field.starts_with("hex:"));
            assert_ne!(field, text);
            assert_eq!(decode_path(&field), path);
        }
        assert_eq!(encode_path(Path::new("hex:")), "hex:6800650078003a00");
    }

    #[test]
    fn bad_hex_is_taken_literally() {
        for field in ["hex:zz00", "hex:610", "hex:61 0"] {
            assert_eq!(decode_path(field), Path::new(field));
        }
        // Upper-case digits are accepted on the way in.
        assert_eq!(decode_path("hex:4A00"), Path::new("J"));
    }

    #[test]
    fn test_names_are_sanitised() {
        let name = |raw: &str| test_name(OsStr::new(raw));
        assert_eq!(name(""), None);
        assert_eq!(name("cargo").as_deref(), Some("cargo"));
        assert_eq!(name("app-7f3a_X").as_deref(), Some("app-7f3a_X"));
        assert_eq!(name(r"..\..\evil name").as_deref(), Some("______evil_name"));
        assert_eq!(name("é").as_deref(), Some("_"));
        assert_eq!(name(&"a".repeat(40)).as_deref(), Some("a".repeat(32).as_str()));
    }

    #[test]
    fn data_dir_follows_the_namespace() {
        let base = Path::new(r"C:\Local");
        assert_eq!(data_dir_in(base, None), Path::new(r"C:\Local\Compurr"));
        assert_eq!(data_dir_in(base, Some("cargo")), Path::new(r"C:\Local\Compurr-Test\cargo"));
        // The real call agrees with whatever this process was started with.
        let test = std::env::var_os("COMPURR_TEST");
        let expected_tail = match test.as_deref().and_then(test_name) {
            Some(name) => Path::new("Compurr-Test").join(name),
            None => PathBuf::from("Compurr"),
        };
        assert!(data_dir().ends_with(expected_tail));
    }

    /// `.cargo/config.toml` sets COMPURR_TEST for everything cargo starts, so no cargo-run binary
    /// or test can reach the real data folder.
    #[test]
    fn cargo_runs_land_in_a_test_namespace() {
        if std::env::var_os("CARGO").is_none() {
            return; // started by hand, outside cargo
        }
        let dir = data_dir();
        let parent = dir.parent().and_then(Path::file_name);
        assert_eq!(parent, Some(OsStr::new("Compurr-Test")), "{}", dir.display());
    }

    fn units(s: &OsStr) -> Vec<u16> {
        s.encode_wide().collect()
    }

    #[test]
    fn fit_keeps_short_names_and_a_file_extension() {
        let short: Vec<u16> = wide_str("report.docx");
        assert_eq!(fit(&short, 255, true), short);
        let long: Vec<u16> = wide_str(&format!("{}.txt", "x".repeat(300)));
        let file = fit(&long, 255, true);
        assert_eq!(file.len(), 255);
        assert_eq!(String::from_utf16_lossy(&file[251..]), ".txt");
        let folder = fit(&long, 255, false);
        assert_eq!(folder, long[..255]);
        // An extension longer than 32 units is not kept.
        let long_ext: Vec<u16> = wide_str(&format!("a.{}", "e".repeat(300)));
        assert_eq!(fit(&long_ext, 255, true), long_ext[..255]);
    }

    #[test]
    fn fit_never_splits_a_surrogate_pair() {
        let cat: Vec<u16> = "\u{1F408}".repeat(200).encode_utf16().collect();
        let cut = fit(&cat, 255, false);
        assert_eq!(cut.len(), 254);
        assert!(String::from_utf16(&cut).is_ok());
    }

    #[test]
    fn numbered_and_default_names_stay_within_one_ntfs_name() {
        let name = OsString::from(format!("{}.txt", "x".repeat(251)));
        let two = units(&numbered(&name, 2, true));
        assert_eq!(two.len(), 255);
        assert!(String::from_utf16_lossy(&two).ends_with("x (2).txt"));
        let folder = OsString::from("d".repeat(255));
        let two = units(&numbered(&folder, 10_000, false));
        assert_eq!(two.len(), 255);
        assert!(String::from_utf16_lossy(&two).ends_with("d (10000)"));
        assert_eq!(numbered(OsStr::new("a.txt"), 2, true), "a (2).txt");

        let out = default_output_name(&[PathBuf::from(format!(r"C:\in\{}", "y".repeat(255)))]);
        let out = units(&out.unwrap());
        assert_eq!(out.len(), 255);
        assert!(String::from_utf16_lossy(&out).ends_with("y.purr"));
        let part = units(&fit_name(&name, PART_SUFFIX_UNITS, true));
        assert_eq!(part.len() + PART_SUFFIX_UNITS, 255);
    }

    proptest! {
        #[test]
        fn any_path_round_trips(units in proptest::collection::vec(any::<u16>(), 0..40)) {
            let path = wide(&units);
            prop_assert_eq!(decode_path(&encode_path(&path)), path);
        }

        #[test]
        fn any_text_path_round_trips(text in ".{0,40}") {
            let path = PathBuf::from(&text);
            prop_assert_eq!(decode_path(&encode_path(&path)), path);
        }
    }
}
