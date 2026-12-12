//! Every text the app shows: CONTRACTS.md section 15 and the menu of PLAN.md 10.2. No other module
//! builds a sentence. Loaf itself shows only numbers and glyphs (drawn by `compurr-mascot`).

use std::borrow::Cow;
use std::path::{Component, Path};

pub const PRODUCT: &str = compurr_core::PRODUCT;
pub const MASCOT: &str = "Loaf";

/// Tooltips and menu lines are cut to this many UTF-16 units (the `szTip` buffer holds 128).
pub const TIP_UNITS: usize = 127;

// The menu of PLAN.md 10.2.
pub const MENU_COMPRESS_FILES: &str = "Compress files…";
pub const MENU_COMPRESS_FOLDER: &str = "Compress a folder…";
pub const MENU_EXTRACT: &str = "Extract an archive…";
pub const MENU_PAUSE: &str = "Pause";
pub const MENU_RESUME: &str = "Resume";
pub const MENU_CANCEL: &str = "Cancel";
pub const MENU_PINNED: &str = "Pin Loaf on desktop";
pub const MENU_TOPMOST: &str = "Always on top";
pub const MENU_MODE: &str = "Mode";
pub const MENU_BALANCED: &str = "Balanced, smallest";
pub const MENU_LIGHT: &str = "Light, fastest";
pub const MENU_MEMORY: &str = "Memory budget";
pub const MENU_MEMORY_CHOICES: [&str; 4] = ["128 MiB", "256 MiB", "512 MiB", "1 GiB"];
pub const MENU_SETTINGS: &str = "Settings";
pub const MENU_SIZE: &str = "Loaf size";
pub const MENU_QUIET: &str = "Quiet mode";
pub const MENU_ANIMATIONS: &str = "Animations";
pub const MENU_AUTOSTART: &str = "Start with Windows";
pub const MENU_SENDTO: &str = "Add to \"Send to\"";
pub const MENU_VERB: &str = "Add to right-click menu";
pub const MENU_ASSOC: &str = "Open .purr files with Compurr";
pub const MENU_REMOVE: &str = "Remove Compurr's settings and shortcuts…";
pub const MENU_ABOUT: &str = "About";
pub const MENU_EXIT: &str = "Exit";
// The choices inside three submenus that PLAN.md 10.2 names without listing them; taken from
// proposals/experience.md (sizes, quiet mode) and PLAN.md 10.4 rule 17 (animations).
pub const MENU_SIZE_CHOICES: [&str; 3] = ["Small", "Medium", "Large"];
pub const MENU_QUIET_CHOICES: [&str; 3] = ["On battery", "Always", "Never"];
pub const MENU_MOTION_CHOICES: [&str; 3] = ["Follow Windows", "Always full", "Minimal"];

/// The right-click verb of CONTRACTS.md 11.2.
pub const VERB: &str = "Compress with Compurr";

/// The safe-mode note of section 15.
pub const SAFE_NOTE: &str =
    "Compurr had to start over in safe mode. The archive is complete and was checked.";

/// A sentence that may contain one file name, which is the part shortened when space runs out.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Text {
    pub before: Cow<'static, str>,
    pub name: String,
    pub after: Cow<'static, str>,
}

impl Text {
    fn plain(s: impl Into<Cow<'static, str>>) -> Text {
        Text { before: s.into(), ..Text::default() }
    }

    fn named(
        before: impl Into<Cow<'static, str>>,
        name: String,
        after: impl Into<Cow<'static, str>>,
    ) -> Text {
        Text { before: before.into(), name, after: after.into() }
    }

    pub fn full(&self) -> String {
        concat_parts(&[&self.before, &self.name, &self.after])
    }

    /// The same text with `prefix` in front, fitted to `max` UTF-16 units: the file name is
    /// shortened in the middle with `…`; if that is not enough, the end is cut.
    pub fn fit(&self, prefix: &str, max: usize) -> String {
        let fixed = units(prefix) + units(&self.before) + units(&self.after);
        let parts = [prefix, &self.before, &self.name, &self.after];
        if fixed + units(&self.name) <= max {
            return concat_parts(&parts);
        }
        if max >= fixed + 3 && !self.name.is_empty() {
            let room = max - fixed - 1;
            let head = cut_prefix(&self.name, room.div_ceil(2));
            let tail = cut_suffix(&self.name, room - units(head));
            return concat_parts(&[prefix, &self.before, head, "…", tail, &self.after]);
        }
        let mut out = String::new();
        let mut used = 0;
        for p in parts {
            for c in p.chars() {
                used += c.len_utf16();
                if used > max {
                    return out;
                }
                out.push(c);
            }
        }
        out
    }
}

fn concat_parts(parts: &[&str]) -> String {
    let mut out = String::with_capacity(parts.iter().map(|s| s.len()).sum());
    for p in parts {
        out.push_str(p);
    }
    out
}

fn units(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Longest prefix of `s` that fits in `max` UTF-16 units (never half a surrogate pair).
fn cut_prefix(s: &str, max: usize) -> &str {
    let mut used = 0;
    for (i, c) in s.char_indices() {
        used += c.len_utf16();
        if used > max {
            return &s[..i];
        }
    }
    s
}

/// Longest suffix of `s` that fits in `max` UTF-16 units (never half a surrogate pair).
fn cut_suffix(s: &str, max: usize) -> &str {
    let mut used = 0;
    let mut start = s.len();
    for (i, c) in s.char_indices().rev() {
        used += c.len_utf16();
        if used > max {
            break;
        }
        start = i;
    }
    &s[start..]
}

/// The last component of a path, without the `\\?\` prefix rules mattering.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// `D:` for `D:\x\y`, `\\server\share` for a UNC path.
fn drive(path: &Path) -> String {
    match path.components().next() {
        Some(Component::Prefix(p)) => {
            let s = p.as_os_str().to_string_lossy();
            s.strip_prefix(r"\\?\UNC\")
                .map(|rest| format!(r"\\{rest}"))
                .or_else(|| s.strip_prefix(r"\\?\").map(str::to_owned))
                .unwrap_or_else(|| s.into_owned())
        }
        _ => file_name(path),
    }
}

pub fn tip_idle() -> String {
    PRODUCT.to_owned()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Work {
    Compressing,
    Checking,
    Extracting,
}

pub fn tip_working(work: Work, percent: u32) -> String {
    let what = match work {
        Work::Compressing => "compressing",
        Work::Checking => "checking",
        Work::Extracting => "extracting",
    };
    format!("{PRODUCT}: {what}, {percent}%")
}

/// "Holiday.purr is 57% smaller".
pub fn compressed(archive: &Path, saved_percent: u8) -> Text {
    Text::named("", file_name(archive), format!(" is {saved_percent}% smaller"))
}

/// "Holiday extracted".
pub fn extracted(result: &Path) -> Text {
    Text::named("", file_name(result), " extracted")
}

/// "3 files were skipped".
pub fn skipped(count: u64) -> Text {
    if count == 1 {
        Text::plain("1 file was skipped")
    } else {
        Text::plain(format!("{count} files were skipped"))
    }
}

pub fn virtual_drop() -> Text {
    Text::plain("Save those files to a folder first, then drop them.")
}

pub fn died_compressing() -> Text {
    Text::plain(
        "Something went wrong while compressing. Nothing was created and your files are untouched.",
    )
}

pub fn died_extracting(archive: &Path) -> Text {
    Text::named(
        "Something went wrong while extracting \"",
        file_name(archive),
        "\". Nothing was extracted.",
    )
}

/// The text for an `E` line (section 15). `inputs` are the paths of the job, used to tell a
/// source from a destination for code 3; `extracting` picks the fallback for codes with no text.
pub fn failure(
    code: u8,
    path: &Path,
    message: &str,
    inputs: &[std::path::PathBuf],
    extracting: bool,
) -> Text {
    let name = file_name(path);
    match code {
        4 => Text::plain(format!("Not enough space on {}. Your files are untouched.", drive(path))),
        3 if inputs.iter().any(|i| path.starts_with(i)) => {
            Text::named("Compurr could not read \"", name, "\". Nothing was created.")
        }
        3 => {
            let is_dir = path.is_dir();
            let folder = match path.parent() {
                Some(parent) if !is_dir && parent.file_name().is_some() => file_name(parent),
                _ => name,
            };
            Text::named("Compurr could not write to \"", folder, "\". Your files are untouched.")
        }
        10 => Text::plain("None of those files could be read. Nothing was created."),
        5 if message.starts_with("not an archive") => {
            Text::named("\"", name, "\" is not a Compurr archive.")
        }
        5 => Text::named("\"", name, "\" is damaged. Nothing was extracted."),
        8 => Text::named("\"", name, "\" needs a newer Compurr. Update Compurr to open it."),
        6 => Text::plain(
            "The new archive did not pass its check, so Compurr deleted it. Your files are untouched.",
        ),
        11 => Text::plain(
            "That is more files than the current memory budget can index. Raise \"Memory budget\" in the menu and drop them again.",
        ),
        _ if extracting => died_extracting(path),
        _ => died_compressing(),
    }
}

/// Tooltip form of a result or failure: "Compurr: …", at most 127 units.
pub fn tip(text: &Text) -> String {
    text.fit(&format!("{PRODUCT}: "), TIP_UNITS)
}

/// Menu-line form of a result or failure.
pub fn line(text: &Text) -> String {
    text.fit("", TIP_UNITS)
}

pub fn about() -> String {
    format!("{PRODUCT} {}", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn section_15_texts_are_built_from_code_and_path() {
        let inputs = vec![PathBuf::from(r"C:\Work\report.docx")];
        let t = |code, path: &str, msg: &str| failure(code, Path::new(path), msg, &inputs, false);
        assert_eq!(
            t(4, r"D:\out\x.purr", "").full(),
            "Not enough space on D:. Your files are untouched."
        );
        assert_eq!(
            t(3, r"C:\Work\report.docx", "").full(),
            "Compurr could not read \"report.docx\". Nothing was created."
        );
        assert_eq!(
            t(3, r"C:\Reports\report.docx.purr.part-0a1b2c3d", "").full(),
            "Compurr could not write to \"Reports\". Your files are untouched."
        );
        assert_eq!(
            t(10, r"C:\Work\report.docx", "").full(),
            "None of those files could be read. Nothing was created."
        );
        assert_eq!(
            t(5, r"C:\p\photos.purr", "not an archive: x").full(),
            "\"photos.purr\" is not a Compurr archive."
        );
        assert_eq!(
            t(5, r"C:\p\photos.purr", "damaged").full(),
            "\"photos.purr\" is damaged. Nothing was extracted."
        );
        assert_eq!(
            t(8, r"C:\p\photos.purr", "").full(),
            "\"photos.purr\" needs a newer Compurr. Update Compurr to open it."
        );
        assert!(t(6, r"C:\x", "").full().starts_with("The new archive did not pass"));
        assert!(t(11, r"C:\x", "").full().starts_with("That is more files"));
        assert_eq!(t(9, r"C:\x", "").full(), died_compressing().full());
        assert_eq!(
            failure(9, Path::new(r"C:\p\photos.purr"), "", &inputs, true).full(),
            "Something went wrong while extracting \"photos.purr\". Nothing was extracted."
        );
        assert_eq!(
            t(4, r"\\?\E:\a\b", "").full(),
            "Not enough space on E:. Your files are untouched."
        );
    }

    #[test]
    fn tooltips_follow_section_15() {
        assert_eq!(tip_idle(), "Compurr");
        assert_eq!(tip_working(Work::Compressing, 42), "Compurr: compressing, 42%");
        assert_eq!(tip_working(Work::Checking, 81), "Compurr: checking, 81%");
        assert_eq!(tip_working(Work::Extracting, 42), "Compurr: extracting, 42%");
        assert_eq!(
            tip(&compressed(Path::new(r"C:\x\Holiday.purr"), 57)),
            "Compurr: Holiday.purr is 57% smaller"
        );
        assert_eq!(tip(&extracted(Path::new(r"C:\x\Holiday"))), "Compurr: Holiday extracted");
        assert_eq!(tip(&skipped(3)), "Compurr: 3 files were skipped");
        assert_eq!(line(&skipped(3)), "3 files were skipped");
    }

    #[test]
    fn long_names_are_shortened_in_the_middle_to_127_units() {
        let name = format!("{}.purr", "a".repeat(200));
        let tipped = tip(&compressed(&PathBuf::from(r"C:\x").join(&name), 57));
        assert_eq!(tipped.encode_utf16().count(), 127);
        assert!(tipped.starts_with("Compurr: aaa"));
        assert!(tipped.ends_with("a.purr is 57% smaller"));
        assert_eq!(tipped.matches('…').count(), 1);

        // Characters outside the BMP are never split.
        let cats = "🐈".repeat(100);
        let tipped = tip(&extracted(Path::new(&cats)));
        assert!(tipped.encode_utf16().count() <= 127);
        assert!(tipped.ends_with("🐈 extracted"));
        assert!(!tipped.contains('\u{FFFD}'));

        // Exactly at the limit nothing changes.
        let name = "b".repeat(127 - "Compurr: ".len() - " extracted".len());
        let tipped = tip(&extracted(Path::new(&name)));
        assert_eq!(tipped.encode_utf16().count(), 127);
        assert!(!tipped.contains('…'));
    }

    #[test]
    fn a_text_without_room_for_the_name_is_cut() {
        let t = Text::named("x".repeat(200), "name".into(), "");
        assert_eq!(t.fit("P: ", 127).encode_utf16().count(), 127);
    }
}
