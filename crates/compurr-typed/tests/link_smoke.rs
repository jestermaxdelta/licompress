//! Link smoke tests: every third-party codec this crate depends on really links and round-trips
//! on this toolchain. They exercise the crates directly, not our routes.

use std::io::Cursor;

/// A deterministic byte stream (xorshift), so the tests need no fixtures beyond the JPEG.
fn noise(seed: u32) -> impl FnMut() -> u32 {
    let mut state = seed;
    move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    }
}

#[test]
fn lepton_jpeg_round_trips_a_small_jpeg() {
    use lepton_jpeg::{EnabledFeatures, SingleThreadPool, decode_lepton, encode_lepton};

    // 96 x 64 baseline 4:2:0 JPEG written by Pillow (quality 85); 2,017 bytes.
    let jpeg: &[u8] = include_bytes!("data/tiny.jpg");
    let mut features = EnabledFeatures::compat_lepton_vector_write();
    features.max_processor_threads = 1;
    features.max_partitions = 1;
    let pool = SingleThreadPool::default();

    let mut lepton = Cursor::new(Vec::new());
    encode_lepton(&mut Cursor::new(jpeg), &mut lepton, &features, &pool).unwrap();
    let lepton = lepton.into_inner();
    assert!(!lepton.is_empty());
    assert!(lepton.len() < jpeg.len(), "{} >= {}", lepton.len(), jpeg.len());

    features.max_jpeg_file_size = jpeg.len() as u32;
    let mut back = Vec::new();
    decode_lepton(&mut Cursor::new(&lepton), &mut back, &features, &pool).unwrap();
    assert_eq!(back, jpeg);
}

#[test]
fn lepton_jpeg_fails_cleanly_on_garbage() {
    use lepton_jpeg::{EnabledFeatures, SingleThreadPool, decode_lepton, encode_lepton};

    let mut next = noise(7);
    let garbage: Vec<u8> = (0..4096).map(|_| next() as u8).collect();
    let features = EnabledFeatures::compat_lepton_vector_write();
    let pool = SingleThreadPool::default();
    let mut out = Cursor::new(Vec::new());
    assert!(encode_lepton(&mut Cursor::new(&garbage), &mut out, &features, &pool).is_err());
    let mut back = Vec::new();
    assert!(decode_lepton(&mut Cursor::new(&garbage), &mut back, &features, &pool).is_err());
}

/// A zlib stream (RFC 1950) around one fixed-Huffman Deflate block of literals (RFC 1951 3.2.6).
#[cfg(feature = "deflate")]
fn zlib_stream(data: &[u8]) -> Vec<u8> {
    struct Bits {
        out: Vec<u8>,
        acc: u32,
        n: u32,
    }
    impl Bits {
        /// Deflate packs fields from the least significant bit.
        fn put(&mut self, value: u32, bits: u32) {
            self.acc |= value << self.n;
            self.n += bits;
            while self.n >= 8 {
                self.out.push(self.acc as u8);
                self.acc >>= 8;
                self.n -= 8;
            }
        }
        /// Huffman codes go in most significant bit first.
        fn code(&mut self, code: u32, bits: u32) {
            self.put(code.reverse_bits() >> (32 - bits), bits);
        }
    }

    let mut w = Bits { out: vec![0x78, 0x01], acc: 0, n: 0 };
    w.put(1, 1); // BFINAL
    w.put(1, 2); // BTYPE = fixed Huffman
    for &b in data {
        match b {
            0..=143 => w.code(0x30 + u32::from(b), 8),
            144..=255 => w.code(0x190 + u32::from(b) - 144, 9),
        }
    }
    w.code(0, 7); // end of block
    if w.n > 0 {
        w.put(0, 8 - w.n);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    let mut out = w.out;
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

#[cfg(feature = "deflate")]
#[test]
fn preflate_round_trips_a_deflate_stream() {
    use preflate_rs::{
        PreflateConfig, preflate_whole_deflate_stream, recreate_whole_deflate_stream,
    };

    let words = ["loaf", "purr", "knead", "mint", "archive", "quiet", "small", "files"];
    let mut next = noise(42);
    let mut text = Vec::new();
    while text.len() < 4096 {
        text.extend_from_slice(words[next() as usize % words.len()].as_bytes());
        text.push(b' ');
    }

    let zlib = zlib_stream(&text);
    // preflate works on the raw Deflate stream: no 2-byte zlib header, no Adler-32.
    let deflate = &zlib[2..zlib.len() - 4];

    let (result, plain) =
        preflate_whole_deflate_stream(deflate, &PreflateConfig::default()).unwrap();
    assert_eq!(result.compressed_size, deflate.len());
    assert_eq!(plain.text(), text);

    let rebuilt = recreate_whole_deflate_stream(plain.text(), &result.corrections).unwrap();
    assert_eq!(rebuilt, deflate);
}

#[test]
fn flac_codec_round_trips_one_second_of_pcm() {
    use flac_codec::decode::FlacSampleReader;
    use flac_codec::encode::{FlacSampleWriter, Options};

    const RATE: u32 = 44_100;
    const CHANNELS: u8 = 2;
    // One second of 16-bit stereo: two sines plus a little noise, interleaved.
    let mut next = noise(1234);
    let mut samples = Vec::with_capacity(RATE as usize * usize::from(CHANNELS));
    for i in 0..RATE {
        let t = i as f64 / f64::from(RATE);
        let left = (t * 440.0 * std::f64::consts::TAU).sin() * 12_000.0;
        let right = (t * 660.0 * std::f64::consts::TAU).sin() * 9_000.0;
        samples.push(left as i32 + (next() % 64) as i32 - 32);
        samples.push(right as i32 + (next() % 64) as i32 - 32);
    }

    let mut flac = Cursor::new(Vec::new());
    let mut writer = FlacSampleWriter::new(
        &mut flac,
        Options::best().no_padding().no_seektable(),
        RATE,
        16,
        CHANNELS,
        Some(samples.len() as u64),
    )
    .unwrap();
    writer.write(&samples).unwrap();
    writer.finalize().unwrap();
    let flac = flac.into_inner();
    assert_eq!(&flac[..4], b"fLaC");
    assert!(flac.len() < samples.len() * 2, "{} bytes", flac.len());

    let mut back = Vec::new();
    FlacSampleReader::new(Cursor::new(&flac)).unwrap().read_to_end(&mut back).unwrap();
    assert_eq!(back, samples);
}
