//! The one decoder behind verify, extract, test and salvage (section 7, "Decode strategy").
//!
//! One front-to-back pass when the archive's `max_open_mem_kib` fits the budget: the calling thread
//! reads frames and hands each payload to a thread per open chunk. Otherwise one pass per chunk,
//! each on its own handle, as many side by side as their `M(chunk)` allows.
//!
//! In both, the typed extents of a STORE chunk go to a pool of workers ("Typed extents decode in
//! parallel"): each is admitted by its own `mem_kib` against what the budget leaves, and the
//! chunk's thread delivers their outputs in extent order.

use std::collections::{BTreeSet, VecDeque};
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use compurr_format::{Chunk, Codec, DISCARD, Extent, FormatError, Index, Reader};

use crate::mem::{Gate, Permit};
use crate::{Error, FIXED, Job, codec};

/// An archive whose trailer, header and index passed `Reader::open`.
pub(crate) struct Archive {
    /// Extended-length path.
    pub path: PathBuf,
    /// Length of the whole file.
    pub len: u64,
    pub index: Index,
    pub raw_index_len: u64,
    base: u64,
    header_len: u16,
    index_offset: u64,
}

/// Maps a format error met while opening `archive` to the engine's error.
pub(crate) fn open_error(archive: &Path, e: FormatError) -> Error {
    let shown = crate::paths::display(archive);
    match e {
        FormatError::Io(e) => Error::Io { op: "read", path: shown, code: crate::sys::code(&e) },
        FormatError::NotAnArchive => Error::NotAnArchive(shown),
        FormatError::NewerVersion { .. } => {
            Error::Unsupported { what: "it was made by a newer version of Compurr" }
        }
        FormatError::UnknownFeature { .. } => {
            Error::Unsupported { what: "it uses a feature this build cannot decode" }
        }
        cause => Error::Corrupt { archive: shown, entries: Vec::new(), cause },
    }
}

pub(crate) fn open(path: &Path) -> Result<Archive, Error> {
    let file = File::open(path).map_err(|e| open_error(path, FormatError::Io(e)))?;
    let len = file.metadata().map_err(|e| open_error(path, FormatError::Io(e)))?.len();
    let (reader, index, raw_index_len) = Reader::open_with_size(
        BufReader::with_capacity(64 << 10, file),
        compurr_typed::supported_features(),
    )
    .map_err(|e| open_error(path, e))?;
    Ok(Archive {
        path: path.to_owned(),
        len,
        raw_index_len,
        index,
        base: reader.base(),
        header_len: reader.header_len(),
        index_offset: reader.index_offset(),
    })
}

impl Archive {
    /// Reads every data frame once more, in file order, and checks its tag. Decodes nothing.
    pub(crate) fn frames_intact(&self, job: &Job) -> Result<bool, Error> {
        let read = |e| open_error(&self.path, FormatError::Io(e));
        let file = File::open(&self.path).map_err(read)?;
        let mut reader = Reader::attach(
            BufReader::with_capacity(64 << 10, file),
            self.base,
            self.header_len,
            self.index_offset,
            self.index.chunks.len() as u32,
        );
        let mut payload = Vec::new();
        let mut more = reader.seek_frame(u64::from(self.header_len)).map(|()| true);
        loop {
            match more {
                Ok(true) => {}
                Ok(false) => return Ok(true),
                Err(FormatError::Io(e)) => return Err(read(e)),
                Err(_) => return Ok(false),
            }
            job.check()?;
            more = reader.next_frame(&mut payload).map(|f| f.is_some());
        }
    }
}

/// What failed. `(chunk, None)` is every extent of a chunk; `(chunk, Some(k))` only its typed
/// extent `k` (the chunk's stream itself was fine).
#[derive(Default, Debug)]
pub(crate) struct Damage {
    pub bad: Vec<(u32, Option<u32>)>,
    pub cause: Option<FormatError>,
}

impl Damage {
    fn mark(&mut self, chunk: u32, extent: Option<u32>, cause: Option<FormatError>) {
        self.bad.push((chunk, extent));
        if self.cause.is_none() {
            self.cause = cause;
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.bad.is_empty()
    }

    /// Entries with a damaged extent, and every duplicate of such an entry.
    pub(crate) fn entries(&self, index: &Index) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        for &(chunk, extent) in &self.bad {
            let extents = &index.chunks[chunk as usize].extents;
            match extent {
                Some(k) => {
                    out.insert(extents[k as usize].entry);
                }
                None => out.extend(extents.iter().map(|e| e.entry)),
            }
        }
        out.remove(&DISCARD);
        for (i, e) in index.entries.iter().enumerate() {
            if e.dup_of.is_some_and(|d| out.contains(&d)) {
                out.insert(i as u32);
            }
        }
        out
    }

    pub(crate) fn take_cause(&mut self) -> FormatError {
        self.cause.take().unwrap_or(FormatError::BadFrame {
            offset: 0,
            why: "an extent does not match its hash",
        })
    }
}

/// Where decoded file bytes go.
pub(crate) trait Sink: Sync {
    /// A writer for the bytes of `entry` from offset `off` on.
    fn open(&self, entry: u32, off: u64) -> Result<Box<dyn Write + '_>, Error>;
    /// The error for a failed write into `entry`.
    fn write_error(&self, entry: u32, e: io::Error) -> Error;
    /// Told how many typed extents of one chunk are with the workers, each time one more is
    /// handed over. Tests watch it; the real sinks have no use for it.
    fn typed_in_flight(&self, _count: usize) {}
}

/// Verify and test: decode, hash, keep nothing.
pub(crate) struct NoSink;

impl Sink for NoSink {
    fn open(&self, _: u32, _: u64) -> Result<Box<dyn Write + '_>, Error> {
        Ok(Box::new(io::sink()))
    }

    fn write_error(&self, _: u32, _: io::Error) -> Error {
        Error::Internal("writing to nowhere failed")
    }
}

/// The payloads of one chunk's frames, in order; `None` after its LAST frame.
trait FrameSource {
    fn next(&mut self) -> Result<Option<Vec<u8>>, FormatError>;
}

/// A chunk's frames as a byte stream for its codec.
struct Frames<'a, 'j> {
    src: &'a mut dyn FrameSource,
    buf: Vec<u8>,
    pos: usize,
    end: bool,
    err: Option<FormatError>,
    stopped: bool,
    job: &'a Job<'j>,
}

impl Read for Frames<'_, '_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.pos == self.buf.len() {
            if self.end || out.is_empty() {
                return Ok(0);
            }
            if self.job.check().is_err() {
                self.stopped = true;
                return Err(io::Error::other("stopped"));
            }
            match self.src.next() {
                Ok(Some(p)) => {
                    self.buf = p;
                    self.pos = 0;
                }
                Ok(None) => self.end = true,
                Err(e) => {
                    self.err = Some(e);
                    return Err(io::Error::other("frame"));
                }
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

struct Ctx<'a, 'j> {
    /// The archive file, for error messages.
    path: &'a Path,
    sink: &'a dyn Sink,
    progress: &'a AtomicU64,
    job: &'a Job<'j>,
    /// The memory the pass may still hand out (`decode_all` says what it holds).
    gate: &'a Gate,
    /// The workers for typed extents; None when there is one thread or nothing to share out.
    pool: Option<&'a TypedPool>,
}

/// Where a worker leaves the outcome of one typed extent: the original bytes, or None when the
/// blob does not decode to its hash.
#[derive(Default)]
struct Slot {
    out: Mutex<Option<Option<Vec<u8>>>>,
    ready: Condvar,
}

/// One typed extent on its way through a worker.
struct Task {
    extent: Extent,
    blob: Vec<u8>,
    slot: Arc<Slot>,
}

/// The workers that decode typed extents side by side, one pool per decode pass. The thread of
/// each chunk hands blobs in and collects the outputs in extent order.
struct TypedPool {
    /// Waiting tasks, and whether the pass is over.
    queue: Mutex<(VecDeque<Task>, bool)>,
    ready: Condvar,
    threads: usize,
}

impl TypedPool {
    fn new(threads: usize) -> TypedPool {
        TypedPool { queue: Mutex::new((VecDeque::new(), false)), ready: Condvar::new(), threads }
    }

    fn push(&self, task: Task) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.0.push_back(task);
        self.ready.notify_one();
    }

    /// One worker thread: decodes tasks until the pool is closed.
    fn work(&self, job: &Job) {
        crate::sys::worker_thread(job);
        loop {
            let task = {
                let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(task) = q.0.pop_front() {
                        break task;
                    }
                    if q.1 {
                        return;
                    }
                    q = self.ready.wait(q).unwrap_or_else(|e| e.into_inner());
                }
            };
            // After a stop nobody takes the output: no new uninterruptible decode starts.
            let out = if job.stopped() { None } else { decode_typed(&task.extent, &task.blob) };
            *task.slot.out.lock().unwrap_or_else(|e| e.into_inner()) = Some(out);
            task.slot.ready.notify_one();
        }
    }
}

/// Ends the pool's threads when the pass is over, by panic too.
struct Close<'a>(Option<&'a TypedPool>);

impl Drop for Close<'_> {
    fn drop(&mut self) {
        if let Some(pool) = self.0 {
            pool.queue.lock().unwrap_or_else(|e| e.into_inner()).1 = true;
            pool.ready.notify_all();
        }
    }
}

/// The original bytes of a typed extent, or None when its blob does not decode to its hash.
fn decode_typed(ext: &Extent, blob: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let limit = u64::from(ext.mem_kib) * 1024;
    let ok = std::panic::catch_unwind(AssertUnwindSafe(|| {
        compurr_typed::decode(ext.transform, blob, ext.raw_len, limit, &mut out)
    }))
    .is_ok_and(|r| r.is_ok());
    (ok && compurr_format::hash128(&out) == ext.hash).then_some(out)
}

/// A typed extent that is with a worker. `permit` is None for the one extent that the chunk's
/// own `M(chunk)` covers.
struct Flight<'a> {
    k: u32,
    slot: Arc<Slot>,
    permit: Option<Permit<'a>>,
}

/// Hands the output of typed extent `k` to the sink, or marks the extent as damaged.
fn deliver(
    ctx: &Ctx,
    chunk: &Chunk,
    k: u32,
    out: Option<Vec<u8>>,
    bad: &mut ChunkDamage,
) -> Result<(), Error> {
    let ext = &chunk.extents[k as usize];
    let Some(out) = out else {
        bad.push((
            Some(k),
            Some(FormatError::BadFrame {
                offset: chunk.first_frame,
                why: "a typed extent does not decode to its hash",
            }),
        ));
        return Ok(());
    };
    if ext.entry != DISCARD {
        let mut w = ctx.sink.open(ext.entry, ext.raw_off)?;
        w.write_all(&out)
            .and_then(|()| w.flush())
            .map_err(|e| ctx.sink.write_error(ext.entry, e))?;
        ctx.progress.fetch_add(ext.raw_len, Ordering::Relaxed);
    }
    Ok(())
}

/// Waits for the oldest typed extent in flight and delivers it. Returns whether it was the one
/// the chunk's own share covered.
fn land(
    ctx: &Ctx,
    chunk: &Chunk,
    flight: &mut VecDeque<Flight>,
    bad: &mut ChunkDamage,
) -> Result<bool, Error> {
    let Some(f) = flight.pop_front() else {
        return Ok(true);
    };
    // Every task that was handed in gets its answer: the workers outlive the chunk threads.
    let out = {
        let mut out = f.slot.out.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match out.take() {
                Some(out) => break out,
                None => out = f.slot.ready.wait(out).unwrap_or_else(|e| e.into_inner()),
            }
        }
    };
    deliver(ctx, chunk, f.k, out, bad)?;
    Ok(f.permit.is_none())
}

impl Ctx<'_, '_> {
    fn read_error(&self, e: io::Error) -> Error {
        Error::Io { op: "read", path: crate::paths::display(self.path), code: crate::sys::code(&e) }
    }
}

fn hash16(h: &blake3::Hasher) -> [u8; 16] {
    let mut out = [0; 16];
    out.copy_from_slice(&h.finalize().as_bytes()[..16]);
    out
}

/// Damaged entries of one chunk (None: the whole chunk), each with the cause if one is known.
pub(crate) type ChunkDamage = Vec<(Option<u32>, Option<FormatError>)>;

/// Decodes one chunk. Returns its damage; Err only for a failed write, a failed read of the
/// archive file, or a stop.
fn decode_chunk(ctx: &Ctx, chunk: &Chunk, src: &mut dyn FrameSource) -> Result<ChunkDamage, Error> {
    let whole = |why| FormatError::BadFrame { offset: chunk.first_frame, why };
    let mut bad = Vec::new();
    let mut frames = Frames {
        src,
        buf: Vec::new(),
        pos: 0,
        end: false,
        err: None,
        stopped: false,
        job: ctx.job,
    };
    let mut stream_bad = false;
    {
        let mut dec = match codec::decoder(chunk.codec, Box::new(&mut frames)) {
            Ok(d) => Some(d),
            Err(_) => {
                stream_bad = true;
                None
            }
        };
        if let Some(dec) = dec.as_mut() {
            let mut buf = vec![0u8; 64 << 10];
            // Typed extents with the workers, oldest first, and whether the chunk's own share of
            // memory (`M(chunk)` counts its largest typed extent once) is free for the next one.
            let mut flight: VecDeque<Flight> = VecDeque::new();
            let mut own_free = true;
            'extents: for (k, ext) in chunk.extents.iter().enumerate() {
                let discard = ext.entry == DISCARD;
                if ext.transform.is_typed() {
                    ctx.job.check()?;
                    // Admission comes before the blob is read. With no room for one more, the
                    // oldest output goes out first; an empty flight always leaves the own share.
                    let mut permit = None;
                    if let Some(pool) = ctx.pool {
                        let want = u64::from(ext.mem_kib) * 1024;
                        loop {
                            if own_free {
                                own_free = false;
                                break;
                            }
                            if flight.len() < pool.threads {
                                permit = ctx.gate.try_acquire(want);
                                if permit.is_some() {
                                    break;
                                }
                            }
                            own_free = land(ctx, chunk, &mut flight, &mut bad)?;
                        }
                    }
                    let mut blob = vec![0u8; ext.enc_len as usize];
                    if dec.read_exact(&mut blob).is_err() {
                        stream_bad = true;
                        break;
                    }
                    let Some(pool) = ctx.pool else {
                        // One thread: one after the other, as section 3.9 describes.
                        let out = decode_typed(ext, &blob);
                        drop(blob);
                        deliver(ctx, chunk, k as u32, out, &mut bad)?;
                        continue;
                    };
                    let slot = Arc::new(Slot::default());
                    pool.push(Task { extent: ext.clone(), blob, slot: Arc::clone(&slot) });
                    flight.push_back(Flight { k: k as u32, slot, permit });
                    ctx.sink.typed_in_flight(flight.len());
                    continue;
                }
                // Outputs arrive in extent order: everything in flight goes out before this one.
                while !flight.is_empty() {
                    own_free |= land(ctx, chunk, &mut flight, &mut bad)?;
                }
                let take = Box::new((&mut *dec).take(ext.raw_len));
                let mut r = codec::unfilter(ext.transform, take);
                let mut w =
                    if discard { None } else { Some(ctx.sink.open(ext.entry, ext.raw_off)?) };
                let mut hasher = blake3::Hasher::new();
                let mut done = 0u64;
                loop {
                    ctx.job.check()?;
                    let n = match r.read(&mut buf) {
                        Ok(n) => n,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            stream_bad = true;
                            break 'extents;
                        }
                    };
                    if n == 0 {
                        break;
                    }
                    if let Some(w) = w.as_mut() {
                        hasher.update(&buf[..n]);
                        w.write_all(&buf[..n]).map_err(|e| ctx.sink.write_error(ext.entry, e))?;
                        ctx.progress.fetch_add(n as u64, Ordering::Relaxed);
                    }
                    done += n as u64;
                }
                if let Some(mut w) = w {
                    w.flush().map_err(|e| ctx.sink.write_error(ext.entry, e))?;
                }
                if done != ext.raw_len {
                    stream_bad = true;
                    break;
                }
                if !discard && hash16(&hasher) != ext.hash {
                    bad.push((None, Some(whole("an extent does not match its hash"))));
                }
            }
            // A damaged stream condemns the whole chunk; otherwise the last outputs go out.
            while !stream_bad && !flight.is_empty() {
                land(ctx, chunk, &mut flight, &mut bad)?;
            }
            // The stream must end exactly here (PPMd has no end mark of its own).
            if !stream_bad && !matches!(chunk.codec, Codec::Ppmd7 { .. }) {
                let mut one = [0u8; 1];
                if !matches!(dec.read(&mut one), Ok(0)) {
                    stream_bad = true;
                }
            }
        }
    }
    if frames.stopped {
        return Err(Error::Cancelled);
    }
    if stream_bad {
        let cause = match frames.err.take() {
            Some(FormatError::Io(e)) => return Err(ctx.read_error(e)),
            Some(e) => e,
            None => whole("the chunk's codec stream is damaged"),
        };
        return Ok(vec![(None, Some(cause))]);
    }
    // The rest of the chunk's frames, to its LAST one: tag-checked, and empty except for PPMd,
    // whose range coder may leave its final bytes unread.
    let ppmd = matches!(chunk.codec, Codec::Ppmd7 { .. });
    loop {
        match frames.src.next() {
            Ok(Some(p)) => {
                if !ppmd && !p.is_empty() {
                    bad.push((None, Some(whole("data follows the end of the chunk stream"))));
                }
            }
            Ok(None) => break,
            Err(FormatError::Io(e)) => return Err(ctx.read_error(e)),
            Err(e) => {
                bad.push((None, Some(e)));
                break;
            }
        }
    }
    Ok(bad)
}

/// One chunk's frames found by walking headers from its first frame on its own handle.
struct Walk {
    reader: Reader<BufReader<File>>,
    chunk: u32,
    seq: u32,
    done: bool,
}

impl FrameSource for Walk {
    fn next(&mut self) -> Result<Option<Vec<u8>>, FormatError> {
        if self.done {
            return Ok(None);
        }
        loop {
            let Some((h, off)) = self.reader.next_header()? else {
                return Err(FormatError::BadFrame {
                    offset: self.reader.index_offset(),
                    why: "a chunk ends without its LAST frame",
                });
            };
            if h.chunk != self.chunk {
                if self.seq == 0 {
                    return Err(FormatError::BadFrame {
                        offset: off,
                        why: "first_frame does not point at the chunk's first frame",
                    });
                }
                self.reader.skip_payload()?;
                continue;
            }
            if h.seq != self.seq {
                return Err(FormatError::BadFrame { offset: off, why: "frames out of sequence" });
            }
            let mut p = Vec::new();
            self.reader.read_payload(&mut p)?;
            self.seq += 1;
            self.done = h.last;
            return Ok(Some(p));
        }
    }
}

type Item = Result<(Vec<u8>, bool), FormatError>;

/// One chunk's frames handed over by the reading thread of a one-pass decode.
struct Chan {
    rx: mpsc::Receiver<Item>,
    first_frame: u64,
    done: bool,
}

impl FrameSource for Chan {
    fn next(&mut self) -> Result<Option<Vec<u8>>, FormatError> {
        if self.done {
            return Ok(None);
        }
        match self.rx.recv() {
            Ok(Ok((p, last))) => {
                self.done = last;
                Ok(Some(p))
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err(FormatError::BadFrame {
                offset: self.first_frame,
                why: "a chunk ends without its LAST frame",
            }),
        }
    }
}

/// Bytes the one-pass decoder needs for this archive.
pub(crate) fn one_pass_need(ar: &Archive) -> u64 {
    FIXED + 4 * ar.raw_index_len + u64::from(ar.index.info.max_open_mem_kib) * 1024
}

/// Decodes every chunk of `ar` into `sink`, adding produced file bytes to `progress`.
/// `per_chunk` forces the per-chunk strategy (salvage).
pub(crate) fn decode_all(
    ar: &Archive,
    sink: &dyn Sink,
    progress: &AtomicU64,
    budget: u64,
    workers: usize,
    per_chunk: bool,
    job: &Job,
) -> Result<Damage, Error> {
    let one = !per_chunk && one_pass_need(ar) <= budget;
    // What the pass may hand out. One pass: its open chunks are held within `max_open_mem_kib`
    // by the frame order, so the gate has only what the budget leaves beyond that, for typed
    // extents decoded side by side. Chunk by chunk: everything above the fixed overhead and the
    // index (at least the largest chunk), and every chunk takes its `M` from it first.
    let overhead = FIXED + 4 * ar.raw_index_len;
    let gate = Gate::new(if one {
        budget - one_pass_need(ar)
    } else {
        let largest = u64::from(ar.index.info.max_unit_mem_kib) * 1024;
        budget.saturating_sub(overhead).max(largest).max(1 << 20)
    });
    let typed =
        ar.index.chunks.iter().flat_map(|c| &c.extents).filter(|e| e.transform.is_typed()).count();
    let pool = (workers > 1 && typed > 1).then(|| TypedPool::new(workers.min(typed)));
    let damage = std::thread::scope(|s| {
        let _close = Close(pool.as_ref());
        if let Some(pool) = &pool {
            for _ in 0..pool.threads {
                s.spawn(|| pool.work(job));
            }
        }
        let ctx = Ctx { path: &ar.path, sink, progress, job, gate: &gate, pool: pool.as_ref() };
        if one { one_pass(&ctx, ar) } else { chunk_by_chunk(&ctx, ar, workers) }
    });
    job.merge(Ok(damage))
}

/// The frames of chunk `id`, read back from an archive that is still being written. Everything up
/// to the chunk's LAST frame must be in the file already.
fn walk_part(path: &Path, id: u32, first_frame: u64) -> Result<Walk, FormatError> {
    let file = File::open(path).map_err(FormatError::Io)?;
    let src = BufReader::with_capacity(64 << 10, file);
    // The index is not there yet, so nothing but the end of the file bounds the walk.
    let mut reader = Reader::attach(src, 0, compurr_format::HEADER_LEN, u64::MAX, u32::MAX);
    reader.seek_frame(first_frame)?;
    Ok(Walk { reader, chunk: id, seq: 0, done: false })
}

/// Reads a finished chunk back from the part file, decodes it and checks every hash.
pub(crate) fn check_chunk(
    path: &Path,
    id: u32,
    chunk: &Chunk,
    gate: &Gate,
    job: &Job,
) -> Result<ChunkDamage, Error> {
    let ctx = Ctx { path, sink: &NoSink, progress: &job.ctl.verified, job, gate, pool: None };
    match walk_part(path, id, chunk.first_frame) {
        Ok(mut walk) => decode_chunk(&ctx, chunk, &mut walk),
        Err(FormatError::Io(e)) => Err(ctx.read_error(e)),
        Err(e) => Ok(vec![(None, Some(e))]),
    }
}

fn add(damage: &Mutex<Damage>, chunk: u32, items: Vec<(Option<u32>, Option<FormatError>)>) {
    let mut d = damage.lock().unwrap_or_else(|e| e.into_inner());
    for (extent, cause) in items {
        d.mark(chunk, extent, cause);
    }
}

fn chunk_by_chunk(ctx: &Ctx, ar: &Archive, workers: usize) -> Damage {
    let chunks = &ar.index.chunks;
    let gate = ctx.gate;
    let next = AtomicUsize::new(0);
    let damage = Mutex::new(Damage::default());
    std::thread::scope(|s| {
        for _ in 0..workers.clamp(1, chunks.len().max(1)) {
            s.spawn(|| {
                crate::sys::worker_thread(ctx.job);
                loop {
                    let id = next.fetch_add(1, Ordering::Relaxed);
                    if id >= chunks.len() {
                        break;
                    }
                    let chunk = &chunks[id];
                    let want = u64::from(chunk.mem_kib()) * 1024;
                    let Ok(_permit) = gate.acquire(want, &|| ctx.job.stopped()) else {
                        break;
                    };
                    let run = || -> Result<Vec<_>, Error> {
                        let file = File::open(&ar.path).map_err(|e| ctx.read_error(e))?;
                        let mut reader = Reader::attach(
                            BufReader::with_capacity(64 << 10, file),
                            ar.base,
                            ar.header_len,
                            ar.index_offset,
                            chunks.len() as u32,
                        );
                        if let Err(e) = reader.seek_frame(chunk.first_frame) {
                            return match e {
                                FormatError::Io(e) => Err(ctx.read_error(e)),
                                e => Ok(vec![(None, Some(e))]),
                            };
                        }
                        let mut walk = Walk { reader, chunk: id as u32, seq: 0, done: false };
                        decode_chunk(ctx, chunk, &mut walk)
                    };
                    match run() {
                        Ok(items) => add(&damage, id as u32, items),
                        Err(e) => {
                            ctx.job.fail(e);
                            break;
                        }
                    }
                }
            });
        }
    });
    damage.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// Gives a one-pass decoder's `M(chunk)` back when its thread ends, by panic too.
struct Live<'a>(&'a (Mutex<u64>, Condvar), u64);

impl Drop for Live<'_> {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap_or_else(|e| e.into_inner()) -= self.1;
        self.0.1.notify_all();
    }
}

enum State {
    New,
    Open(mpsc::SyncSender<Item>, u32),
    Closed,
    Dead,
}

fn one_pass(ctx: &Ctx, ar: &Archive) -> Damage {
    let chunks = &ar.index.chunks;
    let damage = Mutex::new(Damage::default());
    let file = match File::open(&ar.path) {
        Ok(f) => f,
        Err(e) => {
            ctx.job.fail(ctx.read_error(e));
            return Damage::default();
        }
    };
    let mut reader = Reader::attach(
        BufReader::with_capacity(ar.len.min(1 << 20) as usize, file),
        ar.base,
        ar.header_len,
        ar.index_offset,
        chunks.len() as u32,
    );
    // `attach` does no I/O: put the handle at the first frame.
    if !chunks.is_empty()
        && let Err(e) = reader.seek_frame(u64::from(ar.header_len))
    {
        match e {
            FormatError::Io(e) => ctx.job.fail(ctx.read_error(e)),
            e => {
                let mut d = Damage::default();
                for c in 0..chunks.len() as u32 {
                    d.mark(c, None, None);
                }
                d.cause = Some(e);
                return d;
            }
        }
        return Damage::default();
    }
    let max_open = u64::from(ar.index.info.max_open_mem_kib);
    let mut states: Vec<State> = chunks.iter().map(|_| State::New).collect();
    // M of every chunk whose decoder still runs, including chunks already past their LAST frame.
    let live = (Mutex::new(0u64), Condvar::new());
    let live = &live;
    std::thread::scope(|s| {
        let mut open_kib = 0u64;
        let mut lost: Option<FormatError> = None;
        loop {
            if ctx.job.check().is_err() {
                break;
            }
            let (h, off) = match reader.next_header() {
                Ok(Some(x)) => x,
                Ok(None) => break,
                Err(FormatError::Io(e)) => {
                    ctx.job.fail(ctx.read_error(e));
                    break;
                }
                Err(e) => {
                    lost = Some(e);
                    break;
                }
            };
            let c = h.chunk as usize;
            let m = u64::from(chunks[c].mem_kib());
            let mut skip = true;
            match &mut states[c] {
                State::New if h.seq == 0 && off != chunks[c].first_frame => {
                    let e = FormatError::BadFrame {
                        offset: off,
                        why: "first_frame does not point at the chunk's first frame",
                    };
                    add(&damage, c as u32, vec![(None, Some(e))]);
                    states[c] = State::Dead;
                }
                State::New if h.seq == 0 => {
                    open_kib += m;
                    if open_kib > max_open {
                        lost = Some(FormatError::BadFrame {
                            offset: off,
                            why: "more chunks are open at once than the index states",
                        });
                        break;
                    }
                    // Decoders of closed chunks may still run: wait until they leave room. They
                    // need no more frames, so they always finish.
                    {
                        let mut kib = live.0.lock().unwrap_or_else(|e| e.into_inner());
                        while *kib + m > max_open && !ctx.job.stopped() {
                            kib = live
                                .1
                                .wait_timeout(kib, Duration::from_millis(50))
                                .unwrap_or_else(|e| e.into_inner())
                                .0;
                        }
                        *kib += m;
                    }
                    let (tx, rx) = mpsc::sync_channel::<Item>(1);
                    let first_frame = chunks[c].first_frame;
                    let damage = &damage;
                    s.spawn(move || {
                        let _live = Live(live, m);
                        crate::sys::worker_thread(ctx.job);
                        let mut src = Chan { rx, first_frame, done: false };
                        match decode_chunk(ctx, &chunks[c], &mut src) {
                            Ok(items) => add(damage, c as u32, items),
                            Err(e) => ctx.job.fail(e),
                        }
                    });
                    states[c] = State::Open(tx, 0);
                    skip = false;
                }
                State::New => {
                    let e = FormatError::BadFrame { offset: off, why: "frames out of sequence" };
                    add(&damage, c as u32, vec![(None, Some(e))]);
                    states[c] = State::Dead;
                }
                State::Closed => {
                    let e = FormatError::BadFrame {
                        offset: off,
                        why: "a frame follows its chunk's LAST frame",
                    };
                    add(&damage, c as u32, vec![(None, Some(e))]);
                    states[c] = State::Dead;
                }
                State::Dead => {}
                State::Open(tx, seq) => {
                    if h.seq != *seq {
                        let _ = tx.send(Err(FormatError::BadFrame {
                            offset: off,
                            why: "frames out of sequence",
                        }));
                        states[c] = State::Dead;
                    } else {
                        skip = false;
                    }
                }
            }
            if skip {
                if let Err(e) = reader.skip_payload() {
                    match e {
                        FormatError::Io(e) => ctx.job.fail(ctx.read_error(e)),
                        e => lost = Some(e),
                    }
                    break;
                }
                continue;
            }
            let mut p = Vec::new();
            let read = reader.read_payload(&mut p);
            let State::Open(tx, seq) = &mut states[c] else { unreachable!() };
            match read {
                Ok(()) => {
                    let sent = tx.send(Ok((p, h.last))).is_ok();
                    *seq += 1;
                    if h.last {
                        open_kib -= m;
                        states[c] = State::Closed;
                    } else if !sent {
                        states[c] = State::Dead;
                    }
                }
                Err(FormatError::Io(e)) => {
                    ctx.job.fail(ctx.read_error(e));
                    break;
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                    open_kib -= m;
                    states[c] = State::Dead;
                }
            }
        }
        // Whatever is still open ends here; what never started is damaged.
        for (c, state) in states.iter_mut().enumerate() {
            match std::mem::replace(state, State::Dead) {
                State::New => add(
                    &damage,
                    c as u32,
                    vec![(
                        None,
                        Some(lost.take().unwrap_or(FormatError::BadFrame {
                            offset: chunks[c].first_frame,
                            why: "a chunk has no frames",
                        })),
                    )],
                ),
                State::Open(tx, _) => {
                    if let Some(e) = lost.take() {
                        let _ = tx.send(Err(e));
                    }
                }
                State::Closed | State::Dead => {}
            }
        }
    });
    damage.into_inner().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Control;
    use std::collections::BTreeMap;

    /// Keeps what the decoder delivers: every `open` in order, and the bytes of every range.
    #[derive(Default)]
    struct Recorder {
        opens: Mutex<Vec<(u32, u64)>>,
        ranges: Mutex<BTreeMap<(u32, u64), Vec<u8>>>,
        in_flight: AtomicUsize,
    }

    struct Range<'a>(&'a Recorder, (u32, u64));

    impl Write for Range<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut ranges = self.0.ranges.lock().unwrap();
            ranges.entry(self.1).or_default().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Sink for Recorder {
        fn open(&self, entry: u32, off: u64) -> Result<Box<dyn Write + '_>, Error> {
            self.opens.lock().unwrap().push((entry, off));
            Ok(Box::new(Range(self, (entry, off))))
        }

        fn write_error(&self, _: u32, _: io::Error) -> Error {
            Error::Internal("the recorder cannot fail")
        }

        fn typed_in_flight(&self, count: usize) {
            self.in_flight.fetch_max(count, Ordering::Relaxed);
        }
    }

    /// `wavs.purr` holds eight PCM_FLAC extents in one STORE chunk.
    fn wavs() -> Archive {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/golden/v1/wavs.purr");
        open(&path).unwrap()
    }

    /// Decodes `ar` and returns the most typed extents that were in flight at once, after
    /// checking that every range arrived whole, with its hash, and in extent order per chunk.
    fn decode(ar: &Archive, budget: u64, workers: usize, per_chunk: bool) -> usize {
        let rec = Recorder::default();
        let ctl = Control::new();
        let job = Job::new(&ctl, false);
        let progress = AtomicU64::new(0);
        let damage = decode_all(ar, &rec, &progress, budget, workers, per_chunk, &job).unwrap();
        assert!(damage.is_empty(), "{damage:?}");
        let opens = rec.opens.lock().unwrap();
        let ranges = rec.ranges.lock().unwrap();
        let mut total = 0;
        for chunk in &ar.index.chunks {
            let want: Vec<(u32, u64)> =
                chunk.extents.iter().map(|e| (e.entry, e.raw_off)).collect();
            // Chunks may interleave; the extents of one chunk may not.
            let got: Vec<(u32, u64)> = opens.iter().copied().filter(|o| want.contains(o)).collect();
            assert_eq!(got, want, "outputs out of extent order");
            for e in &chunk.extents {
                let bytes = &ranges[&(e.entry, e.raw_off)];
                assert_eq!(bytes.len() as u64, e.raw_len);
                assert_eq!(compurr_format::hash128(bytes), e.hash);
                total += e.raw_len;
            }
        }
        assert_eq!(progress.load(Ordering::Relaxed), total);
        rec.in_flight.load(Ordering::Relaxed)
    }

    /// Section 7, "Typed extents decode in parallel": several extents of one STORE chunk are
    /// with the workers at once, each admitted by its `mem_kib`, and arrive in extent order.
    #[test]
    fn typed_extents_decode_side_by_side_and_arrive_in_order() {
        let ar = wavs();
        let typed = ar.index.chunks.iter().find(|c| c.extents.len() == 8).unwrap();
        assert!(typed.extents.iter().all(|e| e.transform.is_typed()));
        let largest = typed.extents.iter().map(|e| u64::from(e.mem_kib)).max().unwrap() * 1024;
        let budget = 256 << 20;
        // Room for every worker: as many extents in flight as there are workers.
        assert_eq!(decode(&ar, budget, 4, false), 4);
        assert_eq!(decode(&ar, budget, 3, true), 3);
        assert_eq!(decode(&ar, budget, 16, false), 8);
        // One thread: one after the other, with no worker to hand anything to.
        assert_eq!(decode(&ar, budget, 1, false), 0);
        // Memory for only one beyond what the pass itself needs: never a second extent in flight.
        let tight = one_pass_need(&ar);
        assert_eq!(decode(&ar, tight, 4, false), 1);
        // Memory for exactly two more: three in flight, and the fourth waits.
        assert_eq!(decode(&ar, tight + 2 * largest, 4, false), 3);
        // Chunk by chunk under the same rule: the chunk's own share covers one extent.
        let need = crate::decode_need(&ar.index);
        assert_eq!(decode(&ar, need, 4, true), 1);
        // Room for one more whether or not the other, small chunk holds its share just then.
        let smallest = typed.extents.iter().map(|e| u64::from(e.mem_kib)).min().unwrap() * 1024;
        let others = ar.index.chunks.iter().filter(|c| !std::ptr::eq(*c, typed));
        let other = others.map(|c| u64::from(c.mem_kib())).max().unwrap_or(0) * 1024;
        assert!(2 * smallest > largest + other);
        assert_eq!(decode(&ar, need + largest + other, 4, true), 2);
    }
}
