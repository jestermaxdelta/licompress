//! The fault-injection transform (docs/plan/CONTRACTS.md 6.3), for engine tests only.
//!
//! | File starts with | `encode`                                   | `decode`                          |
//! |------------------|--------------------------------------------|-----------------------------------|
//! | `PURRTEST`       | `b"T"`, then the rest XOR 0x5A             | exact inverse                     |
//! | `PURRFAIL`       | `b"F"`, then the rest XOR 0x5A             | Ok, with the last byte flipped    |
//! | `PURRPANI`       | panics                                     | never reached                     |

use crate::{Encoded, Hint, ReadAt, Transform, TypedError, UNIT_MAX, Unit};

const MAGIC_LEN: usize = 8;
const TEST: &[u8; MAGIC_LEN] = b"PURRTEST";
const FAIL: &[u8; MAGIC_LEN] = b"PURRFAIL";
const PANIC: &[u8; MAGIC_LEN] = b"PURRPANI";
const XOR: u8 = 0x5A;
/// Files shorter than this get no unit.
const MIN_LEN: u64 = 16;
/// Slack on top of the buffers in both memory estimates.
const SLACK: u64 = 65_536;

/// True when `head` starts with one of the three magics.
pub(crate) fn is_test(head: &[u8]) -> bool {
    [TEST, FAIL, PANIC].iter().any(|m| head.starts_with(&m[..]))
}

/// One unit covering the whole file, or none.
pub(crate) fn plan(src: &dyn ReadAt, max_unit_mem: u64) -> Vec<Unit> {
    let len = src.len();
    let enc_mem = len.saturating_mul(2).saturating_add(SLACK);
    if !(MIN_LEN..=UNIT_MAX).contains(&len) || enc_mem > max_unit_mem {
        return Vec::new();
    }
    vec![Unit { offset: 0, len, transform: Transform::Test, enc_mem, hint: Hint::default() }]
}

pub(crate) fn encode(raw: &[u8]) -> Option<Encoded> {
    if (raw.len() as u64) < MIN_LEN {
        return None;
    }
    let (magic, body) = raw.split_at(MAGIC_LEN);
    let tag = if magic == TEST {
        b'T'
    } else if magic == FAIL {
        b'F'
    } else if magic == PANIC {
        panic!("fault injection: PURRPANI");
    } else {
        return None;
    };
    let mut blob = Vec::with_capacity(1 + body.len());
    blob.push(tag);
    blob.extend(body.iter().map(|b| b ^ XOR));
    Some(Encoded { dec_mem: blob.len() as u64 + raw.len() as u64 + SLACK, blob })
}

pub(crate) fn decode(
    blob: &[u8],
    raw_len: u64,
    mem_limit: u64,
    out: &mut Vec<u8>,
) -> Result<(), TypedError> {
    out.clear();
    let Some((&tag, body)) = blob.split_first() else {
        return Err(TypedError::Corrupt("empty test blob"));
    };
    let magic = match tag {
        b'T' => TEST,
        b'F' => FAIL,
        _ => return Err(TypedError::Corrupt("unknown test blob tag")),
    };
    if (MAGIC_LEN + body.len()) as u64 != raw_len {
        return Err(TypedError::Corrupt("test blob length does not match raw_len"));
    }
    if blob.len() as u64 + raw_len > mem_limit {
        return Err(TypedError::Limit("test blob needs more than mem_limit"));
    }
    out.reserve_exact(MAGIC_LEN + body.len());
    out.extend_from_slice(magic);
    out.extend(body.iter().map(|b| b ^ XOR));
    if tag == b'F'
        && let Some(last) = out.last_mut()
    {
        // Wrong on purpose: the verify pass has to catch it.
        *last = !*last;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileClass, SliceSource};

    fn file(magic: &[u8], body_len: usize) -> Vec<u8> {
        let mut raw = magic.to_vec();
        raw.extend((0..body_len).map(|i| (i * 7 + 3) as u8));
        raw
    }

    fn unit(raw: &[u8]) -> Unit {
        let units = crate::plan(FileClass::Test, &SliceSource(raw), u64::MAX, crate::Effort::Full);
        assert_eq!(units.len(), 1);
        units.into_iter().next().unwrap()
    }

    #[test]
    fn sniff_knows_the_three_magics() {
        for magic in [TEST, FAIL, PANIC] {
            let raw = file(magic, 100);
            assert_eq!(crate::sniff(&raw, raw.len() as u64), FileClass::Test);
        }
        assert_eq!(crate::sniff(b"PURRTES", 7), FileClass::Unknown);
        assert_eq!(crate::sniff(b"purrtest and more", 17), FileClass::Unknown);
    }

    #[test]
    fn plan_gives_one_whole_file_unit() {
        let raw = file(TEST, 1_000);
        let u = unit(&raw);
        assert_eq!((u.offset, u.len), (0, 1_008));
        assert_eq!(u.transform, Transform::Test);
        assert_eq!(u.enc_mem, 2 * 1_008 + 65_536);
    }

    #[test]
    fn plan_declines_short_files_and_small_budgets() {
        let short = file(TEST, 7);
        assert_eq!(short.len(), 15);
        assert!(
            crate::plan(FileClass::Test, &SliceSource(&short), u64::MAX, crate::Effort::Full)
                .is_empty()
        );
        let shortest = file(TEST, 8);
        assert_eq!(
            crate::plan(FileClass::Test, &SliceSource(&shortest), u64::MAX, crate::Effort::Full)
                .len(),
            1
        );
        let raw = file(TEST, 1_000);
        let need = 2 * 1_008 + 65_536;
        assert!(
            crate::plan(FileClass::Test, &SliceSource(&raw), need - 1, crate::Effort::Full)
                .is_empty()
        );
        assert_eq!(
            crate::plan(FileClass::Test, &SliceSource(&raw), need, crate::Effort::Full).len(),
            1
        );
    }

    #[test]
    fn test_magic_round_trips() {
        let raw = file(TEST, 5_000);
        let enc = crate::encode(&unit(&raw), &raw, crate::Effort::Full, false).unwrap();
        assert_eq!(enc.blob.len(), raw.len() - 7);
        assert_eq!(enc.blob[0], b'T');
        assert_eq!(enc.blob[1], raw[8] ^ 0x5A);
        let mut out = vec![1, 2, 3];
        crate::decode(Transform::Test, &enc.blob, raw.len() as u64, enc.dec_mem, &mut out).unwrap();
        assert_eq!(out, raw);
    }

    #[test]
    fn fail_magic_decodes_with_the_last_byte_flipped() {
        let raw = file(FAIL, 5_000);
        let enc = crate::encode(&unit(&raw), &raw, crate::Effort::Full, false).unwrap();
        assert_eq!(enc.blob[0], b'F');
        let mut out = Vec::new();
        crate::decode(Transform::Test, &enc.blob, raw.len() as u64, enc.dec_mem, &mut out).unwrap();
        assert_eq!(out.len(), raw.len());
        let last = raw.len() - 1;
        assert_eq!(out[..last], raw[..last]);
        assert_eq!(out[last], !raw[last]);
    }

    #[test]
    #[should_panic(expected = "PURRPANI")]
    fn panic_magic_panics_in_encode() {
        let raw = file(PANIC, 100);
        let _ = crate::encode(&unit(&raw), &raw, crate::Effort::Full, false);
    }

    #[test]
    fn decode_rejects_bad_blobs() {
        let raw = file(TEST, 100);
        let enc = crate::encode(&unit(&raw), &raw, crate::Effort::Full, false).unwrap();
        let len = raw.len() as u64;
        let mut out = Vec::new();
        let run = |blob: &[u8], raw_len, limit, out: &mut Vec<u8>| {
            crate::decode(Transform::Test, blob, raw_len, limit, out)
        };
        assert!(matches!(run(&[], len, u64::MAX, &mut out), Err(TypedError::Corrupt(_))));
        assert!(matches!(run(b"Zabc", 11, u64::MAX, &mut out), Err(TypedError::Corrupt(_))));
        assert!(matches!(run(&enc.blob, len + 1, u64::MAX, &mut out), Err(TypedError::Corrupt(_))));
        let exact = enc.blob.len() as u64 + len;
        assert!(matches!(run(&enc.blob, len, exact - 1, &mut out), Err(TypedError::Limit(_))));
        assert!(out.is_empty());
        run(&enc.blob, len, exact, &mut out).unwrap();
        assert_eq!(out, raw);
    }

    #[test]
    fn encode_declines_other_content() {
        let raw = file(b"PURRNOPE", 100);
        let mut u = unit(&file(TEST, 100));
        u.len = raw.len() as u64;
        assert!(crate::encode(&u, &raw, crate::Effort::Full, false).is_none());
    }

    #[test]
    fn the_feature_bit_is_reported() {
        assert_ne!(crate::supported_features() & compurr_format::FEATURE_TEST, 0);
    }
}
