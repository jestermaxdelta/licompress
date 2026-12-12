//! One source file opened for reading: read-only, full sharing, positional reads.

use std::fs::File;
use std::io;
use std::os::windows::fs::{FileExt, MetadataExt};
use std::path::Path;

use crate::fail::{self, ReadFault};

pub(crate) struct Source {
    file: File,
    /// The size the scan recorded.
    len: u64,
    fault: ReadFault,
    pack: bool,
}

impl Source {
    /// `pack` marks reads whose bytes go into the archive (the `mutate` failpoint acts only there).
    pub(crate) fn open(path: &Path, len: u64, pack: bool) -> io::Result<Source> {
        Ok(Source {
            file: crate::sys::open_source(path)?,
            len,
            fault: fail::read_fault(path),
            pack,
        })
    }

    /// One positional read; 0 at end of file.
    pub(crate) fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = buf.len();
        if let Some(end) = self.fault.shrink_at {
            if off >= end {
                return Ok(0);
            }
            n = n.min((end - off).try_into().unwrap_or(usize::MAX));
        }
        if let Some(at) = self.fault.fail_at {
            if off >= at {
                return Err(io::Error::from_raw_os_error(33)); // ERROR_LOCK_VIOLATION
            }
            n = n.min((at - off).try_into().unwrap_or(usize::MAX));
        }
        let got = loop {
            match self.file.seek_read(&mut buf[..n], off) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                other => break other?,
            }
        };
        if self.fault.mutate && self.pack && off == 0 && got > 0 {
            buf[0] ^= 1;
        }
        Ok(got)
    }

    /// Fills as much of `buf` as the file holds from `off`; fewer bytes only at end of file.
    pub(crate) fn read_full_at(&self, mut off: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut done = 0;
        while done < buf.len() {
            let n = self.read_at(off, &mut buf[done..])?;
            if n == 0 {
                break;
            }
            done += n;
            off += n as u64;
        }
        Ok(done)
    }

    /// True when size or modification time now differ from what the scan recorded.
    pub(crate) fn moved(&self, mtime: Option<u64>) -> bool {
        match self.file.metadata() {
            Ok(m) => {
                m.file_size() + self.fault.grow != self.len || Some(m.last_write_time()) != mtime
            }
            Err(_) => true,
        }
    }
}

impl compurr_typed::ReadAt for Source {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if offset.saturating_add(buf.len() as u64) > self.len {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if self.read_full_at(offset, buf)? == buf.len() {
            Ok(())
        } else {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    }
}
