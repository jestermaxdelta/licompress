//! Entry names: one path component as UTF-8, or WTF-8 when the Windows name holds an unpaired
//! surrogate (docs/plan/CONTRACTS.md 3.4 and 3.7 rule 4).

/// One path component from UTF-16. Returns the bytes and whether they are WTF-8 (unpaired surrogate present).
pub fn name_from_wide(units: &[u16]) -> (Box<[u8]>, bool) {
    let mut out = Vec::with_capacity(units.len() * 3);
    let mut wtf8 = false;
    for item in char::decode_utf16(units.iter().copied()) {
        match item {
            Ok(c) => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            Err(e) => {
                // A lone surrogate, written like any three-byte code point.
                let s = e.unpaired_surrogate();
                out.extend_from_slice(&[
                    0xE0 | (s >> 12) as u8,
                    0x80 | ((s >> 6) & 0x3F) as u8,
                    0x80 | (s & 0x3F) as u8,
                ]);
                wtf8 = true;
            }
        }
    }
    (out.into_boxed_slice(), wtf8)
}

/// Inverse of `name_from_wide`. Bytes that are neither UTF-8 nor an encoded surrogate become U+FFFD.
pub fn name_to_wide(name: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(name.len());
    let mut rest = name;
    while !rest.is_empty() {
        let valid = match std::str::from_utf8(rest) {
            Ok(s) => s,
            Err(e) => std::str::from_utf8(&rest[..e.valid_up_to()]).unwrap_or(""),
        };
        out.extend(valid.encode_utf16());
        rest = &rest[valid.len()..];
        match rest {
            [] => {}
            [0xED, b @ 0xA0..=0xBF, c @ 0x80..=0xBF, ..] => {
                out.push(0xD000 | (u16::from(b & 0x3F) << 6) | u16::from(c & 0x3F));
                rest = &rest[3..];
            }
            _ => {
                out.push(0xFFFD);
                rest = &rest[1..];
            }
        }
    }
    out
}

/// The name rules of section 3.7 rule 4.
pub fn is_valid_name(name: &[u8], wtf8: bool) -> bool {
    if name.is_empty() || name.len() > 765 || name == b"." || name == b".." {
        return false;
    }
    if name.iter().any(|&b| matches!(b, b'/' | b'\\' | 0)) {
        return false;
    }
    if wtf8 {
        // Canonical WTF-8 survives a trip through UTF-16 unchanged.
        *name_from_wide(&name_to_wide(name)).0 == *name
    } else {
        std::str::from_utf8(name).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_names_are_plain_utf8() {
        let wide: Vec<u16> = "Übung 猫 🐈.txt".encode_utf16().collect();
        let (bytes, wtf8) = name_from_wide(&wide);
        assert_eq!(&*bytes, "Übung 猫 🐈.txt".as_bytes());
        assert!(!wtf8);
        assert_eq!(name_to_wide(&bytes), wide);
        assert!(is_valid_name(&bytes, false));
    }

    #[test]
    fn unpaired_surrogates_round_trip_as_wtf8() {
        for wide in [
            vec![0x61, 0xD800, 0x62],
            vec![0xDC00],
            vec![0xDFFF, 0xD800],
            vec![0xD83D, 0x61, 0xDC08],
        ] {
            let (bytes, wtf8) = name_from_wide(&wide);
            assert!(wtf8);
            assert!(std::str::from_utf8(&bytes).is_err());
            assert_eq!(name_to_wide(&bytes), wide);
            assert!(is_valid_name(&bytes, true));
            assert!(!is_valid_name(&bytes, false));
        }
    }

    #[test]
    fn name_rules() {
        assert!(is_valid_name(b"report.docx", false));
        assert!(is_valid_name(b"...", false));
        assert!(is_valid_name(&[b'a'; 765], false));
        for bad in [&b""[..], b".", b"..", b"a/b", b"a\\b", b"a\0b", &[b'a'; 766], &[0xFF, 0x41]] {
            assert!(!is_valid_name(bad, false));
            assert!(!is_valid_name(bad, true));
        }
        // A surrogate pair written as two three-byte sequences is not canonical WTF-8.
        assert!(!is_valid_name(&[0xED, 0xA0, 0xBD, 0xED, 0xB0, 0x88], true));
    }
}
