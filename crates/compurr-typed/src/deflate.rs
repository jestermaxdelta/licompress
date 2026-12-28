//! DEFLATE_PACK (docs/plan/CONTRACTS.md 4.2), pack version 1.
//!
//! Each Deflate stream that `preflate-rs` can reproduce becomes a DEFLATE part (corrections plus
//! the inflated bytes); everything else stays LITERAL. PNG `IDAT` runs are one DEFLATE_CHUNKED
//! part with the chunk lengths and CRCs carried as data. The pack is then coded with PPMd7
//! order 6. Full can also try LZMA2 and keep the smaller body.
//!
//! Discovery: ZIP walks the local file headers (sizes from the central directory when a member
//! uses a data descriptor) and plans units of whole members. Fast can take a prefix of a gzip
//! file ending at a whole block. In Full, PNG, gzip and PDF files are one unit
//! each, and `encode` finds their streams itself (PNG chunk walk, gzip member headers, PDF
//! `stream` keywords followed by a zlib header).

use compurr_format::varint;
use lzma_rust2::{EncodeMode, LzmaOptions, MfType};
use preflate_rs::{
    PreflateConfig, preflate_whole_deflate_stream, recreate_whole_deflate_stream_bounded,
};

use crate::body::{
    log2_for, lzma2_dec_mem, lzma2_decode, lzma2_enc_mem, lzma2_encode, pay_cap, ppmd_decode,
    ppmd_encode, ppmd_mem, preset6,
};
use crate::sniff::{u16le, u32be, u32le};
use crate::{Effort, Encoded, FileClass, ReadAt, Transform, TypedError, UNIT_MAX, Unit};

const PACK_VERSION: u8 = 1;
const CODEC_STORE: u8 = 0;
const CODEC_LZMA2: u8 = 2;
const CODEC_PPMD: u8 = 3;
const PPMD_ORDER: u32 = 6;
// LZMA2 for pack bodies: the hash-chain match finder (HC4) with a 4 MiB dictionary at most. The
// binary-tree finder of preset 6, used before, took about 60% of the CPU time of an Office file.
// Tried on four 24 MiB packs (xlsx, docx, screenshot PNGs, web PNGs), coded bytes as a share of
// the pack and CPU seconds, one thread on a busy machine, so the seconds are rough:
//
//                          xlsx          docx           screenshots   web PNGs
//   BT4 nice 64 (before)   4.18%  8.1 s  12.98%  2.5 s  0.37%  1.4 s  18.68%  5.8 s
//   HC4 nice  32 depth  8  4.28%  1.2 s  13.26%  0.9 s  0.43%  0.2 s  19.47%  2.5 s
//   HC4 nice  64 depth  4  3.94%  2.7 s  13.30%  1.0 s  0.42%  0.2 s  19.39%  2.4 s
//   HC4 nice  64 depth  8  3.85%  3.3 s  13.20%  1.1 s  0.42%  0.2 s  19.39%  2.7 s
//   HC4 nice  64 depth 16  4.22%  3.9 s  13.14%  1.1 s  0.41%  0.2 s  19.38%  2.9 s
//   HC4 nice 128 depth  8  3.82%  3.8 s  13.16%  1.3 s  0.40%  0.2 s  19.35%  3.0 s
//   HC4 nice 273 depth 24  3.74%  5.3 s  13.02%  2.2 s  0.37%  0.6 s  19.23%  5.0 s
//   HC4 fast 273 depth 24  5.03%  0.4 s  14.02%  0.5 s  0.39%  0.1 s  21.61%  1.0 s
//   HC4 fast  64 depth  8  5.62%  0.3 s  (not run on the others)
//   PPMd7 order 6          5.97%  0.1 s  16.49%  0.3 s  0.53%  0.1 s  17.06%  0.7 s
//
// and with the `pack_coders` probe on whole sample sets (200 Office files, 100 PDFs, 12 gzip
// files; the units PPMd7 can code, so one Office unit and four PDF units fewer than
// `measure_samples` sees), the kept bodies and the CPU seconds of PPMd7 plus LZMA2, PPMd7 model
// 2^24 at most, analysis not counted:
//
//                          Office               PDF                  gzip
//   HC4 nice  32 depth  8  33,345,698   35 s    64,739,795   33 s    47,753,687   31 s
//   HC4 nice  64 depth  4  31,167,129   50 s    64,685,643   36 s    47,625,629   33 s
//   HC4 nice  64 depth  8  30,862,787   54 s    64,364,133   37 s    47,322,611   36 s
//   HC4 nice 128 depth  8  30,722,421   57 s    64,174,174   42 s    47,180,596   39 s
//   HC4 fast 273 depth 24  35,664,691   13 s    66,200,237   24 s    48,922,240   19 s
//   PPMd7 alone            38,062,879    7 s    70,253,853   15 s    50,656,555   11 s
//
// HC4 nice 273 depth 24 was run on Office only: 30,369,583 bytes, 78 s. Nice 64 depth 8 is the
// knee: 32 loses 8% on Office, 128 buys under 0.5% for 6 to 14% more coder time, 273 depth 24
// buys 1.6% for 45% more, and depth 4 saves little. The fast mode numbers are preset 3's.
//
// Against BT4 in `measure_samples` (every unit, analysis and the raw trial counted), HC4 nice 64
// depth 8 with PPMd7 first took the Office bodies from 30,784,576 bytes and 130 CPU seconds to
// 32,072,945 and 65, PDF from 66,533,486 and 78 to 67,638,009 and 50, and gzip from 45,588,552
// and 67 to 46,494,358 and 55 (PPMd7 model 2^26). Spreadsheet XML is where BT4 was better:
// most xlsx bodies are about 11% larger at nice 64 depth 8, and nice 128 does not close the gap.
const NICE_LEN: u32 = 64;
const DEPTH: i32 = 8;
const FAST_NICE_LEN: u32 = 273;
const FAST_DEPTH: i32 = 24;
/// Packs longer than this take LZMA2 fast mode on a route that stands at `Coders::FastWhenLarge`.
const FAST_OVER: u64 = 8 << 20;
/// A pack more than this many times its unit also tries LZMA2 of the raw bytes.
const RAW_TRIAL_OVER: u64 = 16;
const LITERAL: u8 = 0;
const DEFLATE: u8 = 1;
const CHUNKED: u8 = 2;
/// A gap of literal bytes longer than this between two ZIP members closes the unit.
const GAP_MAX: u64 = 1 << 20;
/// Group smaller ZIP members into independently scheduled units. An individual
/// member may still be larger, up to UNIT_MAX and the job's memory limit.
const ZIP_GROUP_MAX: u64 = 4 << 20;
/// Files and members smaller than this are left to the generic lane.
const MIN_LEN: u64 = 64;
/// gzip and PDF do not state their inflated size; the plain budget is at most this many times the
/// unit length (and whatever `max_unit_mem` allows).
const PLAIN_PER_RAW_MAX: u64 = 32;
/// A stream whose corrections are longer than `deflate_len / CORR_DIV` stays literal.
const CORR_DIV: u64 = 4;
/// Deflate never inflates more than 1032-fold; a stated plain length past that is a lie.
const INFLATE_MAX: u64 = 1032;

// Memory model, in bytes, read off the vendored `preflate-rs` and checked with the counting
// allocator in `tests.rs` (`measure_samples` prints peak and estimate per file, and per unit
// with `COMPURR_UNITS`).
//
// Analysing one stream with `verify_compression` holds, at its peak (the recreation that checks
// the result): the parser's plain text in a buffer grown by doubling (at most 2 x plain), the
// parsed blocks at 6 bytes a token in buffers grown by doubling (at most 12 a token, when one
// block holds the whole stream), the checker's own plain copy and recreated tokens (plain, 6 a
// token), stored blocks twice more, the recreated stream while its buffer doubles (at most
// 3 x deflate) and the corrections twice. So the cost follows the tokens, and plain and deflate
// lengths only bound them: a token is at least one bit of the stream and one plain byte. A
// stream of text or XML has a token for every 3 to 10 plain bytes and peaks at 5 to 10 x plain;
// one that is all literals in a single block (fixed Huffman output, as zlib-ng writes at level
// 1) peaks at 21 x plain plus 3 x deflate, and one whose literals take a bit each does so at an
// eighth of the deflate length.
//
// Blocks cost too, and neither length bounds them: a block can be 10 bits that inflate to
// nothing. preflate keeps a record of every block, in the parser and again in the checker, in
// buffers grown by doubling; 2 bytes for each code length a dynamic block declares (up to 316);
// and for each entry of a code table it predicts wrong (a length of the code-length code or a
// code-length symbol) one or two corrections of 8 bytes, in a list grown by doubling. What a
// block costs over the rest of `analyse_need` (2026-12-05), with the code table entries and
// declared lengths of a block, on streams of one kind, at 2^20 + 1 blocks (for these kinds no
// count from 2^16 + 1 to 2^17 + 1 costs more a block than the last), and for the kind of 314
// symbols at 105,856 blocks, just past where its corrections list doubles (the most of the
// counts tried from 8,193 to 262,145):
//
//                                                                   a block  entries  lengths
//   empty fixed Huffman block                                         543.8
//   fixed Huffman block of one literal                                535.8
//   stored block of one byte                                          525.6
//   empty stored block, what a sync flush leaves                      563.6
//   dynamic block of one literal, zlib's header                     1,034.9       24      259
//   dynamic block of 316 lengths in 8 symbols                       1,371.4       27      316
//   dynamic block of 316 lengths in 314 symbols, each predicted    15,501.9      326      316
//   wrong
//   empty stored and empty fixed blocks in turn                       569.8
//   empty stored, empty fixed and zlib's empty dynamic blocks in      736.9        8     86.3
//   turn
//
// (`small_blocks_stay_inside_the_model` now builds the 314-symbol kind from 13,240 blocks, where
// its list is just past 2^23, and measures 15,215.5 a block; at 105,856 it peaked at 1.69 GB.)
//
// `ANALYSE_PER_LENGTH` is what a dynamic kind costs over a kind without code tables, per length
// it declares, its entries included: zlib's block of one literal over the fixed one (499.1 over
// 259, 1.93) and the block of 316 lengths in 8 symbols over the empty fixed one (827.6 over
// 316, 2.62). `ANALYSE_PER_ENTRY` is what the kind of 314 symbols costs over the one before it,
// per entry (14,130.5 over 299, 47.3; both declare 316 lengths), and `ANALYSE_PER_BLOCK` the
// most one of the first four kinds costs (563.6), each with a sixteenth added and rounded up.
// `ANALYSE_PER_BLOCK` holds empty stored and fixed blocks in turn (569.8) with 5% to spare.
//
// `plan` cannot count tokens or blocks, so the estimate holds room for `tokens_room` tokens,
// `blocks_room` blocks (one a KiB of the stream; zlib closes a block every 16,383 tokens or at
// a flush) and one code table of the most entries a block can have (19 + 316) with its 316
// lengths, and `encode` counts them all (`survey`) before it runs preflate: a stream that needs
// more than the unit's room is coded up to the last whole block that fits, and stays literal
// when not even its first block does. A stream's other code tables take what its tokens and
// blocks leave. preflate is given only the bytes of the whole blocks the survey took, so it
// parses nothing the count does not hold. The estimate is therefore kept by a check of what the
// survey counts (blocks, tokens, stored bytes, code table entries and declared lengths) and by a
// cap on what it cannot count: the corrections preflate keeps for the tokens it predicts wrong,
// each an entry of 8 bytes (at most one for each plain byte) in a list grown by doubling, so up
// to `ANALYSE_PER_CORRECTION` bytes an entry while the list moves. Without the cap, streams made
// for preflate to predict every token wrong peaked at up to 2.25 times their need (2026-12-05).
// `analyse` lets the list take what the room leaves over the stream's need and the `SLACK` of
// the unit's estimate (`corrections_cap`, never under `SLACK` / 24 = 87,381 entries); preflate
// fails a stream whose list would pass it, and the stream stays literal. So the analysis peaks
// at most `SLACK` over the room (`mispredicted_tokens_pass_the_model`). The most entries a real
// stream was measured to keep is 1,191,921 (7-Zip's ZIP of dickens, 10.2 MB of text). For
// ZIP and PNG, which state both lengths of a stream, `tokens_room` is every token the stream can
// have while it inflates less than 2-fold or more than 16-fold, and otherwise the larger of half
// the plain bytes and twice the deflate bytes (4 bits a token). For gzip and PDF, where the
// plain length is a budget, it is half the budget (at most 8 a deflate byte): 12 bytes of room
// for each plain byte, which holds any stream of text whole and 4/7 of one that is all literals.
// No stream of the sample sets needs more than its room when units are planned without a limit
// (the totals of `measure_samples` are the same with and without the check); under the default
// 224 MiB a gzip file of X-ray pixels is cut at a block.
//
// Peak over estimate of whole units, one-member ZIPs with the plain length stated (2026-12-04):
// a fixed Huffman block of 8.4 MB of literals 0.88 (0.62 just under a power of two), a level-1
// PNG of a noisy photo 0.81, pixel rows deflated by zlib at level 1, level 6, Huffman only and
// RLE 0.64 to 0.68, the Office sample set at most 0.94. A block whose literals take one bit
// each is left literal by the count, at 0.09 of the estimate.
const ANALYSE_FIXED: u64 = 4 << 20;
const ANALYSE_PER_PLAIN: u64 = 3;
const ANALYSE_PER_TOKEN: u64 = 18;
const ANALYSE_PER_STORED: u64 = 2;
const ANALYSE_PER_DEFLATE: u64 = 5;
const ANALYSE_PER_BLOCK: u64 = 599;
const ANALYSE_PER_ENTRY: u64 = 51;
const ANALYSE_PER_LENGTH: u64 = 3;
const ANALYSE_PER_CORRECTION: u64 = 24;
const RECREATE_FIXED: u64 = 8 << 20;
const RECREATE_PER_PLAIN: u64 = 7;
const RECREATE_PER_DEFLATE: u64 = 3;
const SLACK: u64 = 2 << 20;
const HEADS_FIXED: u64 = 64 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Zip,
    Png,
    Gzip,
    Pdf,
}

/// The steps of the speed ladder of docs/plan/CONTRACTS.md 6.4. A route whose sample set
/// encodes under its floor in `measure_samples` moves one step down; the step after
/// `PpmdOnly` is the route's switch in `routes.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Coders {
    /// PPMd7, then LZMA2 in normal mode capped at PPMd's length.
    Normal,
    /// The same, with LZMA2 in fast mode for packs over `FAST_OVER`.
    FastWhenLarge,
    /// PPMd7 alone.
    PpmdOnly,
}

impl Kind {
    /// Where the route stands on the ladder. MB of original bytes per CPU second of one thread
    /// in `measure_samples`, 2026-12-04, on a machine busy with other jobs, so every figure is
    /// provisional and a quiet run decides. Two sessions that day, the second on a busier
    /// machine (the WAV, JPEG and pixel routes, whose code did not change between them, ran 6 to
    /// 16% slower in it):
    ///
    ///   ZIP   floor 2    Office 1.19 at `Normal`; at `FastWhenLarge` 2.11 to 2.13 (three runs),
    ///                    then 1.91 to 1.98 (four runs); 4.96 at `PpmdOnly`, which costs 9.6% of
    ///                    the set's bytes, so the step waits for the quiet run.
    ///                    Office with images 7.5 and 7.9, then 6.5
    ///   PNG   floor 0.5  screenshots 0.61 to 0.63, web PNGs 1.10 to 1.13 at `Normal`
    ///   gzip  floor 2    1.25 at `Normal`, 1.77 to 1.82 at `FastWhenLarge` (three runs); at
    ///                    `PpmdOnly` 2.51 and 2.56, then 2.11 to 2.27 (four runs)
    ///   PDF   floor 2    at `Normal` 2.15, then 1.91 to 1.98 (four runs); 2.20 at
    ///                    `FastWhenLarge` in the second session, for 0.63% more bytes
    fn coders(self) -> Coders {
        match self {
            Kind::Zip => Coders::FastWhenLarge,
            Kind::Png => Coders::Normal,
            Kind::Gzip => Coders::PpmdOnly,
            Kind::Pdf => Coders::FastWhenLarge,
        }
    }

    /// Largest PPMd7 model `encode` asks for, as a power of two (the decoder takes up to 2^26).
    /// 2^24 unless 2^26 makes a whole sample set at least 0.5% smaller: it does for gzip
    /// (1.75% of the kept bodies; 1.7 to 2.3% on the lower ladder steps), not for PDF (0.41%),
    /// Office (PPMd7 alone is 0.03% larger), Office with images (0.37% at most) or PNG (0.03%).
    /// A gzip or PDF unit's estimate is set by the analysis of its one stream, so the larger
    /// model does not raise it.
    fn ppmd_log2_max(self) -> u8 {
        match self {
            Kind::Gzip => 26,
            Kind::Zip | Kind::Png | Kind::Pdf => 24,
        }
    }
}

/// What `plan` found for one unit.
#[derive(Clone, Debug)]
pub(crate) struct Hint {
    kind: Kind,
    /// ZIP members: (offset in the unit, deflate length, stated plain length).
    streams: Vec<(u64, u64, u64)>,
    /// Most plain bytes the unit may inflate, in total and for any one stream.
    /// Zero selects a literal-only pack for a highly compressed PNG.
    plain_budget: u64,
    /// What the unit's estimate holds for analysing one stream (`analyse_mem`).
    analyse_room: u64,
}

/// Tokens the estimate holds room for in a stream of these lengths (see the memory model).
fn tokens_room(kind: Kind, plain: u64, deflate: u64) -> u64 {
    // ZIP and PNG state the lengths of the stream itself; for gzip and PDF `plain` is a budget
    // and `deflate` the length of the whole unit, which says nothing about one stream.
    let floor = match kind {
        Kind::Zip | Kind::Png => 2 * deflate,
        Kind::Gzip | Kind::Pdf => 0,
    };
    plain.min(8 * deflate).min((plain / 2).max(floor))
}

/// Blocks the estimate holds room for in a stream of `deflate` bytes (see the memory model).
fn blocks_room(deflate: u64) -> u64 {
    1 + deflate / 1024
}

fn analyse_mem(kind: Kind, plain: u64, deflate: u64) -> u64 {
    ANALYSE_FIXED
        + ANALYSE_PER_PLAIN * plain
        + ANALYSE_PER_TOKEN * tokens_room(kind, plain, deflate)
        + ANALYSE_PER_DEFLATE * deflate
        + ANALYSE_PER_BLOCK * blocks_room(deflate)
        // One code table of the most entries, 19 lengths and 316 code-length symbols, which
        // declares 316 code lengths.
        + ANALYSE_PER_ENTRY * (19 + 316)
        + ANALYSE_PER_LENGTH * 316
}

/// What analysing a surveyed stream takes at most.
fn analyse_need(s: &Survey) -> u64 {
    ANALYSE_FIXED
        + ANALYSE_PER_PLAIN * s.plain
        + ANALYSE_PER_TOKEN * s.tokens
        + ANALYSE_PER_STORED * s.stored
        + ANALYSE_PER_DEFLATE * s.deflate as u64
        + ANALYSE_PER_BLOCK * s.blocks
        + ANALYSE_PER_ENTRY * s.entries
        + ANALYSE_PER_LENGTH * s.lengths
}

/// Most correction entries preflate may keep for a stream whose analysis needs `need` of
/// `room`: what the room leaves over the need, and the `SLACK` of the unit's estimate, at
/// `ANALYSE_PER_CORRECTION` bytes an entry (see the memory model).
fn corrections_cap(room: u64, need: u64) -> usize {
    let bytes = room.saturating_sub(need).saturating_add(SLACK);
    usize::try_from(bytes / ANALYSE_PER_CORRECTION).unwrap_or(usize::MAX)
}

fn recreate_mem(plain: u64, deflate: u64) -> u64 {
    RECREATE_FIXED + RECREATE_PER_PLAIN * plain + RECREATE_PER_DEFLATE * deflate
}

fn lzma_log2(pack_len: u64) -> u8 {
    log2_for(pack_len, 16, 22)
}

fn ppmd_log2(kind: Kind, pack_len: u64) -> u8 {
    log2_for(pack_len.saturating_mul(8), 20, kind.ppmd_log2_max())
}

/// LZMA2 for a pack body: the hash-chain match finder, in normal or in fast mode.
fn pack_lzma(dict_log2: u8, fast: bool) -> LzmaOptions {
    let (mode, nice_len, depth) = if fast {
        (EncodeMode::Fast, FAST_NICE_LEN, FAST_DEPTH)
    } else {
        (EncodeMode::Normal, NICE_LEN, DEPTH)
    };
    LzmaOptions::new(
        1 << dict_log2,
        LzmaOptions::LC_DEFAULT,
        LzmaOptions::LP_DEFAULT,
        LzmaOptions::PB_DEFAULT,
        mode,
        nice_len,
        MfType::Hc4,
        depth,
    )
}

/// Room for the part headers of a unit; a stream whose header would not fit stays literal. A
/// DEFLATE part costs at most 31 header bytes and a PNG piece 14, so only files cut into streams
/// or `IDAT` chunks of a few hundred bytes ever reach it.
fn heads_room(raw: u64) -> u64 {
    HEADS_FIXED + raw / 16
}

/// The body coders: both blobs (each at most `raw`, as nothing longer pays) next to the largest
/// coder state (LZMA2 counted in normal mode, which needs the most). `pack` is the bodies' bound
/// `raw + plain_total`; the headers add to its length.
fn coders_mem(kind: Kind, raw: u64, pack: u64) -> u64 {
    let pack_len = pack + heads_room(raw) + 10;
    let lzma = if kind.coders() == Coders::PpmdOnly {
        0
    } else {
        lzma2_enc_mem(&pack_lzma(lzma_log2(pack_len), false))
    };
    let ppmd = ppmd_mem(ppmd_log2(kind, pack_len));
    let trial =
        if pack_len > RAW_TRIAL_OVER * raw { lzma2_enc_mem(&preset6(lzma_log2(raw))) } else { 0 };
    2 * raw + lzma.max(ppmd).max(trial)
}

/// Upper estimate of `encode`: the raw bytes, the part headers, the bodies of the pack (literal
/// bytes plus inflated bytes plus corrections, so at most `raw + plain_total`), and the larger
/// of the analysis of the biggest stream (with a copy of the raw range for PNG) and the body
/// coders.
fn enc_mem(kind: Kind, raw: u64, plain_total: u64, plain_max: u64, deflate_max: u64) -> u64 {
    let pack = raw + plain_total;
    let analyse = raw + analyse_mem(kind, plain_max, deflate_max);
    raw + heads_room(raw) + pack + analyse.max(coders_mem(kind, raw, pack)) + SLACK
}

fn body_dec_mem(codec: u8, param: u8) -> u64 {
    match codec {
        CODEC_LZMA2 => lzma2_dec_mem(param),
        CODEC_PPMD => ppmd_mem(param),
        _ => 0,
    }
}

/// `decode`'s own estimate: the body phase (blob, pack, body decoder), then the rebuild phase
/// (blob, pack, output, the largest stream being recreated), plus 1/16 so an allocator or
/// dependency change does not tip the tightest measured case (0.97 of the estimate) over.
fn dec_mem(blob: u64, pack: u64, body: u64, raw: u64, recreate_max: u64) -> u64 {
    let m = blob + pack + body.max(raw + recreate_max) + SLACK;
    m + m / 16
}

// ------------------------------------------------------------------------------------------ plan

pub(crate) fn plan(
    class: FileClass,
    src: &dyn ReadAt,
    max_unit_mem: u64,
    effort: Effort,
) -> Vec<Unit> {
    let len = src.len();
    if len < MIN_LEN {
        return Vec::new();
    }
    let kind = match class {
        FileClass::Zip => return plan_zip(src, max_unit_mem, effort),
        FileClass::Png => Kind::Png,
        FileClass::Gzip => Kind::Gzip,
        FileClass::Pdf => Kind::Pdf,
        _ => return Vec::new(),
    };
    // The survey stops at the last complete Deflate block. The generic lane
    // preserves the rest of the gzip file, including any shared byte at the cut.
    let fast = effort == Effort::Fast;
    let len = if fast && kind == Kind::Gzip { len.min(256 << 10) } else { len };
    if len > UNIT_MAX {
        return Vec::new();
    }
    let budget = if kind == Kind::Png {
        let Some(plain) = png_plain_len(src) else {
            return Vec::new();
        };
        // A small screenshot can expand to many MiB of mostly identical pixels.
        // Try its compressed bytes directly, without expanding or predicting the IDATs.
        if fast && len < 256 << 10 && plain > PLAIN_PER_RAW_MAX * len {
            let mem = enc_mem(kind, len, 0, 0, len);
            if mem > max_unit_mem {
                return Vec::new();
            }
            return vec![unit(0, len, mem, kind, Vec::new(), 0, 0)];
        }
        // Prediction and PPMd cost scale with the filtered pixel rows. Use IHDR to cap
        // work per input byte before reading IDAT, as well as the total per image.
        if fast && (!(256 << 10..=1 << 20).contains(&len) || plain > 1280 << 10 || plain > 3 * len)
        {
            return Vec::new();
        }
        plain
    } else {
        let cap = if fast {
            (len * PLAIN_PER_RAW_MAX).min(1 << 20)
        } else {
            plain_cap(src, kind, len, max_unit_mem)
        };
        largest_fitting(cap, |p| enc_mem(kind, len, p, p, len), max_unit_mem)
    };
    let enc_mem = enc_mem(kind, len, budget, budget, len);
    if budget == 0 || enc_mem > max_unit_mem {
        return Vec::new();
    }
    let room = analyse_mem(kind, budget, len);
    vec![unit(0, len, enc_mem, kind, Vec::new(), budget, room)]
}

/// Longest gzip or PDF file that planning reads whole. Up to the first bound the read and the
/// survey tables fit in the allowance every worker has. Past it `plan_mem` asks for the room,
/// which only a file of at most a quarter of the job's memory gets.
fn survey_max(kind: Kind, max_unit_mem: u64) -> (u64, u64) {
    let free = if kind == Kind::Gzip { (2 << 20) - (64 << 10) } else { 1 << 20 };
    (free, free.max(max_unit_mem / 4))
}

/// Memory `plan` takes for a file of `len` bytes beyond the allowance of a worker.
pub(crate) fn plan_mem(class: FileClass, len: u64, max_unit_mem: u64) -> u64 {
    let kind = match class {
        FileClass::Gzip => Kind::Gzip,
        FileClass::Pdf => Kind::Pdf,
        _ => return 0,
    };
    let (free, most) = survey_max(kind, max_unit_mem);
    if (free + 1..=most.min(UNIT_MAX)).contains(&len) { len } else { 0 }
}

/// The plain budget of a gzip or PDF file. Without a look at its streams a file would reserve
/// 32 times its size, which is nearly the entire gate, and files would be packed one by one.
/// The encoder repeats the survey under its own hard limits, since the source may have changed
/// between planning and encoding.
fn plain_cap(src: &dyn ReadAt, kind: Kind, len: u64, max_unit_mem: u64) -> u64 {
    let cap = len * PLAIN_PER_RAW_MAX;
    if len > survey_max(kind, max_unit_mem).1 {
        return cap;
    }
    let Some(raw) = read(src, 0, len as usize) else { return cap };
    if kind == Kind::Gzip {
        // A gzip trailer gives only the last member's length modulo 2^32.
        // Only tighten a complete single member; keep the old expansion bound for the rest.
        if let Some(start) = gzip_header_len(&raw)
            && let Some(s) = survey(&raw[start..], cap, u64::MAX)
            && start + s.deflate + 8 == raw.len()
            && s.plain > 0
        {
            return s.plain.max(budget_holding(kind, len, cap, analyse_want(&s)));
        }
        return cap;
    }
    let (mut plain, mut want) = (0, 0);
    visit_pdf(&raw, |start| {
        let s = survey(&raw[start..], cap.saturating_sub(plain), u64::MAX)?;
        plain += s.plain;
        want = want.max(analyse_want(&s));
        Some(s.deflate)
    });
    // Enough room for a stream of literals: tokens_room holds half the budget.
    cap.min(2 * plain.max(len)).max(budget_holding(kind, len, cap, want))
}

/// What a surveyed stream takes with every second token predicted wrong. A gzip file of X-ray
/// pixels that Python wrote needs that room; one of text needs next to none of it.
fn analyse_want(s: &Survey) -> u64 {
    analyse_need(s) + ANALYSE_PER_CORRECTION * (s.tokens / 2)
}

/// The least plain budget up to `cap` whose estimate holds an analysis of `want` bytes.
fn budget_holding(kind: Kind, len: u64, cap: u64, want: u64) -> u64 {
    cap.min(largest_fitting(cap, |p| analyse_mem(kind, p, len), want) + 1)
}

fn unit(
    offset: u64,
    len: u64,
    enc_mem: u64,
    kind: Kind,
    streams: Vec<(u64, u64, u64)>,
    plain_budget: u64,
    analyse_room: u64,
) -> Unit {
    Unit {
        offset,
        len,
        transform: Transform::DeflatePack,
        enc_mem,
        hint: crate::Hint {
            deflate: Some(Hint { kind, streams, plain_budget, analyse_room }),
            ..Default::default()
        },
    }
}

/// The largest `p` in `0..=cap` with `f(p) <= limit` (`f` grows with `p`).
fn largest_fitting(cap: u64, f: impl Fn(u64) -> u64, limit: u64) -> u64 {
    if f(cap) <= limit {
        return cap;
    }
    let (mut lo, mut hi) = (0u64, cap);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if f(mid) <= limit { lo = mid } else { hi = mid - 1 }
    }
    if f(lo) <= limit { lo } else { 0 }
}

fn read(src: &dyn ReadAt, offset: u64, len: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; len];
    src.read_exact_at(offset, &mut buf).ok()?;
    Some(buf)
}

/// Inflated size of a PNG's image data from its IHDR (filter bytes included, Adam7 aware).
fn png_plain_len(src: &dyn ReadAt) -> Option<u64> {
    let h = read(src, 8, 25)?;
    if &h[4..8] != b"IHDR" || u32be(&h, 0)? != 13 {
        return None;
    }
    let (w, ht) = (u64::from(u32be(&h, 8)?), u64::from(u32be(&h, 12)?));
    let depth = u64::from(h[16]);
    let channels = match h[17] {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    if w == 0 || ht == 0 || ![1, 2, 4, 8, 16].contains(&depth) {
        return None;
    }
    let bits = u128::from(channels * depth);
    // In u128, as 32-bit dimensions overflow u64 here; a frame larger than Deflate can inflate
    // from the whole file is refused.
    let rows = |pw: u64, ph: u64| {
        let (pw, ph) = (u128::from(pw), u128::from(ph));
        if pw == 0 || ph == 0 { 0 } else { ph * (1 + (pw * bits).div_ceil(8)) }
    };
    let plain = match h[20] {
        0 => Some(rows(w, ht)),
        1 => {
            let passes = [
                (0, 0, 8, 8),
                (4, 0, 8, 8),
                (0, 4, 4, 8),
                (2, 0, 4, 4),
                (0, 2, 2, 4),
                (1, 0, 2, 2),
                (0, 1, 1, 2),
            ];
            Some(
                passes
                    .iter()
                    .map(|&(x0, y0, dx, dy)| {
                        rows(w.saturating_sub(x0).div_ceil(dx), ht.saturating_sub(y0).div_ceil(dy))
                    })
                    .sum(),
            )
        }
        _ => None,
    }?;
    u64::try_from(plain).ok().filter(|&p| p <= src.len().saturating_mul(INFLATE_MAX))
}

/// One Deflate member of a ZIP: file offset of its data, deflate length, stated plain length.
type Member = (u64, u64, u64);

/// Sizes and method of a central-directory entry, by local header offset.
struct CdEntry {
    lho: u64,
    csize: u64,
    usize: u64,
}

fn zip64_fields(extra: &[u8], want: &mut [&mut u64]) {
    let mut pos = 0;
    while pos + 4 <= extra.len() {
        let id = u16le(extra, pos).unwrap_or(0);
        let size = usize::from(u16le(extra, pos + 2).unwrap_or(0));
        let body = extra.get(pos + 4..pos + 4 + size).unwrap_or(&[]);
        if id == 1 {
            let mut at = 0;
            for v in want.iter_mut() {
                if **v == 0xFFFF_FFFF
                    && let Some(b) = body.get(at..at + 8)
                {
                    **v = u64::from_le_bytes(b.try_into().unwrap());
                    at += 8;
                }
            }
            return;
        }
        pos += 4 + size;
    }
}

/// The central directory, if the end record and the directory read cleanly (up to 16 MiB).
fn central_directory(src: &dyn ReadAt) -> Option<Vec<CdEntry>> {
    let len = src.len();
    let tail_len = len.min(65_557);
    let tail = read(src, len - tail_len, tail_len as usize)?;
    let eocd =
        (0..tail.len().saturating_sub(21)).rev().find(|&i| tail[i..].starts_with(b"PK\x05\x06"))?;
    let mut cd_size = u64::from(u32le(&tail, eocd + 12)?);
    let mut cd_off = u64::from(u32le(&tail, eocd + 16)?);
    if (cd_size == 0xFFFF_FFFF || cd_off == 0xFFFF_FFFF) && eocd >= 20 {
        let loc = &tail[eocd - 20..eocd];
        if loc.starts_with(b"PK\x06\x07") {
            let rec_off = u64::from_le_bytes(loc[8..16].try_into().ok()?);
            let rec = read(src, rec_off, 56)?;
            if rec.starts_with(b"PK\x06\x06") {
                cd_size = u64::from_le_bytes(rec[40..48].try_into().ok()?);
                cd_off = u64::from_le_bytes(rec[48..56].try_into().ok()?);
            }
        }
    }
    if cd_size > 16 << 20 || cd_off.checked_add(cd_size)? > len {
        return None;
    }
    let cd = read(src, cd_off, cd_size as usize)?;
    let mut out = Vec::new();
    let mut pos = 0;
    while pos + 46 <= cd.len() && cd[pos..].starts_with(b"PK\x01\x02") {
        let n = usize::from(u16le(&cd, pos + 28)?);
        let x = usize::from(u16le(&cd, pos + 30)?);
        let c = usize::from(u16le(&cd, pos + 32)?);
        let mut csize = u64::from(u32le(&cd, pos + 20)?);
        let mut usize = u64::from(u32le(&cd, pos + 24)?);
        let mut lho = u64::from(u32le(&cd, pos + 42)?);
        let extra = cd.get(pos + 46 + n..pos + 46 + n + x)?;
        zip64_fields(extra, &mut [&mut usize, &mut csize, &mut lho]);
        out.push(CdEntry { lho, csize, usize });
        pos += 46 + n + x + c;
    }
    out.sort_by_key(|e| e.lho);
    Some(out)
}

/// Walks the local file headers from offset 0 and lists the Deflate members.
fn zip_members(src: &dyn ReadAt) -> Vec<Member> {
    let len = src.len();
    let mut cd: Option<Option<Vec<CdEntry>>> = None;
    let mut members = Vec::new();
    let mut pos = 0u64;
    for _ in 0..1_000_000 {
        let Some(h) = read(src, pos, 30) else { break };
        if !h.starts_with(b"PK\x03\x04") {
            break;
        }
        let flags = u16le(&h, 6).unwrap_or(0);
        let method = u16le(&h, 8).unwrap_or(0);
        let mut csize = u64::from(u32le(&h, 18).unwrap_or(0));
        let mut usize = u64::from(u32le(&h, 22).unwrap_or(0));
        let n = u64::from(u16le(&h, 26).unwrap_or(0));
        let x = u64::from(u16le(&h, 28).unwrap_or(0));
        let Some(extra) = read(src, pos + 30 + n, x as usize) else {
            break;
        };
        let zip64 = csize == 0xFFFF_FFFF || usize == 0xFFFF_FFFF;
        zip64_fields(&extra, &mut [&mut usize, &mut csize]);
        let descriptor = flags & 8 != 0;
        if descriptor {
            let table = cd.get_or_insert_with(|| central_directory(src));
            let Some(e) = table
                .as_ref()
                .and_then(|t| t.binary_search_by_key(&pos, |e| e.lho).ok().map(|i| &t[i]))
            else {
                break;
            };
            (csize, usize) = (e.csize, e.usize);
        }
        let data = pos + 30 + n + x;
        let Some(end) = data.checked_add(csize).filter(|&e| e <= len) else {
            break;
        };
        if method == 8
            && flags & 1 == 0
            && csize >= MIN_LEN
            && usize > 0
            && usize <= csize.saturating_mul(INFLATE_MAX)
        {
            members.push((data, csize, usize));
        }
        pos = end;
        if descriptor {
            let mut sig = [0u8; 4];
            let has_sig = src.read_exact_at(pos, &mut sig).is_ok() && &sig == b"PK\x07\x08";
            let short = 12 + if has_sig { 4 } else { 0 };
            let long = short + 8;
            // A ZIP64 descriptor has 8-byte sizes; take the length after which a header follows.
            let next_ok = |at: u64| {
                let mut s = [0u8; 4];
                src.read_exact_at(at, &mut s).is_ok()
                    && (&s == b"PK\x03\x04" || &s == b"PK\x01\x02")
            };
            pos +=
                if zip64 || (!next_ok(pos + short) && next_ok(pos + long)) { long } else { short };
        }
    }
    members
}

/// ZIP units: runs of members, cut at `ZIP_GROUP_MAX`, at large gaps and where the memory
/// estimate would pass `max_unit_mem`. A member that does not fit alone is left to the generic
/// lane.
fn plan_zip(src: &dyn ReadAt, max_unit_mem: u64, effort: Effort) -> Vec<Unit> {
    let enc_mem =
        |len, plain, plain_max, deflate_max| enc_mem(Kind::Zip, len, plain, plain_max, deflate_max);
    // In Fast, avoid thousands of small XML streams and keep expansion and gaps
    // bounded. This limits work spent coding literal bytes between selected members.
    let fast = effort == Effort::Fast;
    let gap = if fast { 4 << 10 } else { GAP_MAX };
    let fits_alone = |&(_, c, u): &Member| {
        let selected = !fast || ((32 << 10..=256 << 10).contains(&c) && u <= (2 << 20).min(10 * c));
        selected && c <= UNIT_MAX && enc_mem(c, u, u, c) <= max_unit_mem
    };
    let members: Vec<Member> = zip_members(src).into_iter().filter(fits_alone).collect();
    let mut units = Vec::new();
    let mut group: Vec<Member> = Vec::new();
    let close = |group: &mut Vec<Member>, units: &mut Vec<Unit>| {
        if let (Some(first), Some(last)) = (group.first(), group.last()) {
            let start = first.0;
            let len = last.0 + last.1 - start;
            let plain: u64 = group.iter().map(|m| m.2).sum();
            let plain_max = group.iter().map(|m| m.2).max().unwrap_or(0);
            let deflate_max = group.iter().map(|m| m.1).max().unwrap_or(0);
            let streams = group.iter().map(|m| (m.0 - start, m.1, m.2)).collect();
            let mem = enc_mem(len, plain, plain_max, deflate_max);
            let room = analyse_mem(Kind::Zip, plain_max, deflate_max);
            units.push(unit(start, len, mem, Kind::Zip, streams, plain, room));
        }
        group.clear();
    };
    // Running totals of the open group (plain bytes, largest plain and Deflate length), so a ZIP
    // of many small members plans in linear time.
    let (mut plain, mut plain_max, mut deflate_max) = (0u64, 0u64, 0u64);
    for m in members {
        if let (Some(first), Some(last)) = (group.first(), group.last()) {
            let len = m.0 + m.1 - first.0;
            if m.0 - (last.0 + last.1) > gap
                || (fast && plain + m.2 > 4 << 20)
                || len > ZIP_GROUP_MAX
                || enc_mem(len, plain + m.2, plain_max.max(m.2), deflate_max.max(m.1))
                    > max_unit_mem
            {
                close(&mut group, &mut units);
                (plain, plain_max, deflate_max) = (0, 0, 0);
            }
        }
        group.push(m);
        plain += m.2;
        plain_max = plain_max.max(m.2);
        deflate_max = deflate_max.max(m.1);
    }
    close(&mut group, &mut units);
    units
}

// ---------------------------------------------------------------------------------------- encode

/// Collects parts: headers in one buffer, bodies in another, so the pack is never copied whole.
struct Builder<'a> {
    raw: &'a [u8],
    verify_streams: bool,
    /// Start of the pending literal run.
    pos: usize,
    /// Allocated once at `heads_room`; `room_for` keeps every header inside it.
    heads: Vec<u8>,
    bodies: Vec<u8>,
    parts: u64,
    streams: u64,
    budget: u64,
    /// The unit's `analyse_room`.
    room: u64,
    recreate_max: u64,
}

/// Most header bytes of a LITERAL part, of a DEFLATE part, of a DEFLATE_CHUNKED part without its
/// pieces, and of one piece.
const LITERAL_HEAD: usize = 11;
const DEFLATE_HEAD: usize = 31;
const CHUNKED_HEAD: usize = 43;
const PIECE_HEAD: usize = 14;

impl<'a> Builder<'a> {
    fn new(raw: &'a [u8], budget: u64, room: u64, verify_streams: bool) -> Self {
        Builder {
            raw,
            verify_streams,
            pos: 0,
            heads: Vec::with_capacity(heads_room(raw.len() as u64) as usize),
            bodies: Vec::new(),
            parts: 0,
            streams: 0,
            budget,
            room,
            recreate_max: 0,
        }
    }

    /// True when a stream part with `head` header bytes still fits, together with the literal
    /// run before it and the one that ends the unit.
    fn room_for(&self, head: usize) -> bool {
        self.heads.len() + head + 2 * LITERAL_HEAD <= self.heads.capacity()
    }

    fn literal_to(&mut self, end: usize) {
        if end > self.pos {
            self.heads.push(LITERAL);
            varint::put(&mut self.heads, (end - self.pos) as u64);
            self.bodies.extend_from_slice(&self.raw[self.pos..end]);
            self.parts += 1;
            self.pos = end;
        }
    }

    /// Runs preflate on `data` (a raw Deflate stream, possibly followed by other bytes) within
    /// `limit` plain bytes. Returns the stream length, the corrections and the plain text when
    /// the stream is worth a part.
    fn analyse(&self, data: &[u8], limit: u64) -> Option<(usize, Vec<u8>, preflate_rs::PlainText)> {
        let limit = limit.min(self.budget);
        if limit == 0 {
            return None;
        }
        // The estimate holds `room` for the analysis. A stream that needs more is taken up to
        // the last whole block that fits.
        let s = survey(data, limit, self.room)?;
        let cfg = PreflateConfig {
            // The archive verifier recreates the same streams from the stored blob
            // and checks the entire original extent against its hash before publish.
            verify_compression: self.verify_streams,
            plain_text_limit: usize::try_from(limit).ok()?,
            max_correction_entries: corrections_cap(self.room, analyse_need(&s)),
            ..PreflateConfig::default()
        };
        // preflate is given the whole blocks the survey took and nothing after them, so it
        // parses no more than the count above holds, whatever it would accept beyond them.
        let (r, plain) = preflate_whole_deflate_stream(&data[..s.span], &cfg).ok()?;
        let used = r.compressed_size;
        // The count is only right for the part preflate took; a stream on which the two
        // disagree is left literal.
        if (used, plain.text().len() as u64) != (s.deflate, s.plain) {
            return None;
        }
        if used == 0 || (r.corrections.len() as u64) * CORR_DIV > used as u64 {
            return None;
        }
        Some((used, r.corrections, plain))
    }

    fn note_stream(&mut self, plain: u64, deflate: u64) {
        self.budget -= plain.min(self.budget);
        self.streams += 1;
        self.parts += 1;
        self.recreate_max = self.recreate_max.max(recreate_mem(plain, deflate));
    }

    /// A DEFLATE part for the stream at `start`, at most `max_len` bytes long. Returns its length.
    fn deflate(&mut self, start: usize, max_len: usize, limit: u64) -> Option<usize> {
        if start < self.pos || !self.room_for(DEFLATE_HEAD) {
            return None;
        }
        let end = start.checked_add(max_len)?.min(self.raw.len());
        let (used, corr, plain) = self.analyse(&self.raw[start..end], limit)?;
        let text = plain.text();
        self.literal_to(start);
        self.heads.push(DEFLATE);
        varint::put(&mut self.heads, used as u64);
        varint::put(&mut self.heads, text.len() as u64);
        varint::put(&mut self.heads, corr.len() as u64);
        self.bodies.extend_from_slice(&corr);
        self.bodies.extend_from_slice(text);
        self.note_stream(text.len() as u64, used as u64);
        self.pos = start + used;
        Some(used)
    }

    /// A DEFLATE_CHUNKED part for a PNG `IDAT` run from `start` to `end`; `pieces` are the
    /// (payload offset, payload length, CRC) of its chunks.
    fn chunked(&mut self, start: usize, end: usize, pieces: &[(usize, usize, u32)]) -> Option<()> {
        if !self.room_for(CHUNKED_HEAD + PIECE_HEAD * pieces.len()) {
            return None;
        }
        let mut z = Vec::with_capacity(pieces.iter().map(|p| p.1).sum());
        for &(off, len, _) in pieces {
            z.extend_from_slice(&self.raw[off..off + len]);
        }
        let [cmf, flg, ..] = z[..] else { return None };
        if cmf & 0x0F != 8 || flg & 0x20 != 0 || (u16::from(cmf) * 256 + u16::from(flg)) % 31 != 0 {
            return None;
        }
        let (used, corr, plain) = self.analyse(&z[2..], self.budget)?;
        let tail = &z[2 + used..];
        if tail.len() > 255 {
            return None;
        }
        let text = plain.text();
        self.literal_to(start);
        self.heads.push(CHUNKED);
        varint::put(&mut self.heads, used as u64);
        varint::put(&mut self.heads, text.len() as u64);
        varint::put(&mut self.heads, corr.len() as u64);
        self.heads.push(2);
        self.heads.push(tail.len() as u8);
        varint::put(&mut self.heads, pieces.len() as u64);
        for &(_, len, crc) in pieces {
            varint::put(&mut self.heads, len as u64);
            self.heads.extend_from_slice(&crc.to_le_bytes());
        }
        self.bodies.extend_from_slice(&z[..2]);
        self.bodies.extend_from_slice(tail);
        self.bodies.extend_from_slice(&corr);
        self.bodies.extend_from_slice(text);
        // The rebuilt zlib stream is assembled next to the recreated Deflate bytes.
        self.note_stream(text.len() as u64, (used + z.len()) as u64);
        self.pos = end;
        Some(())
    }
}

fn zip_streams(b: &mut Builder, streams: &[(u64, u64, u64)]) {
    for &(off, len, plain) in streams {
        let _ = b.deflate(off as usize, len as usize, plain);
    }
}

/// Length of a gzip member header at the start of `b`.
fn gzip_header_len(b: &[u8]) -> Option<usize> {
    if !b.starts_with(&[0x1F, 0x8B, 0x08]) || b.get(3)? & 0xE0 != 0 {
        return None;
    }
    let flags = b[3];
    let mut pos = 10;
    if flags & 4 != 0 {
        pos += 2 + usize::from(u16le(b, 10)?);
    }
    for bit in [8, 16] {
        if flags & bit != 0 {
            pos += b.get(pos..)?.iter().position(|&c| c == 0)? + 1;
        }
    }
    if flags & 2 != 0 {
        pos += 2;
    }
    (pos <= b.len()).then_some(pos)
}

fn gzip_streams(b: &mut Builder) {
    let raw = b.raw;
    let mut pos = 0;
    while let Some(h) = gzip_header_len(&raw[pos..]) {
        let start = pos + h;
        let Some(used) = b.deflate(start, raw.len() - start, u64::MAX) else {
            break;
        };
        pos = start + used + 8;
        if pos >= raw.len() {
            break;
        }
    }
}

fn zlib_header(b: &[u8]) -> bool {
    matches!(b, [cmf, flg, ..] if cmf & 0x0F == 8 && cmf >> 4 <= 7 && flg & 0x20 == 0
        && (u16::from(*cmf) * 256 + u16::from(*flg)) % 31 == 0)
}

fn pdf_streams(b: &mut Builder) {
    visit_pdf(b.raw, |start| b.deflate(start, b.raw.len() - start, u64::MAX));
}

fn visit_pdf(raw: &[u8], mut visit: impl FnMut(usize) -> Option<usize>) {
    let mut pos = 0;
    while let Some(i) = raw[pos..].windows(6).position(|w| w == b"stream") {
        let at = pos + i + 6;
        let start = if raw[at..].starts_with(b"\r\n") {
            at + 2
        } else if raw[at..].starts_with(b"\n") {
            at + 1
        } else {
            pos = at;
            continue;
        };
        if zlib_header(&raw[start..])
            && let Some(used) = visit(start + 2)
        {
            pos = start + 2 + used;
            continue;
        }
        pos = at;
    }
}

/// The first run of consecutive `IDAT` chunks.
fn png_stream(b: &mut Builder) {
    let raw = b.raw;
    let mut pos = 8;
    let mut pieces = Vec::new();
    let mut start = 0;
    while let Some(len) = u32be(raw, pos) {
        let len = len as usize;
        let Some(end) = pos.checked_add(12 + len).filter(|&e| e <= raw.len()) else {
            break;
        };
        if &raw[pos + 4..pos + 8] == b"IDAT" {
            if pieces.is_empty() {
                start = pos;
            }
            // More pieces than the header room holds: `chunked` would decline them anyway.
            if !b.room_for(CHUNKED_HEAD + PIECE_HEAD * pieces.len()) {
                return;
            }
            pieces.push((pos + 8, len, u32be(raw, pos + 8 + len).unwrap_or(0)));
        } else if !pieces.is_empty() {
            break;
        }
        pos = end;
    }
    if !pieces.is_empty() {
        let end = pieces.last().map(|p| p.0 + p.1 + 4).unwrap_or(start);
        let _ = b.chunked(start, end, &pieces);
    }
}

// ---------------------------------------------------------------------------------------- survey

/// What a raw Deflate stream holds, counted by walking its codes without inflating it.
#[derive(Clone, Copy)]
struct Survey {
    /// Length and inflated length of the whole blocks: the part of the stream preflate takes.
    deflate: usize,
    plain: u64,
    /// Bytes of the whole blocks, a started byte included: all that preflate is given.
    span: usize,
    /// Tokens (literals and matches), stored bytes, blocks, code table entries (the code-length
    /// code's lengths and the code-length symbols of each dynamic block) and the code lengths
    /// the dynamic blocks declare, of the whole blocks only.
    tokens: u64,
    stored: u64,
    blocks: u64,
    entries: u64,
    lengths: u64,
}

/// Bit reader, least significant bit first.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
}

impl Bits<'_> {
    /// Tops up to at least 56 bits while the input lasts: enough for one token (15 + 5 + 15 +
    /// 13 bits) or for any header field.
    fn fill(&mut self) {
        while self.n <= 56
            && let Some(&b) = self.data.get(self.pos)
        {
            self.acc |= u64::from(b) << self.n;
            self.pos += 1;
            self.n += 8;
        }
    }

    /// Drops `k` bits; None past the end of the input.
    fn skip(&mut self, k: u32) -> Option<()> {
        if k > self.n {
            return None;
        }
        self.acc >>= k;
        self.n -= k;
        Some(())
    }

    /// The next `k` bits (at most 16).
    fn take(&mut self, k: u32) -> Option<u32> {
        let v = (self.acc & ((1 << k) - 1)) as u32;
        self.skip(k)?;
        Some(v)
    }

    /// Bytes read so far, a started byte counted whole.
    fn used(&self) -> usize {
        self.pos - (self.n / 8) as usize
    }

    /// Skips `len` whole bytes from a byte boundary.
    fn skip_bytes(&mut self, len: usize) -> Option<()> {
        self.pos = self.used().checked_add(len)?;
        (self.acc, self.n) = (0, 0);
        (self.pos <= self.data.len()).then_some(())
    }
}

/// Codes up to this long are read from a table, longer ones bit by bit.
const ROOT: usize = 10;

/// A canonical Huffman code: the number of codes of each length, the symbols in code order, and
/// a table over the next `ROOT` bits for the short codes (symbol << 4 | length, 0 for none).
struct Code {
    count: [u16; 16],
    symbol: [u16; 288],
    map: [u16; 1 << ROOT],
}

impl Code {
    fn new() -> Self {
        Code { count: [0; 16], symbol: [0; 288], map: [0; 1 << ROOT] }
    }

    /// Builds the code from its lengths (at most 288 of them, each under 16). None when they
    /// name more codes than fit: a stream that passes can then be read in one way only, the
    /// way preflate reads it.
    fn set(&mut self, lens: &[u8]) -> Option<()> {
        self.count = [0; 16];
        for &l in lens {
            self.count[usize::from(l)] += 1;
        }
        self.count[0] = 0;
        let mut left = 1i32;
        let mut offs = [0u16; 17];
        for l in 1..16 {
            left = left * 2 - i32::from(self.count[l]);
            if left < 0 {
                return None;
            }
            offs[l + 1] = offs[l] + self.count[l];
        }
        for (sym, &l) in lens.iter().enumerate() {
            if l != 0 {
                self.symbol[usize::from(offs[usize::from(l)])] = sym as u16;
                offs[usize::from(l)] += 1;
            }
        }
        self.map = [0; 1 << ROOT];
        let (mut code, mut index) = (0usize, 0usize);
        for l in 1..=ROOT {
            for i in 0..usize::from(self.count[l]) {
                let first = ((code + i) as u16).reverse_bits() >> (16 - l);
                for slot in (usize::from(first)..1 << ROOT).step_by(1 << l) {
                    self.map[slot] = self.symbol[index + i] << 4 | l as u16;
                }
            }
            index += usize::from(self.count[l]);
            code = (code + usize::from(self.count[l])) << 1;
        }
        Some(())
    }

    /// Reads one symbol. None when no code matches or the input ends inside one.
    fn read(&self, r: &mut Bits) -> Option<u16> {
        let e = self.map[(r.acc & ((1 << ROOT) - 1)) as usize];
        if e != 0 {
            r.skip(u32::from(e & 15))?;
            return Some(e >> 4);
        }
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for l in 1..16 {
            code |= (r.acc >> (l - 1) & 1) as i32;
            let count = i32::from(self.count[l]);
            if code - count < first {
                r.skip(l as u32)?;
                return Some(self.symbol[(index + code - first) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

/// Match lengths of the symbols 257 to 285 and their extra bits; extra bits of the distance
/// symbols 0 to 29.
const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] =
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
/// The order in which a dynamic block stores the lengths of its code-length code.
const CLEN_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// Reads the two codes of a dynamic block, adding to `entries` each length of the code-length
/// code and each code-length symbol it reads, and to `lengths` the code lengths it declares.
fn dynamic_codes(
    r: &mut Bits,
    lit: &mut Code,
    dist: &mut Code,
    entries: &mut u64,
    lengths: &mut u64,
) -> Option<()> {
    r.fill();
    let nlit = r.take(5)? as usize + 257;
    let ndist = r.take(5)? as usize + 1;
    let nclen = r.take(4)? as usize + 4;
    if nlit > 286 || ndist > 30 {
        return None;
    }
    *lengths += (nlit + ndist) as u64;
    let mut clen = [0u8; 19];
    for &i in &CLEN_ORDER[..nclen] {
        r.fill();
        clen[i] = r.take(3)? as u8;
        *entries += 1;
    }
    // `lit` serves as the code-length code until the lengths are read.
    lit.set(&clen)?;
    let mut all = [0u8; 286 + 30];
    let lens = &mut all[..nlit + ndist];
    let mut i = 0;
    while i < lens.len() {
        r.fill();
        let (run, value) = match lit.read(r)? {
            l @ 0..=15 => (1, l as u8),
            16 => (3 + r.take(2)? as usize, *lens.get(i.checked_sub(1)?)?),
            17 => (3 + r.take(3)? as usize, 0),
            _ => (11 + r.take(7)? as usize, 0),
        };
        lens.get_mut(i..i + run)?.fill(value);
        i += run;
        *entries += 1;
    }
    // A block without an end-of-block code never ends.
    if lens[256] == 0 {
        return None;
    }
    lit.set(&lens[..nlit])?;
    dist.set(&lens[nlit..])
}

/// Walks the Deflate stream at the start of `data` the way preflate parses it: block by block
/// until the last one, and no further than the last whole block when a Huffman block passes
/// `plain_max` inflated bytes, the input ends or a block does not parse. It also stops before
/// the block with which analysing the stream would need more than `room` (`analyse_need`),
/// which preflate knows nothing of. It counts only the blocks it takes: one cut short, refused
/// or left out for the room adds nothing. None when not even the first block is taken.
fn survey(data: &[u8], plain_max: u64, room: u64) -> Option<Survey> {
    let mut r = Bits { data, pos: 0, acc: 0, n: 0 };
    let mut s = Survey {
        deflate: 0,
        plain: 0,
        span: 0,
        tokens: 0,
        stored: 0,
        blocks: 0,
        entries: 0,
        lengths: 0,
    };
    let (mut lit, mut dist) = (Code::new(), Code::new());
    loop {
        // Each block is walked on a copy of the counts, which is kept once the block is whole.
        let mut next = s;
        let Some(last) = survey_block(&mut r, &mut next, &mut lit, &mut dist, plain_max) else {
            break;
        };
        // A part that ends inside a byte leaves that byte out.
        next.deflate = r.used() - usize::from(!last && !r.n.is_multiple_of(8));
        next.span = r.used();
        if analyse_need(&next) > room {
            break;
        }
        s = next;
        if last {
            return Some(s);
        }
    }
    (s.deflate > 0).then_some(s)
}

/// Walks one block and adds what it holds to `s`. Returns whether it was the last block; None
/// when it is cut short or does not parse.
fn survey_block(
    r: &mut Bits,
    s: &mut Survey,
    lit: &mut Code,
    dist: &mut Code,
    plain_max: u64,
) -> Option<bool> {
    r.fill();
    let last = r.take(1)? == 1;
    let btype = r.take(2)?;
    s.blocks += 1;
    match btype {
        0 => {
            r.skip(r.n % 8)?;
            r.fill();
            let len = r.take(16)?;
            if len ^ r.take(16)? != 0xFFFF {
                return None;
            }
            r.skip_bytes(len as usize)?;
            s.stored += u64::from(len);
            s.plain += u64::from(len);
        }
        mode @ (1 | 2) => {
            if mode == 1 {
                let mut fixed = [8u8; 288];
                fixed[144..256].fill(9);
                fixed[256..280].fill(7);
                lit.set(&fixed)?;
                dist.set(&[5; 30])?;
            } else {
                dynamic_codes(r, lit, dist, &mut s.entries, &mut s.lengths)?;
            }
            loop {
                if s.plain > plain_max {
                    return None;
                }
                r.fill();
                match lit.read(r)? {
                    0..=255 => s.plain += 1,
                    256 => break,
                    sym @ 257..=285 => {
                        let i = usize::from(sym - 257);
                        let extra = r.take(u32::from(LEN_EXTRA[i]))?;
                        let d = usize::from(dist.read(r)?);
                        r.skip(u32::from(*DIST_EXTRA.get(d)?))?;
                        s.plain += u64::from(LEN_BASE[i]) + u64::from(extra);
                    }
                    _ => return None,
                }
                s.tokens += 1;
            }
        }
        _ => return None,
    }
    Some(last)
}

/// A unit's pack before its body is coded: the part count, the part headers, the part bodies.
struct Pack {
    kind: Kind,
    count: Vec<u8>,
    heads: Vec<u8>,
    bodies: Vec<u8>,
    recreate_max: u64,
}

impl Pack {
    fn parts(&self) -> [&[u8]; 3] {
        [&self.count, &self.heads, &self.bodies]
    }

    fn len(&self) -> u64 {
        (self.count.len() + self.heads.len() + self.bodies.len()) as u64
    }
}

/// Finds the unit's streams and builds its pack; None when no stream is worth a part.
fn build_pack(unit: &Unit, raw: &[u8], verified_later: bool) -> Option<Pack> {
    let hint = unit.hint.deflate.as_ref()?;
    let mut b = Builder::new(raw, hint.plain_budget, hint.analyse_room, !verified_later);
    match hint.kind {
        Kind::Zip => {
            // A ZIP states every plain length, so the bodies get their whole room at once
            // (`plan` counted exactly this); growing by doubling through many members would
            // hold up to three times the pack for a moment.
            let room = usize::try_from(hint.plain_budget).ok()?.checked_add(raw.len())?;
            b.bodies.try_reserve_exact(room).ok()?;
            zip_streams(&mut b, &hint.streams)
        }
        Kind::Png => png_stream(&mut b),
        Kind::Gzip => gzip_streams(&mut b),
        Kind::Pdf => pdf_streams(&mut b),
    }
    if b.streams == 0 {
        return None;
    }
    b.literal_to(raw.len());
    // The other kinds learn their plain lengths as they go and may hold up to as much spare
    // room again as the pack; the coders run with the pack alive, and the estimate counts it
    // once.
    if hint.kind != Kind::Zip {
        b.bodies.shrink_to_fit();
    }
    let mut count = Vec::with_capacity(10);
    varint::put(&mut count, b.parts);
    Some(Pack {
        kind: hint.kind,
        count,
        heads: b.heads,
        bodies: b.bodies,
        recreate_max: b.recreate_max,
    })
}

/// Codes the pack into a blob. PPMd is the faster coder, so it runs first; LZMA2 then only has
/// to match its length and stops as soon as it cannot (a tie goes to LZMA2), which picks the
/// same body as coding both in full. The route's place on the speed ladder says how LZMA2 runs,
/// or that it does not.
fn code_pack(pack: &Pack, raw: &[u8], effort: Effort) -> Option<Encoded> {
    let pack_len = pack.len();
    let parts = pack.parts();
    let (lz, pm) = (lzma_log2(pack_len), ppmd_log2(pack.kind, pack_len));
    let coders = if effort == Effort::Fast { Coders::PpmdOnly } else { pack.kind.coders() };
    let head = |codec: u8, param: u8| {
        let mut h = vec![PACK_VERSION, codec, param];
        varint::put(&mut h, pack_len);
        h
    };
    let cap = pay_cap(raw.len());
    let ppmd = ppmd_encode(&parts, PPMD_ORDER, pm, &head(CODEC_PPMD, pm), cap);
    let lz_cap = ppmd.as_ref().map_or(cap, Vec::len);
    let fast = coders == Coders::FastWhenLarge && pack_len > FAST_OVER;
    let lzma = if coders == Coders::PpmdOnly {
        None
    } else {
        lzma2_encode(&parts, pack_lzma(lz, fast), &head(CODEC_LZMA2, lz), lz_cap)
    };
    let (codec, param, mut blob) = match (lzma, ppmd) {
        (Some(l), _) => (CODEC_LZMA2, lz, l),
        (None, Some(p)) => (CODEC_PPMD, pm, p),
        (None, None) => return None,
    };
    // The blob was written into room for the largest one that pays.
    blob.shrink_to_fit();
    // Streams that inflate more than 16-fold are redundant enough for LZMA2 of the raw bytes to
    // win at times (blank screenshots). Trying it costs little next to coding the pack; when it
    // is smaller, the generic lane takes the unit.
    if effort == Effort::Full
        && pack_len > RAW_TRIAL_OVER * raw.len() as u64
        && lzma2_encode(&[raw], preset6(lzma_log2(raw.len() as u64)), &[], blob.len() - 1).is_some()
    {
        return None;
    }
    let dec_mem = dec_mem(
        blob.len() as u64,
        pack_len,
        body_dec_mem(codec, param),
        raw.len() as u64,
        pack.recreate_max,
    );
    Some(Encoded { blob, dec_mem })
}

/// A v1 pack with one LITERAL part. Write its headers and the original bytes straight
/// to LZMA2 so no second copy of the image or inflated pixel buffer is needed.
fn literal_pack(raw: &[u8]) -> Option<Encoded> {
    let mut head = vec![1, LITERAL];
    varint::put(&mut head, raw.len() as u64);
    let pack_len = (head.len() + raw.len()) as u64;
    let dict = lzma_log2(pack_len);
    let mut prefix = vec![PACK_VERSION, CODEC_LZMA2, dict];
    varint::put(&mut prefix, pack_len);
    let blob = lzma2_encode(&[&head, raw], pack_lzma(dict, true), &prefix, pay_cap(raw.len()))?;
    let body = body_dec_mem(CODEC_LZMA2, dict);
    let dec_mem = dec_mem(blob.len() as u64, pack_len, body, raw.len() as u64, 0);
    Some(Encoded { blob, dec_mem })
}

pub(crate) fn encode(
    unit: &Unit,
    raw: &[u8],
    effort: Effort,
    verified_later: bool,
) -> Option<Encoded> {
    if unit.hint.deflate.as_ref()?.plain_budget == 0 {
        return literal_pack(raw);
    }
    code_pack(&build_pack(unit, raw, verified_later)?, raw, effort)
}

// ---------------------------------------------------------------------------------------- decode

/// One part header, read in place. The decoder never stores a list of parts or pieces, so no
/// count in a pack can make it allocate.
enum Part {
    Literal(usize),
    Deflate {
        deflate: usize,
        plain: usize,
        corr: usize,
    },
    Chunked {
        deflate: usize,
        plain: usize,
        corr: usize,
        head: usize,
        tail: usize,
        /// Number of pieces and where their (payload_len, crc) list starts in the pack.
        count: usize,
        pieces_at: usize,
    },
}

impl Part {
    /// Body bytes it takes from the pack, bytes it rebuilds, and the memory its recreation needs.
    fn sizes(&self) -> (u64, u64, u64) {
        match *self {
            Part::Literal(len) => (len as u64, len as u64, 0),
            Part::Deflate { deflate, plain, corr } => {
                ((plain + corr) as u64, deflate as u64, recreate_mem(plain as u64, deflate as u64))
            }
            Part::Chunked { deflate, plain, corr, head, tail, count, .. } => {
                let stream = (head + deflate + tail) as u64;
                (
                    (head + tail + plain + corr) as u64,
                    stream + 12 * count as u64,
                    recreate_mem(plain as u64, deflate as u64 + stream),
                )
            }
        }
    }
}

fn get(buf: &[u8], pos: &mut usize) -> Result<u64, TypedError> {
    varint::get(buf, pos).map_err(|_| TypedError::Corrupt("bad varint in pack"))
}

/// A varint length in `min..=max`.
fn get_len(buf: &[u8], pos: &mut usize, min: u64, max: u64) -> Result<usize, TypedError> {
    let v = get(buf, pos)?;
    if v < min || v > max {
        return Err(TypedError::Corrupt("pack length field out of range"));
    }
    Ok(v as usize)
}

fn byte(buf: &[u8], pos: &mut usize) -> Result<u8, TypedError> {
    let b = *buf.get(*pos).ok_or(TypedError::Corrupt("pack header runs short"))?;
    *pos += 1;
    Ok(b)
}

/// One CHUNKED piece: payload length and CRC.
fn piece(pack: &[u8], pos: &mut usize, raw_len: u64) -> Result<(usize, u32), TypedError> {
    let len = get_len(pack, pos, 0, raw_len)?;
    let crc = u32le(pack, *pos).ok_or(TypedError::Corrupt("pack header runs short"))?;
    *pos += 4;
    Ok((len, crc))
}

/// Reads the part header at `pos`. Every part rebuilds at least one byte, and every length is
/// bounded by `raw_len` or the pack size, so the caller's running totals stay meaningful.
fn read_part(pack: &[u8], pos: &mut usize, raw_len: u64) -> Result<Part, TypedError> {
    let cap = pack.len() as u64;
    let kind = byte(pack, pos)?;
    if kind == LITERAL {
        return Ok(Part::Literal(get_len(pack, pos, 1, raw_len.min(cap))?));
    }
    if kind != DEFLATE && kind != CHUNKED {
        return Err(TypedError::Corrupt("unknown part kind"));
    }
    let deflate = get_len(pack, pos, 1, raw_len)?;
    let plain = get_len(pack, pos, 0, cap)?;
    let corr = get_len(pack, pos, 1, cap)?;
    if kind == DEFLATE {
        return Ok(Part::Deflate { deflate, plain, corr });
    }
    let head = usize::from(byte(pack, pos)?);
    let tail = usize::from(byte(pack, pos)?);
    let count = get_len(pack, pos, 1, raw_len / 12)?;
    let pieces_at = *pos;
    let mut payload = 0u64;
    for _ in 0..count {
        payload += piece(pack, pos, raw_len)?.0 as u64;
        if payload > raw_len {
            return Err(TypedError::Corrupt("IDAT lengths do not add up"));
        }
    }
    if payload != (head + deflate + tail) as u64 {
        return Err(TypedError::Corrupt("IDAT lengths do not add up"));
    }
    Ok(Part::Chunked { deflate, plain, corr, head, tail, count, pieces_at })
}

/// Checks every part header without storing any: the parts must rebuild exactly `raw_len` bytes
/// and their bodies fill the rest of the pack exactly. Returns the number of parts, where the
/// headers start, where the bodies start and the largest recreation memory. Allocates nothing.
pub(crate) fn check_parts(
    pack: &[u8],
    raw_len: u64,
) -> Result<(u64, usize, usize, u64), TypedError> {
    let mut pos = 0;
    let n = get(pack, &mut pos)?;
    // Each part rebuilds at least one byte.
    if n == 0 || n > raw_len {
        return Err(TypedError::Corrupt("part count out of range"));
    }
    let heads_at = pos;
    let (mut bodies, mut rebuilt, mut recreate_max) = (0u64, 0u64, 0u64);
    for _ in 0..n {
        let (body, out, mem) = read_part(pack, &mut pos, raw_len)?.sizes();
        bodies += body;
        rebuilt += out;
        recreate_max = recreate_max.max(mem);
        if rebuilt > raw_len || bodies > pack.len() as u64 {
            return Err(TypedError::Corrupt("parts rebuild more than raw_len"));
        }
    }
    if rebuilt != raw_len || bodies != (pack.len() - pos) as u64 {
        return Err(TypedError::Corrupt("pack sizes do not add up"));
    }
    Ok((n, heads_at, pos, recreate_max))
}

fn take_bytes<'p>(pack: &'p [u8], at: &mut usize, n: usize) -> &'p [u8] {
    let s = &pack[*at..*at + n];
    *at += n;
    s
}

/// Rebuilds one Deflate stream of exactly `deflate` bytes. The bounded call of the vendored
/// preflate-rs (docs/plan/CONTRACTS.md 2 and 4.2) stops as soon as its output passes that length
/// and keeps no recreated blocks, so corrections from a hostile archive can neither loop nor
/// allocate past the estimate.
fn recreate(plain: &[u8], corr: &[u8], deflate: usize) -> Result<Vec<u8>, TypedError> {
    let d = recreate_whole_deflate_stream_bounded(plain, corr, deflate)
        .map_err(|_| TypedError::Corrupt("preflate cannot recreate the stream"))?;
    if d.len() != deflate {
        return Err(TypedError::Corrupt("recreated stream has the wrong length"));
    }
    Ok(d)
}

pub(crate) fn decode(
    blob: &[u8],
    raw_len: u64,
    mem_limit: u64,
    out: &mut Vec<u8>,
) -> Result<(), TypedError> {
    let [version, codec, param, ..] = *blob else {
        return Err(TypedError::Corrupt("pack header runs short"));
    };
    if version != PACK_VERSION {
        return Err(TypedError::Corrupt("unknown pack version"));
    }
    let mut pos = 3;
    let pack_len = get(blob, &mut pos)?;
    let body = &blob[pos..];
    let ok = match codec {
        CODEC_STORE => param == 0 && pack_len == body.len() as u64,
        CODEC_LZMA2 => (12..=26).contains(&param),
        CODEC_PPMD => (20..=26).contains(&param),
        _ => false,
    };
    if !ok {
        return Err(TypedError::Corrupt("unknown body codec or parameter"));
    }
    let blob_len = blob.len() as u64;
    let body_mem = body_dec_mem(codec, param);
    if pack_len > mem_limit || blob_len + pack_len + body_mem + SLACK > mem_limit {
        return Err(TypedError::Limit("pack needs more than mem_limit"));
    }
    let mut pack = Vec::with_capacity(pack_len as usize);
    match codec {
        CODEC_LZMA2 => lzma2_decode(body, param, pack_len as usize, &mut pack)?,
        CODEC_PPMD => ppmd_decode(body, PPMD_ORDER, param, pack_len as usize, &mut pack)?,
        _ => pack.extend_from_slice(body),
    }
    let (n, mut pos, mut at, recreate_max) = check_parts(&pack, raw_len)?;
    if dec_mem(blob_len, pack_len, body_mem, raw_len, recreate_max) > mem_limit {
        return Err(TypedError::Limit("a stream needs more than mem_limit to recreate"));
    }
    out.reserve_exact(raw_len as usize);
    // The headers checked above are read again in place while the parts are rebuilt.
    let mut take = |n: usize| take_bytes(&pack, &mut at, n);
    for _ in 0..n {
        match read_part(&pack, &mut pos, raw_len)? {
            Part::Literal(len) => out.extend_from_slice(take(len)),
            Part::Deflate { deflate, plain, corr } => {
                let c = take(corr);
                let p = take(plain);
                out.extend_from_slice(&recreate(p, c, deflate)?);
            }
            Part::Chunked { deflate, plain, corr, head, tail, count, mut pieces_at } => {
                let h = take(head);
                let t = take(tail);
                let c = take(corr);
                let p = take(plain);
                let mut stream = Vec::with_capacity(head + deflate + tail);
                stream.extend_from_slice(h);
                stream.extend_from_slice(&recreate(p, c, deflate)?);
                stream.extend_from_slice(t);
                let mut s = 0;
                for _ in 0..count {
                    let (len, crc) = piece(&pack, &mut pieces_at, raw_len)?;
                    out.extend_from_slice(&(len as u32).to_be_bytes());
                    out.extend_from_slice(b"IDAT");
                    out.extend_from_slice(&stream[s..s + len]);
                    out.extend_from_slice(&crc.to_be_bytes());
                    s += len;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::ops::Range;
    use std::process::{Command, Stdio};

    use super::*;
    use crate::body::{lzma2_decode, ppmd_decode};
    use crate::tests::{
        FUZZ_CASES, FUZZ_SLACK, Rng, cap_above_live, class_of, fixture, guarded, last_panic_site,
        mutate, peak_of, round_trip, round_trip_within,
    };
    use crate::{SliceSource, decode, plan_any};

    /// Deflate fixtures whose packs the pack-level tests mutate.
    const SEEDS: &[&str] = &[
        "zip_mixed.zip",
        "office.docx",
        "png_idat_split.png",
        "png_interlaced.png",
        "gz_named.gz",
        "gz_multi.gz",
        "pdf_flate.pdf",
    ];

    /// One encoded unit, opened up: its raw bytes and `dec_mem`, its pack, where the part
    /// bodies start, and the (corrections, plain) ranges preflate reads, in pack order.
    struct Seed {
        raw_len: u64,
        dec_mem: u64,
        pack: Vec<u8>,
        bodies_at: usize,
        streams: Vec<(Range<usize>, Range<usize>)>,
    }

    #[test]
    fn planning_bounds_expansion_without_trusting_gzip_trailers() {
        let cap = |data: &[u8]| plain_cap(&SliceSource(data), Kind::Gzip, data.len() as u64, 0);
        let mut single = fixture("gz_named.gz");
        let trailer = single.len() - 4;
        let plain = u64::from(u32le(&single, trailer).unwrap());
        assert_eq!(cap(&single), plain);
        single[trailer..].fill(0);
        assert_eq!(cap(&single), plain);

        let multi = fixture("gz_multi.gz");
        assert_eq!(cap(&multi), multi.len() as u64 * PLAIN_PER_RAW_MAX);
        let pdf = fixture("pdf_flate.pdf");
        let len = pdf.len() as u64;
        assert!(plain_cap(&SliceSource(&pdf), Kind::Pdf, len, 0) < len * PLAIN_PER_RAW_MAX);
    }

    /// Large files are read whole only with room for it, and then reserve what they need instead
    /// of 32 times their size.
    #[test]
    fn large_files_are_surveyed_when_there_is_room() {
        const LEN: u64 = 5 << 20;
        let plain: Vec<u8> =
            (0..LEN as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8 % 144).collect();
        let file = gzip_of(&fixed_literals(&plain));
        let len = file.len() as u64;
        assert_eq!(plan_mem(FileClass::Gzip, len, 16 << 20), 0);
        assert_eq!(plan_mem(FileClass::Gzip, len, 256 << 20), len);
        assert_eq!(plan_mem(FileClass::Gzip, 1 << 20, 256 << 20), 0);
        assert_eq!(plan_mem(FileClass::Pdf, 3 << 19, 256 << 20), 3 << 19);
        assert_eq!(plan_mem(FileClass::Zip, len, 256 << 20), 0);
        let cap = |room| plain_cap(&SliceSource(&file), Kind::Gzip, len, room);
        assert_eq!(cap(16 << 20), len * PLAIN_PER_RAW_MAX);
        // Every byte is a literal, the kind of stream that needs the most.
        assert!((2 * LEN..4 * LEN).contains(&cap(256 << 20)), "{}", cap(256 << 20));
        let units = plan_any(FileClass::Gzip, &SliceSource(&file), 1 << 30);
        assert_eq!(units.len(), 1);
        assert!(units[0].enc_mem < 256 << 20, "{}", units[0].enc_mem);
    }

    #[test]
    fn deferred_verification_preserves_deflate_blobs() {
        for &name in SEEDS {
            let data = fixture(name);
            let mut coded = false;
            for unit in plan_any(class_of(&data), &SliceSource(&data), u64::MAX) {
                let raw = &data[unit.offset as usize..(unit.offset + unit.len) as usize];
                let encode = |later| crate::encode(&unit, raw, crate::Effort::Full, later);
                let checked = encode(false);
                let (later, peak) = peak_of(|| encode(true));
                assert!(peak + unit.len <= unit.enc_mem, "{name}");
                assert_eq!(
                    checked.as_ref().map(|e| &e.blob),
                    later.as_ref().map(|e| &e.blob),
                    "{name}"
                );
                if let Some(enc) = later {
                    let mut out = Vec::new();
                    crate::decode(unit.transform, &enc.blob, unit.len, enc.dec_mem, &mut out)
                        .unwrap();
                    assert_eq!(raw, out, "{name}");
                    coded = true;
                }
            }
            assert!(coded, "{name}");
        }
    }

    fn unpack(blob: &[u8]) -> Vec<u8> {
        let (codec, param) = (blob[1], blob[2]);
        let mut pos = 3;
        let len = varint::get(blob, &mut pos).unwrap() as usize;
        let mut pack = Vec::new();
        match codec {
            CODEC_LZMA2 => lzma2_decode(&blob[pos..], param, len, &mut pack).unwrap(),
            CODEC_PPMD => ppmd_decode(&blob[pos..], PPMD_ORDER, param, len, &mut pack).unwrap(),
            _ => pack.extend_from_slice(&blob[pos..]),
        }
        pack
    }

    fn streams(pack: &[u8], raw_len: u64) -> Vec<(Range<usize>, Range<usize>)> {
        let (n, mut pos, mut at, _) = check_parts(pack, raw_len).unwrap();
        let mut out = Vec::new();
        for _ in 0..n {
            let (skip, corr, plain) = match read_part(pack, &mut pos, raw_len).unwrap() {
                Part::Literal(len) => (len, 0, 0),
                Part::Deflate { corr, plain, .. } => (0, corr, plain),
                Part::Chunked { corr, plain, head, tail, .. } => (head + tail, corr, plain),
            };
            at += skip;
            if corr > 0 {
                out.push((at..at + corr, at + corr..at + corr + plain));
                at += corr + plain;
            }
        }
        out
    }

    fn seeds() -> Vec<Seed> {
        let mut seeds = Vec::new();
        for name in SEEDS {
            let data = fixture(name);
            for unit in plan_any(class_of(&data), &SliceSource(&data), u64::MAX) {
                let raw = &data[unit.offset as usize..(unit.offset + unit.len) as usize];
                let Some(enc) = crate::encode(&unit, raw, crate::Effort::Full, false) else {
                    continue;
                };
                let pack = unpack(&enc.blob);
                let (_, _, bodies_at, _) = check_parts(&pack, unit.len).unwrap();
                seeds.push(Seed {
                    raw_len: unit.len,
                    dec_mem: enc.dec_mem,
                    streams: streams(&pack, unit.len),
                    pack,
                    bodies_at,
                });
            }
        }
        assert!(seeds.len() >= SEEDS.len());
        seeds
    }

    /// A pack as a STORE blob.
    fn store(pack: &[u8]) -> Vec<u8> {
        let mut blob = vec![PACK_VERSION, CODEC_STORE, 0];
        varint::put(&mut blob, pack.len() as u64);
        blob.extend_from_slice(pack);
        blob
    }

    /// Tries pack-body coder settings on real samples: `COMPURR_SAMPLES=<dir> cargo test
    /// --release -p compurr-typed --lib pack_coders -- --ignored --nocapture`. Builds every
    /// unit's pack once, then codes it with PPMd7 (model capped at 2^24 and at 2^26) and with
    /// each LZMA2 setting below, capped at PPMd's length as `code_pack` does. One row per
    /// setting: the bytes of the bodies it would keep, how often LZMA2 won, and the CPU seconds
    /// of this thread. With `COMPURR_UNITS` set, one row per unit as well (raw and pack bytes,
    /// build seconds, the peak of building the pack and the unit's whole estimate, PPMd bytes
    /// at 2^24 and at 2^26, then LZMA2 bytes, 0 where it lost, and seconds per setting). The
    /// numbers next to `NICE_LEN` and `DEPTH` come from here.
    #[test]
    #[ignore]
    fn pack_coders() {
        use crate::tests::cpu_seconds;
        let Ok(dir) = std::env::var("COMPURR_SAMPLES") else {
            return;
        };
        let settings: [(&str, EncodeMode, u32, i32); 5] = [
            ("normal nice 32 depth 8", EncodeMode::Normal, 32, 8),
            ("normal nice 64 depth 4", EncodeMode::Normal, 64, 4),
            ("normal nice 64 depth 8", EncodeMode::Normal, 64, 8),
            ("normal nice 128 depth 8", EncodeMode::Normal, 128, 8),
            ("fast nice 273 depth 24", EncodeMode::Fast, 273, 24),
        ];
        let per_unit = std::env::var_os("COMPURR_UNITS").is_some();
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        let (mut raw_len, mut pack_len, mut units, mut build_cpu) = (0u64, 0u64, 0u64, 0f64);
        // PPMd alone at 2^24 and 2^26: bytes and CPU seconds.
        let (mut ppmd24, mut ppmd26) = ((0u64, 0f64), (0u64, 0f64));
        // Per setting: bytes kept, CPU seconds, LZMA2 wins, bytes kept when packs over 8 MiB
        // take PPMd alone.
        let mut rows = [(0u64, 0f64, 0u64); 5];
        let timed = |f: &mut dyn FnMut() -> Option<Vec<u8>>| {
            let t = cpu_seconds();
            let len = f().map(|b| b.len() as u64);
            (len, cpu_seconds() - t)
        };
        for path in files {
            let data = std::fs::read(&path).unwrap();
            for unit in plan_any(class_of(&data), &SliceSource(&data), u64::MAX) {
                let raw = &data[unit.offset as usize..(unit.offset + unit.len) as usize];
                let t = cpu_seconds();
                let (pack, build_peak) = peak_of(|| build_pack(&unit, raw, false));
                let build_s = cpu_seconds() - t;
                build_cpu += build_s;
                let Some(pack) = pack else { continue };
                let (parts, len, cap) = (pack.parts(), pack.len(), pay_cap(raw.len()));
                let (p24, s) = timed(&mut || {
                    ppmd_encode(&parts, PPMD_ORDER, ppmd_log2(Kind::Zip, len), &[], cap)
                });
                let Some(p24) = p24 else { continue };
                ppmd24 = (ppmd24.0 + p24, ppmd24.1 + s);
                let log2 = log2_for(len.saturating_mul(8), 20, 26);
                let (p26, s) = if log2 > 24 {
                    timed(&mut || ppmd_encode(&parts, PPMD_ORDER, log2, &[], cap))
                } else {
                    (Some(p24), s)
                };
                let p26 = p26.unwrap_or(p24);
                ppmd26 = (ppmd26.0 + p26, ppmd26.1 + s);
                raw_len += raw.len() as u64;
                pack_len += len;
                units += 1;
                let mut line = format!(
                    "unit\t{}\t{len}\t{build_s:.3}\t{}\t{}\t{p24}\t{p26}",
                    raw.len(),
                    build_peak + raw.len() as u64,
                    unit.enc_mem
                );
                for (row, &(_, mode, nice, depth)) in rows.iter_mut().zip(&settings) {
                    let mut opts = pack_lzma(lzma_log2(len), false);
                    (opts.mode, opts.nice_len, opts.depth_limit) = (mode, nice, depth);
                    let (lz, s) =
                        timed(&mut || lzma2_encode(&parts, opts.clone(), &[], p24 as usize));
                    *row = (row.0 + lz.unwrap_or(p24), row.1 + s, row.2 + u64::from(lz.is_some()));
                    line += &format!("\t{}\t{s:.3}", lz.unwrap_or(0));
                }
                if per_unit {
                    println!("{line}");
                }
            }
        }
        println!(
            "{units} units, {raw_len} raw bytes, {pack_len} pack bytes, build {build_cpu:.2} s"
        );
        println!("ppmd7 alone, model up to 2^24\t{}\t{:.2} s", ppmd24.0, ppmd24.1);
        println!("ppmd7 alone, model up to 2^26\t{}\t{:.2} s", ppmd26.0, ppmd26.1);
        for ((name, ..), (bytes, secs, wins)) in settings.iter().zip(rows) {
            println!("ppmd7 then lzma2 hc4 {name}\t{bytes}\t{secs:.2} s\t{wins} lzma2 wins");
        }
    }

    /// Writes Deflate streams by hand, least significant bit first.
    struct BitSink {
        out: Vec<u8>,
        acc: u64,
        n: u32,
    }

    impl BitSink {
        fn new() -> Self {
            BitSink { out: Vec::new(), acc: 0, n: 0 }
        }

        /// Starts a final block of type `btype`.
        fn block(btype: u32) -> Self {
            let mut s = BitSink::new();
            s.start(true, btype);
            s
        }

        fn start(&mut self, last: bool, btype: u32) {
            self.bits(u32::from(last), 1);
            self.bits(btype, 2);
        }

        /// The rest of a fixed-Huffman block holding `plain` as literals (every byte under
        /// 144, so 8 bits a code).
        fn fixed_run(&mut self, plain: &[u8]) {
            for &b in plain {
                self.code(0x30 + u32::from(b), 8);
            }
            self.code(0, 7);
        }

        /// The rest of a dynamic block of `n` zero bytes as literals of one bit each. The 88
        /// header bits are zlib's for a Huffman-only block of zeros: literal 0 is the code 0
        /// and end-of-block the code 1.
        fn one_bit_run(&mut self, n: usize) {
            self.bits(0x0081_C105 >> 3, 29);
            self.bits(0, 32);
            self.bits(0x00D5_FF10, 27);
            for _ in 0..n {
                self.bits(0, 1);
            }
            self.bits(1, 1);
        }

        /// The rest of a dynamic block with the costliest code table for preflate and only
        /// end-of-block: every one of the 286 literal/length and 30 distance codes has a
        /// length, and preflate, which predicts the lengths from the block's symbols, gets
        /// each wrong. Literals 0 to 225 take 8 bits, the other literal/length codes 9,
        /// distances 0 and 1 take 4 bits and the others 5; 314 entries, as three lengths of 8
        /// take a repeat code (preflate's tree predictor indexes past its table without one).
        fn full_table_run(&mut self) {
            self.bits(29, 5);
            self.bits(29, 5);
            self.bits(8, 4);
            // The code-length code, in its order up to symbol 4: 5 is "00", 8 is "01", 9 is
            // "10", 4 is "110" and 16 is "111".
            for len in [3, 0, 0, 0, 2, 0, 2, 0, 0, 2, 0, 3] {
                self.bits(len, 3);
            }
            (0..223).for_each(|_| self.code(1, 2));
            self.code(7, 3);
            self.bits(0, 2);
            (226..286).for_each(|_| self.code(2, 2));
            (0..2).for_each(|_| self.code(6, 3));
            (2..30).for_each(|_| self.code(0, 2));
            // End-of-block, the 31st code of 9 bits.
            self.code(482, 9);
        }

        /// The rest of a stored block.
        fn stored_run(&mut self, bytes: &[u8]) {
            if self.n > 0 {
                self.bits(0, 8 - self.n);
            }
            self.bits(bytes.len() as u32, 16);
            self.bits(!(bytes.len() as u32) & 0xFFFF, 16);
            for &b in bytes {
                self.bits(u32::from(b), 8);
            }
        }

        fn bits(&mut self, v: u32, k: u32) {
            self.acc |= u64::from(v) << self.n;
            self.n += k;
            while self.n >= 8 {
                self.out.push(self.acc as u8);
                self.acc >>= 8;
                self.n -= 8;
            }
        }

        /// A Huffman code of `k` bits, which Deflate stores most significant bit first.
        fn code(&mut self, c: u32, k: u32) {
            self.bits(c.reverse_bits() >> (32 - k), k);
        }

        fn finish(mut self) -> Vec<u8> {
            if self.n > 0 {
                self.out.push(self.acc as u8);
            }
            self.out
        }
    }

    /// One fixed-Huffman block holding `plain` as literals: what zlib-ng writes at level 1 for
    /// data in which it finds no match.
    fn fixed_literals(plain: &[u8]) -> Vec<u8> {
        let mut s = BitSink::block(1);
        s.fixed_run(plain);
        s.finish()
    }

    /// One dynamic block of `n` zero bytes as literals of one bit each.
    fn one_bit_literals(n: usize) -> Vec<u8> {
        let mut s = BitSink::block(2);
        s.one_bit_run(n);
        s.finish()
    }

    /// A ZIP local header and its one Deflate member; `plan` needs no more.
    fn zip_of(deflate: &[u8], plain_len: usize) -> Vec<u8> {
        let mut z = b"PK\x03\x04\x14\0\0\0\x08\0\0\0\x21\0\0\0\0\0".to_vec();
        z.extend((deflate.len() as u32).to_le_bytes());
        z.extend((plain_len as u32).to_le_bytes());
        z.extend([1, 0, 0, 0, b'a']);
        z.extend(deflate);
        z
    }

    fn gzip_of(deflate: &[u8]) -> Vec<u8> {
        let mut z = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 0xFF];
        z.extend(deflate);
        z.extend([0; 8]);
        z
    }

    #[test]
    fn zip_group_cuts_are_between_whole_members() {
        let size = 1 << 20;
        let member = zip_of(&fixed_literals(&vec![0; size]), size);
        let mut zip = member.repeat(4);
        let large = zip_of(&fixed_literals(&vec![0; 4 * size]), 4 * size);
        zip.extend(&large);
        let units = plan_zip(&SliceSource(&zip), u64::MAX, Effort::Full);
        let counts: Vec<_> =
            units.iter().map(|u| u.hint.deflate.as_ref().unwrap().streams.len()).collect();
        assert_eq!(counts, [3, 1, 1]);
        assert!(units[0].len <= ZIP_GROUP_MAX);
        assert!(units[2].len > ZIP_GROUP_MAX);
        assert_eq!(units[2].offset + units[2].len, zip.len() as u64);
    }

    #[test]
    fn fast_png_limits_filtered_rows_per_input_byte() {
        let mut data = fixture("png_idat_split.png");
        data.resize(256 << 10, 0);
        // 768 grayscale rows, including one filter byte per row.
        data[20..24].copy_from_slice(&768u32.to_be_bytes());
        data[24..29].copy_from_slice(&[8, 0, 0, 0, 0]);
        for width in [1023u32, 1024] {
            data[16..20].copy_from_slice(&width.to_be_bytes());
            let src = SliceSource(&data);
            assert_eq!(png_plain_len(&src), Some(768 * (1 + u64::from(width))));
            assert_eq!(
                plan(FileClass::Png, &src, u64::MAX, Effort::Fast).len(),
                usize::from(width == 1023)
            );
            assert_eq!(plan(FileClass::Png, &src, u64::MAX, Effort::Full).len(), 1);
        }
    }

    #[test]
    fn fast_literal_png_never_allocates_the_advertised_image() {
        let mut data = fixture("png_idat_split.png");
        // Large dimensions are a hint only. Preserve even a wrong header CRC.
        data[16..20].copy_from_slice(&2048u32.to_be_bytes());
        data[20..24].copy_from_slice(&2048u32.to_be_bytes());
        data.resize(128 << 10, 0);
        let src = SliceSource(&data);
        let units = plan(FileClass::Png, &src, 32 << 20, Effort::Fast);
        let [unit] = &units[..] else { panic!("expected a literal PNG unit") };
        assert_eq!(unit.hint.deflate.as_ref().unwrap().plain_budget, 0);
        assert!(plan(FileClass::Png, &src, unit.enc_mem - 1, Effort::Fast).is_empty());
        let (enc, peak) = peak_of(|| crate::encode(unit, &data, Effort::Fast, false));
        let enc = enc.unwrap();
        assert!(peak + unit.len <= unit.enc_mem);
        assert_eq!(enc.blob[1], CODEC_LZMA2);
        let mut restored = Vec::new();
        let (result, peak) = peak_of(|| {
            crate::decode(unit.transform, &enc.blob, unit.len, enc.dec_mem, &mut restored)
        });
        result.unwrap();
        assert!(peak + enc.blob.len() as u64 <= enc.dec_mem);
        assert_eq!(restored, data);
    }

    #[test]
    fn fast_selects_zip_members_and_keeps_the_gzip_suffix() {
        let mut rng = Rng(0xD3F1);
        let text: Vec<_> = (0..(64 << 10)).map(|_| (rng.next() % 144) as u8).collect();
        let selected = fixed_literals(&text);
        let mut zip = zip_of(&fixed_literals(b"short"), 5);
        let start = zip.len() + 31;
        zip.extend(zip_of(&selected, text.len()));
        zip.extend(zip_of(&selected, selected.len() * 11));

        let mut gz = fixture("gz_named.gz");
        gz.resize(300 << 10, 0);
        let mut png = fixture("png_idat_split.png");
        png.resize(256 << 10, 0);
        for (class, data, offset, len) in [
            (FileClass::Zip, zip, start, selected.len()),
            (FileClass::Gzip, gz, 0, 256 << 10),
            (FileClass::Png, png, 0, 256 << 10),
        ] {
            let units = plan(class, &SliceSource(&data), 200 << 20, Effort::Fast);
            let [unit] = &units[..] else { panic!("expected a Fast unit for {class:?}") };
            assert_eq!((unit.offset, unit.len), (offset as u64, len as u64));
            let smaller = plan(class, &SliceSource(&data), unit.enc_mem - 1, Effort::Fast);
            assert!(smaller.iter().all(|u| u.enc_mem < unit.enc_mem));
            let raw = &data[offset..offset + len];
            for later in [false, true] {
                let (enc, peak) = peak_of(|| crate::encode(unit, raw, Effort::Fast, later));
                let enc = enc.unwrap_or_else(|| panic!("expected a blob for {class:?}"));
                assert!(peak + unit.len <= unit.enc_mem);
                assert_eq!(enc.blob[1], CODEC_PPMD);
                let mut out = Vec::new();
                crate::decode(unit.transform, &enc.blob, unit.len, enc.dec_mem, &mut out).unwrap();
                let restored = [&data[..offset], &out, &data[offset + len..]].concat();
                assert_eq!(restored, data, "{class:?}");
            }
        }
    }

    #[test]
    fn survey_counts_what_a_stream_holds() {
        let sizes = |d: &[u8]| {
            survey(d, u64::MAX, u64::MAX).map(|s| (s.deflate, s.plain, s.tokens, s.stored))
        };
        let plain: Vec<u8> = (0..1000u32).map(|i| (i * 7 % 144) as u8).collect();
        let fixed = fixed_literals(&plain);
        assert_eq!(sizes(&fixed), Some((1002, 1000, 1000, 0)));
        assert!(survey(&fixed, 1000, u64::MAX).is_some());
        assert!(survey(&fixed, 999, u64::MAX).is_none());
        // "a", then a match of 9 bytes at distance 1 (length symbol 263, distance symbol 0).
        let mut s = BitSink::block(1);
        s.code(0x30 + 0x61, 8);
        s.code(263 - 256, 7);
        s.code(0, 5);
        s.code(0, 7);
        let run = s.finish();
        assert_eq!(sizes(&run), Some((4, 10, 2, 0)));
        assert_eq!(sizes(&run[..3]), None);
        // A stored block of five bytes; what follows the stream is not read.
        assert_eq!(sizes(&[1, 5, 0, 0xFA, 0xFF, 1, 2, 3, 4, 5, 99]), Some((10, 5, 0, 5)));
        assert_eq!(sizes(&[1, 5, 0, 0xFA, 0xFF, 1, 2, 3, 4]), None);
        assert_eq!(sizes(&[1, 5, 0, 0xFA, 0xFE, 1, 2, 3, 4, 5]), None);
        assert_eq!(sizes(&one_bit_literals(5000)), Some((637, 5000, 5000, 0)));
        // Block type 3 does not exist.
        assert_eq!(sizes(&[7]), None);
        assert_eq!(sizes(&[]), None);
        // Only whole blocks are counted: one cut short adds nothing. The first block ends 2 bits
        // into byte 12, which the span holds and the part leaves out. The third declares 257
        // literal/length and 2 distance codes in 18 lengths of the code-length code and 6
        // code-length symbols.
        let mut s = BitSink::new();
        s.start(false, 1);
        s.fixed_run(&plain[..10]);
        s.start(false, 0);
        s.stored_run(&plain[..10]);
        s.start(true, 2);
        s.one_bit_run(100);
        let three = s.finish();
        let blocks =
            |d: &[u8]| survey(d, u64::MAX, u64::MAX).map(|s| (s.deflate, s.span, s.blocks));
        assert_eq!(blocks(&three), Some((three.len(), three.len(), 3)));
        assert_eq!(blocks(&three[..three.len() - 2]), Some((26, 26, 2)));
        assert_eq!(blocks(&three[..13]), Some((11, 12, 1)));
        let counts = |d: &[u8]| {
            survey(d, u64::MAX, u64::MAX).map(|s| (s.tokens, s.stored, s.entries, s.lengths))
        };
        assert_eq!(counts(&three), Some((110, 10, 24, 259)));
        assert_eq!(counts(&three[..three.len() - 2]), Some((10, 10, 0, 0)));
        assert_eq!(counts(&three[..13]), Some((10, 0, 0, 0)));
    }

    /// A stream that inflates past its plain budget, or is cut off, is coded up to its last
    /// whole block. `survey` has to stop where preflate stops: `analyse` compares the two. And
    /// preflate given only the survey's span, as `analyse` gives it, takes the same part as
    /// given everything.
    #[test]
    fn survey_stops_where_preflate_does() {
        let both = |data: &[u8], limit: usize| {
            let cfg = PreflateConfig { plain_text_limit: limit, ..PreflateConfig::default() };
            let pre = |d: &[u8]| {
                preflate_whole_deflate_stream(d, &cfg)
                    .ok()
                    .map(|(r, plain)| (r.compressed_size, plain.text().len() as u64))
            };
            let s = survey(data, limit as u64, u64::MAX);
            let whole = pre(data);
            if whole.is_some() {
                let given = s.and_then(|s| pre(&data[..s.span]));
                assert_eq!(given, whole, "span of {} bytes, limit {limit}", data.len());
            }
            (whole, s.map(|s| (s.deflate, s.plain)))
        };
        // Four blocks of 700 bytes: fixed Huffman, stored, one bit a literal, fixed Huffman.
        let lits: Vec<u8> = (0..700u32).map(|i| (i * 5 % 144) as u8).collect();
        let mut s = BitSink::new();
        s.start(false, 1);
        s.fixed_run(&lits);
        s.start(false, 0);
        s.stored_run(&lits);
        s.start(false, 2);
        s.one_bit_run(700);
        s.start(true, 1);
        s.fixed_run(&lits);
        let blocks = s.finish();
        // The limit is looked at before every code of a Huffman block and not in a stored one.
        for (limit, plain) in [
            (699, None),
            (700, Some(1400)),
            (1399, Some(1400)),
            (2099, Some(1400)),
            (2100, Some(2100)),
            (2799, Some(2100)),
            (2800, Some(2800)),
        ] {
            let (pre, sur) = both(&blocks, limit);
            assert_eq!(pre.map(|p| p.1), plain, "limit {limit}");
            assert_eq!(sur, pre, "limit {limit}");
        }
        let mut streams = vec![("blocks".to_string(), blocks)];
        for name in ["gz_named.gz", "gz_multi.gz", "gz_fields.gz"] {
            let f = fixture(name);
            let body = f[gzip_header_len(&f).unwrap()..].to_vec();
            streams.push((name.to_string(), body));
        }
        let mut partial = 0;
        for (name, data) in &streams {
            for cut in 0..=data.len() {
                let (pre, sur) = both(&data[..cut], usize::MAX);
                if pre.is_some() {
                    assert_eq!(sur, pre, "{name} cut at {cut}");
                    partial += usize::from(cut < data.len());
                }
            }
            for limit in (0..3000).step_by(97) {
                let (pre, sur) = both(data, limit);
                if pre.is_some() {
                    assert_eq!(sur, pre, "{name} limit {limit}");
                }
            }
        }
        assert!(partial > 1000, "{partial} cut streams coded in part");
    }

    /// A stream that needs more room than its unit holds is coded up to the last block that
    /// fits. Eight fixed-Huffman blocks of literals need 21 bytes for each plain byte; the unit
    /// is given the room of a gzip budget a fifth over the plain length, 12 a byte, which holds
    /// six of them, and then exactly what the six need.
    #[test]
    fn streams_over_the_room_are_coded_in_part() {
        const BLOCKS: usize = 8;
        const EACH: u64 = 1 << 17;
        let mut rng = Rng(0xB10C);
        let plains: Vec<Vec<u8>> =
            (0..BLOCKS).map(|_| (0..EACH).map(|_| (rng.next() % 144) as u8).collect()).collect();
        // The first `n` blocks as a stream of their own.
        let stream = |n: usize| {
            let mut s = BitSink::new();
            for (i, plain) in plains[..n].iter().enumerate() {
                s.start(i + 1 == n, 1);
                s.fixed_run(plain);
            }
            s.finish()
        };
        let deflate = stream(BLOCKS);
        let file = gzip_of(&deflate);
        let mut units = plan_any(FileClass::Gzip, &SliceSource(&file), u64::MAX);
        let [unit] = &mut units[..] else { panic!("one unit") };
        let room = analyse_mem(Kind::Gzip, BLOCKS as u64 * EACH * 6 / 5, file.len() as u64);
        let whole = survey(&deflate, u64::MAX, u64::MAX).unwrap();
        assert!(analyse_need(&whole) > room);
        let cut = survey(&deflate, u64::MAX, room).unwrap();
        assert_eq!(cut.plain, 6 * EACH, "blocks that fit the room");
        // Six blocks on their own end in a byte that the part cut after them leaves out.
        let room =
            analyse_need(&survey(&stream(6), u64::MAX, u64::MAX).unwrap()) - ANALYSE_PER_DEFLATE;
        unit.hint.deflate.as_mut().unwrap().analyse_room = room;
        let cut = survey(&deflate, u64::MAX, room).unwrap();
        assert_eq!(cut.plain, 6 * EACH, "blocks that fit the tight room");
        let enc = crate::encode(unit, &file, crate::Effort::Full, false).expect("coded in part");
        assert_eq!(analyse_need(&cut), room, "the count holds the six blocks only");
        // The two blocks left literal are noise of 7.2 bits a byte to the body coders.
        assert!(enc.blob.len() as u64 > 2 * EACH * 7 / 8);
        let mut out = Vec::new();
        decode(unit.transform, &enc.blob, unit.len, enc.dec_mem, &mut out).unwrap();
        assert!(out == file, "round trip differs");
    }

    /// Streams that are all literals cost preflate the most memory for their length: 21 times
    /// the plain bytes when one block holds them all. The first kind is what a fast compressor
    /// writes for noise and must stay inside an estimate made from the stated lengths. The
    /// second has eight times the tokens its Deflate length lets `plan` hold room for, so
    /// `encode` leaves it literal. (A gzip file of the second kind has room, for 32-fold
    /// inflation, and is coded; `measure_samples` covers it in a release build, because
    /// preflate's symbol counts are 16 bits wide and overflow-checked in this one.)
    #[test]
    fn literal_streams_stay_inside_the_estimates() {
        // Just over a power of two, where a buffer grown by doubling has the most spare room.
        let n = (1 << 21) + 64;
        let mut rng = Rng(0x117E);
        let plain: Vec<u8> = (0..n).map(|_| (rng.next() % 144) as u8).collect();
        let fixed = fixed_literals(&plain);
        for (name, file, coded) in [
            ("fixed literals, zip", zip_of(&fixed, n), true),
            ("fixed literals, gzip", gzip_of(&fixed), true),
            ("one-bit literals, zip", zip_of(&one_bit_literals(n), n), false),
        ] {
            let trips = round_trip(name, &file);
            assert_eq!(trips.len(), 1, "{name}: one unit");
            assert_eq!(trips[0].blob_len.is_some(), coded, "{name}");
        }
    }

    /// Streams of many tiny blocks, whose cost follows the block count, which neither length
    /// bounds: empty fixed-Huffman blocks of 10 bits, a literal in a fixed block followed by the
    /// empty stored block a sync flush leaves, stored blocks of one byte, and dynamic blocks of
    /// about 87 bytes that are all code table. Each stays inside the estimate of a ZIP planned
    /// without a limit and of a gzip file planned under one, and the first three are coded in
    /// part in the ZIP, whose room none of them fits.
    #[test]
    fn block_heavy_streams_stay_inside_the_estimates() {
        const N: usize = 1 << 18;
        let plain: Vec<u8> = (0..N).map(|i| (i * 7 % 144) as u8).collect();
        let mut empty = BitSink::new();
        for _ in 0..N {
            empty.start(false, 1);
            empty.code(0, 7);
        }
        empty.start(true, 1);
        empty.fixed_run(b"a");
        let mut flushed = BitSink::new();
        for &b in &plain {
            flushed.start(false, 1);
            flushed.fixed_run(&[b]);
            flushed.start(false, 0);
            flushed.stored_run(&[]);
        }
        flushed.start(true, 1);
        flushed.fixed_run(&[]);
        let mut stored = BitSink::new();
        for &b in &plain {
            stored.start(false, 0);
            stored.stored_run(&[b]);
        }
        stored.start(true, 0);
        stored.stored_run(&[]);
        let mut tables = BitSink::new();
        for _ in 0..N / 16 {
            tables.start(false, 2);
            tables.full_table_run();
        }
        tables.start(true, 1);
        tables.fixed_run(b"a");
        for (name, deflate, plain_len, in_part) in [
            ("empty fixed blocks", empty.finish(), 1, true),
            ("a literal and a sync flush", flushed.finish(), N, true),
            ("one-byte stored blocks", stored.finish(), N, true),
            ("full code tables", tables.finish(), 1, false),
        ] {
            let file = zip_of(&deflate, plain_len);
            let zip = round_trip(&format!("{name}, zip"), &file);
            let gzip = round_trip_within(&format!("{name}, gzip"), &gzip_of(&deflate), 64 << 20);
            assert_eq!((zip.len(), gzip.len()), (1, 1), "{name}: one unit each");
            // None of them fits the ZIP's room whole; all but the code tables are coded up to
            // the last whole block that fits, with the peak the round trip above checked.
            let unit = &zip[0].unit;
            let room = unit.hint.deflate.as_ref().unwrap().analyse_room;
            let whole = survey(&deflate, u64::MAX, u64::MAX).unwrap();
            assert!(analyse_need(&whole) > room, "{name}: passes the room");
            let raw = &file[unit.offset as usize..(unit.offset + unit.len) as usize];
            let parts = crate::encode(unit, raw, crate::Effort::Full, false)
                .map(|enc| heads(&unpack(&enc.blob), unit.len));
            let coded: Vec<u64> =
                parts.iter().flatten().filter(|p| p.0 == DEFLATE).map(|p| p.1[0]).collect();
            println!("{name}: DEFLATE parts {coded:?} of a {}-byte stream", deflate.len());
            assert_eq!(
                matches!(coded[..], [len] if len < deflate.len() as u64),
                in_part,
                "{name}: coded in part"
            );
        }
    }

    /// The cost per block, per code table entry and per declared code length, checked at scale:
    /// a stream of blocks of one small kind, analysed whole, stays inside `analyse_need` of its
    /// survey. There are 2^17 + 1 blocks (just over a power of two, where the records of blocks,
    /// grown by doubling, have the most spare room), or for the kind whose corrections cost the
    /// most 13,240: 634 entries a block put their list 4,924 past 2^23, where it doubles (8 times
    /// as many, past 2^26, cost 15.5 KB a block instead of 15.2 but peaked at 1.69 GB, too much
    /// for a plain `cargo test`). Prints what a block costs over the rest of the model, with its
    /// entries and lengths, the measure `ANALYSE_PER_BLOCK`, `ANALYSE_PER_ENTRY` and
    /// `ANALYSE_PER_LENGTH` are set from.
    #[test]
    fn small_blocks_stay_inside_the_model() {
        const BLOCKS: u64 = (1 << 17) + 1;
        // A dynamic block of 286 literal/length and 30 distance codes, the most a block may
        // declare, in 8 code-length symbols: literal 0, end-of-block and distances 0 and 1 take
        // one bit, runs of zeros the rest. Its code-length code has all 19 lengths: 1 and 18 take
        // 2 bits, 0 and 16 take 3, 17 takes 5 and the other 14 take 6.
        fn wide_table(s: &mut BitSink, _: u64) {
            s.start(false, 2);
            s.bits(29, 5);
            s.bits(29, 5);
            s.bits(15, 4);
            for sym in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15] {
                s.bits(
                    match sym {
                        1 | 18 => 2,
                        0 | 16 => 3,
                        17 => 5,
                        _ => 6,
                    },
                    3,
                );
            }
            // Symbol 1 is "00" and 18 is "01", with 7 bits of run length over 11.
            let zeros = |s: &mut BitSink, k: u32| {
                s.code(1, 2);
                s.bits(k - 11, 7);
            };
            s.code(0, 2);
            zeros(s, 138);
            zeros(s, 117);
            s.code(0, 2);
            zeros(s, 29);
            s.code(0, 2);
            s.code(0, 2);
            zeros(s, 28);
            // Literal 0 is "0" and end-of-block "1".
            s.code(1, 1);
        }
        // Writes the `i`th block of a kind; the last two kinds change the type from block to
        // block.
        type Block = fn(&mut BitSink, u64);
        let kinds: [(_, _, Block); 9] = [
            ("empty fixed", BLOCKS, |s, _| {
                s.start(false, 1);
                s.code(0, 7);
            }),
            ("fixed, one literal", BLOCKS, |s, _| {
                s.start(false, 1);
                s.fixed_run(b"a");
            }),
            ("stored, one byte", BLOCKS, |s, _| {
                s.start(false, 0);
                s.stored_run(b"a");
            }),
            ("stored, empty", BLOCKS, |s, _| {
                s.start(false, 0);
                s.stored_run(&[]);
            }),
            ("dynamic, one literal", BLOCKS, |s, _| {
                s.start(false, 2);
                s.one_bit_run(1);
            }),
            ("dynamic, 316 lengths in 8 symbols", BLOCKS, wide_table),
            ("dynamic, all lengths set", 13_240, |s, _| {
                s.start(false, 2);
                s.full_table_run();
            }),
            ("empty stored and fixed in turn", BLOCKS, |s, i| {
                s.start(false, (i % 2) as u32);
                match i % 2 {
                    0 => s.stored_run(&[]),
                    _ => s.code(0, 7),
                }
            }),
            ("empty stored, fixed and dynamic in turn", BLOCKS, |s, i| {
                s.start(false, (i % 3) as u32);
                match i % 3 {
                    0 => s.stored_run(&[]),
                    1 => s.code(0, 7),
                    _ => s.one_bit_run(0),
                }
            }),
        ];
        let mut over = Vec::new();
        for (name, blocks, block) in kinds {
            let mut s = BitSink::new();
            for i in 1..blocks {
                block(&mut s, i);
            }
            s.start(true, 1);
            s.code(0, 7);
            let data = s.finish();
            let walk = survey(&data, u64::MAX, u64::MAX).unwrap();
            assert_eq!((walk.span, walk.blocks), (data.len(), blocks), "{name}");
            let cfg = PreflateConfig::default();
            let (taken, peak) = peak_of(|| {
                preflate_whole_deflate_stream(&data, &cfg).map(|(r, _)| r.compressed_size)
            });
            assert_eq!(taken.ok(), Some(data.len()), "{name}: preflate takes it all");
            let need = analyse_need(&walk);
            let rest = need
                - ANALYSE_PER_BLOCK * blocks
                - ANALYSE_PER_ENTRY * walk.entries
                - ANALYSE_PER_LENGTH * walk.lengths;
            println!(
                "{name}: {} bytes, peak {peak}, need {need}, {:.1} a block over the rest, {:.1} \
                 entries and {:.1} lengths a block",
                data.len(),
                (peak as f64 - rest as f64) / blocks as f64,
                walk.entries as f64 / blocks as f64,
                walk.lengths as f64 / blocks as f64
            );
            if peak > need {
                over.push(name);
            }
        }
        assert!(over.is_empty(), "peaks over the need: {over:?}");
    }

    /// Tokens that preflate predicts wrong cost it correction entries that the survey cannot
    /// count, and `analyse` caps them (`corrections_cap`). After 16 matches of 258 bytes in
    /// "abcd" repeated, preflate predicts a match of 258 bytes wherever a token starts, and these
    /// streams have none: (a) literals, by preflate's code an entry each; (b) a literal and a
    /// match of 3 bytes in turn, the match the second the dictionary finds, four entries a pair;
    /// (c) the same in 5 bits a pair. Each is the one member of a ZIP, whose stated lengths leave
    /// its room close to its need (the caps of (a) and (c) are 3 to 12% over the least a cap can
    /// be, 87,381 entries), in two sizes: under its cap preflate gives the corrections it gives
    /// without one, and over it preflate fails at the cap and the stream stays literal. Either
    /// way the analysis peaks at most `SLACK` over the room and the whole unit's encode inside
    /// `enc_mem`. Without the cap, 4.2 MB of plain text of each peaked at 1.45, 1.91 and 2.25
    /// times its need (2026-12-05). No block holds more than 2^15 tokens of one symbol, so
    /// preflate's 16-bit symbol counts, overflow-checked in a debug build, never wrap.
    #[test]
    fn mispredicted_tokens_pass_the_model() {
        // Fixed Huffman codes: a literal under 144; the length 258 (symbol 285) at the distance
        // 4 (symbol 3); the length 3 (symbol 257) at the distance 8 (symbol 5, one extra bit).
        fn lit(s: &mut BitSink, b: u8) {
            s.code(0x30 + u32::from(b), 8);
        }
        // A dynamic block's code tables: 'a' takes 1 bit, the length 3 and end-of-block 2, the
        // distance symbols 4 and 5 one each, all the others none (258 literal/length and 6
        // distance codes). The code-length symbols 1, 2, 17 and 18 are "00", "01", "10" and
        // "11".
        fn dynamic_head(s: &mut BitSink) {
            fn zeros(s: &mut BitSink, k: u32) {
                s.code(3, 2);
                s.bits(k - 11, 7);
            }
            s.bits(1, 5);
            s.bits(5, 5);
            s.bits(14, 4);
            for sym in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1] {
                s.bits(if matches!(sym, 1 | 2 | 17 | 18) { 2 } else { 0 }, 3);
            }
            zeros(s, 97);
            s.code(0, 2);
            zeros(s, 138);
            zeros(s, 20);
            s.code(1, 2);
            s.code(1, 2);
            s.code(2, 2);
            s.bits(1, 3);
            s.code(0, 2);
            s.code(0, 2);
        }
        // What a kind writes after a block's type, for its `i`th unit and to end a block.
        type Head = fn(&mut BitSink);
        type Item = fn(&mut BitSink, usize);
        // Name, block type, block head, unit, end-of-block, entries a unit, the units of the
        // stream under its cap and over it, and whether the one under it is coded: the
        // corrections of (c) are more than a quarter of its 5 bits a pair (`CORR_DIV`).
        type Kind = (&'static str, u32, Head, Item, Head, usize, [usize; 2], bool);
        let kinds: [Kind; 3] = [
            (
                "(a) literals",
                1,
                |_| {},
                |s, i| lit(s, b"abcd"[i % 4]),
                |s| s.code(0, 7),
                1,
                [1 << 16, 1 << 18],
                true,
            ),
            (
                "(b) a literal and a match of 3",
                1,
                |_| {},
                |s, _| {
                    lit(s, b'a');
                    s.code(1, 7);
                    s.code(5, 5);
                    s.bits(1, 1);
                },
                |s| s.code(0, 7),
                4,
                [1 << 14, 1 << 17],
                true,
            ),
            (
                "(c) the same in 5 bits a pair",
                2,
                dynamic_head,
                |s, _| {
                    s.code(0, 1);
                    s.code(3, 2);
                    s.code(1, 1);
                    s.bits(1, 1);
                },
                |s| s.code(2, 2),
                4,
                [1 << 14, 1 << 16],
                false,
            ),
        ];
        const BLOCK: usize = 1 << 15;
        for (kind, btype, head, item, end, per_unit, sizes, coded_under) in kinds {
            for (n, over) in [(sizes[0], false), (sizes[1], true)] {
                // A fixed block of "abcdabcd" and 16 matches of 258 bytes at the distance 4,
                // from which preflate takes it that every position goes into the dictionary.
                let mut s = BitSink::new();
                s.start(false, 1);
                b"abcdabcd".iter().for_each(|&b| lit(&mut s, b));
                (0..16).for_each(|_| {
                    s.code(0xC5, 8);
                    s.code(3, 5);
                });
                s.code(0, 7);
                for at in (0..n).step_by(BLOCK) {
                    s.start(at + BLOCK >= n, btype);
                    head(&mut s);
                    (at..n.min(at + BLOCK)).for_each(|i| item(&mut s, i));
                    end(&mut s);
                }
                let data = s.finish();
                let name = format!("{kind}, {n} units");
                let walk = survey(&data, u64::MAX, u64::MAX).unwrap();
                assert_eq!(walk.span, data.len(), "{name}: one stream");
                let file = zip_of(&data, walk.plain as usize);
                let trips = round_trip(&name, &file);
                let [trip] = &trips[..] else { panic!("{name}: one unit") };
                let unit = &trip.unit;
                let hint = unit.hint.deflate.as_ref().unwrap();
                let raw = &file[unit.offset as usize..(unit.offset + unit.len) as usize];
                let &[(off, len, plain)] = &hint.streams[..] else { panic!("{name}: one member") };
                let member = &raw[off as usize..(off + len) as usize];
                let room = hint.analyse_room;
                let need = analyse_need(&survey(member, plain, room).unwrap());
                assert_eq!(need, analyse_need(&walk), "{name}: taken whole");
                let cap = corrections_cap(room, need);
                let entries = per_unit * n;
                assert_eq!(entries > cap, over, "{name}: {entries} entries, cap {cap}");
                let b = Builder::new(raw, hint.plain_budget, room, true);
                let (coded, peak) = peak_of(|| b.analyse(member, plain).is_some());
                let (_, enc_peak) =
                    peak_of(|| crate::encode(unit, raw, crate::Effort::Full, false));
                let enc_peak = enc_peak + raw.len() as u64;
                // The stream's analysis with the cap and without one.
                let run = |cap: usize| {
                    let cfg = PreflateConfig {
                        plain_text_limit: plain as usize,
                        max_correction_entries: cap,
                        ..PreflateConfig::default()
                    };
                    preflate_whole_deflate_stream(member, &cfg).map(|(r, _)| r.corrections)
                };
                let capped = run(cap);
                println!(
                    "{name}: plain {}, deflate {len}, cap {cap} entries, corrections {:?} bytes, \
                     analysis peak {peak} ({} under room + SLACK), encode peak {enc_peak} ({} \
                     under enc_mem), coded {coded}",
                    walk.plain,
                    capped.as_ref().ok().map(Vec::len),
                    (room + SLACK) as i64 - peak as i64,
                    unit.enc_mem as i64 - enc_peak as i64
                );
                assert!(peak <= room + SLACK, "{name}: analysis peak over room + SLACK");
                assert!(enc_peak <= unit.enc_mem, "{name}: encode peak over enc_mem");
                assert_eq!(trip.blob_len.is_some(), coded, "{name}: the unit");
                if over {
                    assert_eq!(
                        capped.err().map(|e| e.exit_code()),
                        Some(preflate_rs::ExitCode::OutOfMemory),
                        "{name}: stopped by the cap"
                    );
                    assert!(!coded, "{name}: stays literal");
                } else {
                    let capped = capped.ok();
                    assert!(
                        capped.is_some() && capped == run(usize::MAX).ok(),
                        "{name}: the cap changes nothing"
                    );
                    assert_eq!(coded, coded_under, "{name}: coded");
                }
            }
        }
    }

    /// The vendored cap, `PreflateConfig::max_correction_entries` (which `analyse` sets from
    /// `corrections_cap`), on a small stream like (a) above: the least cap that passes gives the
    /// corrections of no cap, and a cap one entry less, or 0, fails with `OutOfMemory`.
    #[test]
    fn correction_cap_stops_the_analysis() {
        let lit = |s: &mut BitSink, b: u8| s.code(0x30 + u32::from(b), 8);
        let mut s = BitSink::new();
        s.start(false, 1);
        b"abcdabcd".iter().for_each(|&b| lit(&mut s, b));
        (0..16).for_each(|_| {
            s.code(0xC5, 8);
            s.code(3, 5);
        });
        s.code(0, 7);
        const LITERALS: usize = 4096;
        s.start(true, 1);
        (0..LITERALS).for_each(|i| lit(&mut s, b"abcd"[i % 4]));
        s.code(0, 7);
        let data = s.finish();
        let run = |cap: usize| {
            let cfg = PreflateConfig { max_correction_entries: cap, ..PreflateConfig::default() };
            preflate_whole_deflate_stream(&data, &cfg).map(|(r, _)| r.corrections)
        };
        let free = run(usize::MAX).unwrap();
        let fails = |cap: usize| match run(cap) {
            Ok(c) => {
                assert!(c == free, "cap {cap}: corrections differ from no cap");
                false
            }
            Err(e) => {
                assert_eq!(e.exit_code(), preflate_rs::ExitCode::OutOfMemory, "cap {cap}");
                true
            }
        };
        assert!(fails(0));
        // The least cap that passes, by bisection: a cap never fails where a smaller one passes.
        let (mut lo, mut hi) = (0, 4 * LITERALS);
        assert!(!fails(hi));
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if fails(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        println!("least cap {hi} for {LITERALS} mispredicted literals");
        assert!(hi >= LITERALS, "a correction for each literal: {hi} entries");
        assert!(fails(hi - 1) && !fails(hi));
    }

    /// A block the survey refuses ends what preflate is given. The second block here declares
    /// 287 literal/length codes, one more than Deflate has; preflate reads it all the same, and
    /// given the whole stream it would parse 3 MB of one-bit literals that nothing counted.
    #[test]
    fn preflate_sees_only_what_the_survey_walked() {
        let mut rng = Rng(0x287);
        let lits: Vec<u8> = (0..4096).map(|_| (rng.next() % 144) as u8).collect();
        let n = 3 << 20;
        let mut s = BitSink::new();
        s.start(false, 1);
        s.fixed_run(&lits);
        let first = s.out.len();
        // HLIT 287, HDIST 2, HCLEN 18. The code-length code gives the symbols 1 and 18 one bit
        // each, so literal 0, end-of-block and both distance codes take one bit, the other codes
        // none.
        s.start(true, 2);
        s.bits(30, 5);
        s.bits(1, 5);
        s.bits(14, 4);
        for sym in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1] {
            s.bits(u32::from(sym == 1 || sym == 18), 3);
        }
        let zeros = |s: &mut BitSink, k: u32| {
            s.bits(1, 1);
            s.bits(k - 11, 7);
        };
        s.bits(0, 1);
        zeros(&mut s, 138);
        zeros(&mut s, 117);
        s.bits(0, 1);
        zeros(&mut s, 30);
        s.bits(0, 2);
        for _ in 0..n {
            s.bits(0, 1);
        }
        s.bits(1, 1);
        let file = zip_of(&s.finish(), lits.len() + n);
        let trips = round_trip("HLIT 287", &file);
        let [trip] = &trips[..] else { panic!("one unit") };
        let raw = &file[trip.unit.offset as usize..(trip.unit.offset + trip.unit.len) as usize];
        let enc = crate::encode(&trip.unit, raw, crate::Effort::Full, false)
            .expect("the first block is coded");
        let parts = heads(&unpack(&enc.blob), trip.unit.len);
        let deflate: Vec<u64> = parts.iter().filter(|p| p.0 == DEFLATE).map(|p| p.1[0]).collect();
        assert_eq!(deflate, [first as u64], "DEFLATE parts");
    }

    /// Packs built to make a decoder size buffers from counts: a valid one of a million
    /// one-byte literal parts decodes within the limit `decode` itself computes, and part or
    /// piece counts the bytes cannot hold, or empty parts, are refused having allocated nothing
    /// but the pack.
    #[test]
    fn crafted_packs_stay_within_the_limit() {
        let raw: Vec<u8> = (0..1u32 << 20).map(|i| (i * 7 + i / 251) as u8).collect();
        let raw_len = raw.len() as u64;
        let mut pack = Vec::new();
        varint::put(&mut pack, raw_len);
        for _ in 0..raw.len() {
            pack.extend_from_slice(&[LITERAL, 1]);
        }
        pack.extend_from_slice(&raw);
        let blob = store(&pack);
        let limit = dec_mem(blob.len() as u64, pack.len() as u64, 0, raw_len, 0);
        let mut out = Vec::new();
        let (res, peak) =
            peak_of(|| decode(Transform::DeflatePack, &blob, raw_len, limit, &mut out));
        assert!(res.is_ok() && out == raw, "{res:?}");
        assert!(peak + blob.len() as u64 <= limit, "{peak} over {limit}");

        let with_count = |n: u64, rest: &[u8]| {
            let mut p = Vec::new();
            varint::put(&mut p, n);
            p.extend_from_slice(rest);
            p
        };
        let empty_literals = with_count(4000, &[LITERAL, 0].repeat(4000));
        let too_many_parts = with_count(1 << 40, &[LITERAL, 1, b'x']);
        let mut chunked = vec![CHUNKED, 1, 0, 1, 2, 4];
        varint::put(&mut chunked, raw_len / 12);
        chunked.extend_from_slice(&[0, 0, 0, 0, 0].repeat(50_000));
        let many_pieces = with_count(1, &chunked);
        for (what, pack) in [
            ("empty literals", empty_literals),
            ("too many parts", too_many_parts),
            ("many pieces", many_pieces),
        ] {
            let blob = store(&pack);
            let mut out = Vec::new();
            let (res, peak) =
                peak_of(|| decode(Transform::DeflatePack, &blob, raw_len, u64::MAX, &mut out));
            assert!(matches!(res, Err(TypedError::Corrupt(_))), "{what}: {res:?}");
            assert!(peak <= pack.len() as u64, "{what}: allocated {peak}");
        }
    }

    /// A part header as plain values: kind, its fields in pack order, and its pieces.
    type Head = (u8, Vec<u64>, Vec<(u64, u32)>);

    fn heads(pack: &[u8], raw_len: u64) -> Vec<Head> {
        let (n, mut pos, _, _) = check_parts(pack, raw_len).unwrap();
        let mut heads = Vec::new();
        for _ in 0..n {
            heads.push(match read_part(pack, &mut pos, raw_len).unwrap() {
                Part::Literal(len) => (LITERAL, vec![len as u64], Vec::new()),
                Part::Deflate { deflate, plain, corr } => {
                    (DEFLATE, vec![deflate as u64, plain as u64, corr as u64], vec![])
                }
                Part::Chunked { deflate, plain, corr, head, tail, count, mut pieces_at } => {
                    let fields = [deflate, plain, corr, head, tail].map(|v| v as u64);
                    let pieces = (0..count)
                        .map(|_| piece(pack, &mut pieces_at, raw_len).unwrap())
                        .map(|(len, crc)| (len as u64, crc))
                        .collect();
                    (CHUNKED, fields.to_vec(), pieces)
                }
            });
        }
        heads
    }

    fn put_heads(heads: &[Head]) -> Vec<u8> {
        let mut out = Vec::new();
        varint::put(&mut out, heads.len() as u64);
        for (kind, fields, pieces) in heads {
            out.push(*kind);
            if *kind != CHUNKED {
                fields.iter().for_each(|&v| varint::put(&mut out, v));
                continue;
            }
            fields[..3].iter().for_each(|&v| varint::put(&mut out, v));
            out.extend_from_slice(&[fields[3] as u8, fields[4] as u8]);
            varint::put(&mut out, pieces.len() as u64);
            for &(len, crc) in pieces {
                varint::put(&mut out, len);
                out.extend_from_slice(&crc.to_le_bytes());
            }
        }
        out
    }

    /// A header change that keeps the length sums, so the pack passes the header check more
    /// often than with random bytes: a literal split into up to 4,096 parts, bytes moved between
    /// two literals (one may end up empty), between two IDAT pieces, or between a stream's
    /// corrections and plain text.
    fn reshape(rng: &mut Rng, s: &Seed) -> Vec<u8> {
        let mut h = heads(&s.pack, s.raw_len);
        let (i, j) = (rng.below(h.len()), rng.below(h.len()));
        match (rng.below(4), h[i].0) {
            (0, LITERAL) => {
                let len = h[i].1[0];
                let k = 1 + rng.below(len.min(4096) as usize) as u64;
                h[i].1[0] = len - (k - 1);
                for _ in 1..k {
                    h.insert(i, (LITERAL, vec![1], Vec::new()));
                }
            }
            (1, LITERAL) if h[j].0 == LITERAL && i != j => {
                let d = rng.below(h[i].1[0] as usize + 1) as u64;
                h[i].1[0] -= d;
                h[j].1[0] += d;
            }
            (2, CHUNKED) if h[i].2.len() > 1 => {
                let n = h[i].2.len();
                let (a, b) = (rng.below(n), rng.below(n));
                let d = rng.below(h[i].2[a].0 as usize + 1) as u64;
                h[i].2[a].0 -= d;
                h[i].2[b].0 += d;
            }
            (_, DEFLATE | CHUNKED) => {
                let (plain, corr) = (h[i].1[1], h[i].1[2]);
                let d = rng.below(plain.min(corr) as usize + 1) as u64;
                let (p, c) =
                    if rng.below(2) == 0 { (plain - d, corr + d) } else { (plain + d, corr - d) };
                (h[i].1[1], h[i].1[2]) = (p, c);
            }
            _ => {}
        }
        let mut pack = put_heads(&h);
        pack.extend_from_slice(&s.pack[s.bodies_at..]);
        pack
    }

    /// `FUZZ_CASES` packs with changed part headers (random bytes, or `reshape`), as STORE
    /// blobs. The header check never allocates. A pack that passes it and still hands preflate
    /// the seed's exact corrections and plain bytes is decoded in full within
    /// `mem_limit + FUZZ_SLACK`; one that hands preflate other bytes is left to
    /// `mutated_corrections`, which runs every case under a hard cap.
    #[test]
    fn mutated_pack_headers() {
        let seeds = seeds();
        let mut rng = Rng(0x0BAD_C0DE_1234_5679);
        let (mut passed, mut decoded, mut decoded_ok, mut to_preflate, mut panics) =
            (0, 0, 0, 0, 0);
        for case in 0..FUZZ_CASES {
            let s = &seeds[case % seeds.len()];
            let pack = if case % 2 == 0 {
                reshape(&mut rng, s)
            } else {
                let mut p = mutate(&mut rng, &s.pack[..s.bodies_at]);
                p.extend_from_slice(&s.pack[s.bodies_at..]);
                p
            };
            let (checked, peak) = peak_of(|| check_parts(&pack, s.raw_len));
            assert_eq!(peak, 0, "case {case}: the header check allocated");
            if checked.is_err() {
                continue;
            }
            passed += 1;
            let same = streams(&pack, s.raw_len)
                .iter()
                .map(|(c, p)| (&pack[c.clone()], &pack[p.clone()]))
                .eq(s.streams.iter().map(|(c, p)| (&s.pack[c.clone()], &s.pack[p.clone()])));
            if !same {
                to_preflate += 1;
                continue;
            }
            let blob = store(&pack);
            let limit = s.dec_mem + blob.len() as u64;
            let mut out = Vec::new();
            let (res, peak) = peak_of(|| {
                guarded("pack", || {
                    decode(Transform::DeflatePack, &blob, s.raw_len, limit, &mut out)
                })
            });
            assert!(
                peak + blob.len() as u64 <= limit + FUZZ_SLACK,
                "case {case}: decode allocated {peak} under a limit of {limit}"
            );
            decoded += 1;
            match res {
                None => panics += 1,
                Some(Ok(())) => decoded_ok += 1,
                Some(Err(_)) => {}
            }
        }
        println!(
            "mutated pack headers: {FUZZ_CASES} cases, {passed} passed the header check, \
             {decoded} decoded ({decoded_ok} Ok), {to_preflate} changed preflate's input, \
             {panics} dependency panics"
        );
    }

    /// One mutation of a fixed-length range, so the pack still parses.
    fn scramble(rng: &mut Rng, r: &mut [u8]) {
        let len = r.len();
        match rng.below(4) {
            0 => {
                for _ in 0..1 + rng.below(4) {
                    r[rng.below(len)] ^= 1 << rng.below(8);
                }
            }
            1 => r[rng.below(len)..].fill(0),
            2 => r[rng.below(len)..].fill(0xFF),
            _ => {
                let i = rng.below(len);
                let end = (i + 8).min(len);
                for b in &mut r[i..end] {
                    *b = rng.next() as u8;
                }
            }
        }
    }

    /// The case `mutated_corrections` runs as number `case`: a seed pack with its corrections
    /// or plain bytes changed (or, one time in four, its part headers), as a STORE blob.
    fn corrections_case(seeds: &[Seed], case: usize) -> (&Seed, Vec<u8>) {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (case as u64 + 1).wrapping_mul(0xA24B_AED4));
        let s = &seeds[case % seeds.len()];
        let mut pack = s.pack.clone();
        let pick = rng.below(8);
        if pick == 0 {
            pack = reshape(&mut rng, s);
        } else if pick == 1 {
            pack = mutate(&mut rng, &s.pack[..s.bodies_at]);
            pack.extend_from_slice(&s.pack[s.bodies_at..]);
        } else {
            let (c, p) = s.streams[rng.below(s.streams.len())].clone();
            let r = if rng.below(4) == 0 && !p.is_empty() { p } else { c };
            scramble(&mut rng, &mut pack[r]);
        }
        (s, store(&pack))
    }

    /// Child side of `mutated_corrections`: runs cases from `COMPURR_CORR_FROM` on, each under
    /// a hard cap of `mem_limit + FUZZ_SLACK` bytes, and prints one line per finished case with
    /// its peak and its time in milliseconds. A case that passes the cap aborts this process.
    #[test]
    #[ignore = "child process of mutated_corrections"]
    fn corrections_child() {
        let Some(from) =
            std::env::var("COMPURR_CORR_FROM").ok().and_then(|v| v.parse::<usize>().ok())
        else {
            return;
        };
        let seeds = seeds();
        for case in from..FUZZ_CASES {
            let (s, blob) = corrections_case(&seeds, case);
            let limit = s.dec_mem + blob.len() as u64;
            let mut out = Vec::new();
            let extra = limit - blob.len() as u64 + FUZZ_SLACK;
            let started = std::time::Instant::now();
            let (res, peak) = peak_of(|| {
                cap_above_live(extra, || {
                    guarded("corrections", || {
                        decode(Transform::DeflatePack, &blob, s.raw_len, limit, &mut out)
                    })
                })
            });
            let kind = match res {
                None => format!("panic {}", last_panic_site()),
                Some(Ok(())) => "ok".into(),
                Some(Err(TypedError::Limit(_))) => "limit".into(),
                Some(Err(_)) => "corrupt".into(),
            };
            println!("case\t{case}\t{kind}\t{peak}\t{}", started.elapsed().as_millis());
        }
    }

    /// How long `mutated_corrections` waits for a child's next line: a case takes milliseconds,
    /// and a child starts (seven fixtures encoded) in about a second.
    const CASE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

    /// `FUZZ_CASES` packs with garbled preflate corrections or plain bytes, decoded in child
    /// processes under a hard allocation cap, so a case that runs past `mem_limit + FUZZ_SLACK`
    /// aborts its child and is counted instead of eating RAM, and one that prints nothing for
    /// `CASE_TIMEOUT` has its child killed and is counted too. The published preflate-rs 0.7.6
    /// loops without end when corrections run out (every further bit reads as a misprediction,
    /// so the end-of-stream flag never comes) and sizes each block's token buffer from a decoded
    /// count: 13 of these cases passed the cap with it. `recreate` calls the bounded function of
    /// the vendored copy, and none may.
    #[test]
    fn mutated_corrections() {
        let exe = std::env::current_exe().unwrap();
        let mut from = 0;
        let mut kinds = std::collections::BTreeMap::<String, usize>::new();
        let mut over = Vec::new();
        let mut slowest_ms = 0u64;
        while from < FUZZ_CASES {
            let mut child = Command::new(&exe)
                .args([
                    "--exact",
                    "deflate::tests::corrections_child",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("COMPURR_CORR_FROM", from.to_string())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut next = from;
            // The lines come through a channel so that a child that stops printing (a case
            // that never ends) is killed and counted, not waited for.
            let (tx, rx) = std::sync::mpsc::channel();
            let stdout = child.stdout.take().unwrap();
            let reader = std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    if tx.send(line.unwrap()).is_err() {
                        break;
                    }
                }
            });
            loop {
                let line = match rx.recv_timeout(CASE_TIMEOUT) {
                    Ok(line) => line,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        child.kill().unwrap();
                        break;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                };
                // libtest prints the test name on the same line as the first case.
                let Some(at) = line.find("case\t") else {
                    continue;
                };
                if let ["case", case, kind, _, ms] = line[at..].split('\t').collect::<Vec<_>>()[..]
                {
                    next = case.parse::<usize>().unwrap() + 1;
                    *kinds.entry(kind.to_string()).or_default() += 1;
                    slowest_ms = slowest_ms.max(ms.parse().unwrap());
                }
            }
            child.wait().unwrap();
            reader.join().unwrap();
            if next < FUZZ_CASES {
                over.push(next);
                next += 1;
            }
            from = next;
        }
        println!(
            "mutated corrections: {FUZZ_CASES} cases, {kinds:?}, slowest {slowest_ms} ms, \
             {} over the cap: {:?}",
            over.len(),
            &over[..over.len().min(40)]
        );
        assert!(
            over.is_empty(),
            "{} cases passed mem_limit or ran over {CASE_TIMEOUT:?}",
            over.len()
        );
    }
}
