//! Unsigned LEB128, at most 10 bytes.

use crate::FormatError;

/// Appends `value` as unsigned LEB128.
pub fn put(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Reads one varint at `*pos` and advances it. Rejects non-minimal and over-long encodings
/// and a 10th byte greater than 1.
pub fn get(buf: &[u8], pos: &mut usize) -> Result<u64, FormatError> {
    let mut value = 0u64;
    for i in 0..10 {
        let Some(&byte) = buf.get(*pos + i) else {
            return Err(FormatError::BadIndex("varint runs past the end"));
        };
        if i == 9 && byte > 1 {
            return Err(FormatError::BadIndex("varint overflows 64 bits"));
        }
        value |= u64::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            if byte == 0 && i > 0 {
                return Err(FormatError::BadIndex("varint is not minimal"));
            }
            *pos += i + 1;
            return Ok(value);
        }
    }
    Err(FormatError::BadIndex("varint is longer than 10 bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn enc(value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        put(&mut out, value);
        out
    }

    #[test]
    fn known_encodings() {
        assert_eq!(enc(0), [0x00]);
        assert_eq!(enc(1), [0x01]);
        assert_eq!(enc(127), [0x7F]);
        assert_eq!(enc(128), [0x80, 0x01]);
        assert_eq!(enc(300), [0xAC, 0x02]);
        assert_eq!(enc(u64::MAX).len(), 10);
        assert_eq!(enc(u64::MAX)[9], 0x01);
    }

    #[test]
    fn round_trips_at_the_edges() {
        for value in [0, 1, 127, 128, 16_383, 16_384, u64::from(u32::MAX), u64::MAX - 1, u64::MAX] {
            let bytes = enc(value);
            let mut pos = 0;
            assert_eq!(get(&bytes, &mut pos).unwrap(), value);
            assert_eq!(pos, bytes.len());
        }
    }

    #[test]
    fn reads_at_an_offset_and_stops_after_one_value() {
        let mut bytes = vec![0xFF];
        put(&mut bytes, 300);
        put(&mut bytes, 7);
        let mut pos = 1;
        assert_eq!(get(&bytes, &mut pos).unwrap(), 300);
        assert_eq!(pos, 3);
        assert_eq!(get(&bytes, &mut pos).unwrap(), 7);
        assert_eq!(pos, 4);
    }

    #[test]
    fn rejects_non_minimal_encodings() {
        for bytes in [&[0x80, 0x00][..], &[0x81, 0x00], &[0xFF, 0x80, 0x00]] {
            let mut pos = 0;
            assert!(matches!(get(bytes, &mut pos), Err(FormatError::BadIndex(_))));
            assert_eq!(pos, 0);
        }
    }

    #[test]
    fn rejects_a_tenth_byte_above_one() {
        let mut bytes = vec![0xFF; 9];
        bytes.push(0x02);
        let mut pos = 0;
        assert!(matches!(get(&bytes, &mut pos), Err(FormatError::BadIndex(_))));
        // The same nine bytes followed by 1 are u64::MAX.
        bytes[9] = 0x01;
        assert_eq!(get(&bytes, &mut pos).unwrap(), u64::MAX);
    }

    #[test]
    fn rejects_over_long_and_truncated_input() {
        let mut pos = 0;
        assert!(get(&[0x80; 11], &mut pos).is_err());
        assert!(get(&[0xFF; 10], &mut pos).is_err());
        assert!(get(&[], &mut pos).is_err());
        assert!(get(&[0x80], &mut pos).is_err());
        assert_eq!(pos, 0);
    }

    proptest! {
        #[test]
        fn round_trips(value in any::<u64>()) {
            let bytes = enc(value);
            let mut pos = 0;
            prop_assert_eq!(get(&bytes, &mut pos).unwrap(), value);
            prop_assert_eq!(pos, bytes.len());
        }

        #[test]
        fn never_panics_and_accepts_only_what_put_writes(bytes in proptest::collection::vec(any::<u8>(), 0..12)) {
            let mut pos = 0;
            if let Ok(value) = get(&bytes, &mut pos) {
                prop_assert_eq!(&bytes[..pos], &enc(value)[..]);
            }
        }
    }
}
