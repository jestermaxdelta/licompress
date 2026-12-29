//! The longest single typed unit on this machine (PLAN 8, "Cancel to worker stopped, during a
//! typed unit"): a typed encode cannot be interrupted, so its duration bounds how long a worker
//! keeps running after a cancel. Release timing, so it is `#[ignore]` and reads its inputs from
//! COMPURR_TYPED_DIRS (folders separated by `;`). In PowerShell:
//!
//! ```text
//! $env:COMPURR_TYPED_DIRS = "D:\corpora\web-jpeg;D:\corpora\wav"
//! cargo test --locked --release -p compurr-core --test typed_unit_time -- --ignored --nocapture
//! ```

use compurr_typed::Effort;
use std::os::windows::fs::FileExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Src(std::fs::File, u64);

impl compurr_typed::ReadAt for Src {
    fn len(&self) -> u64 {
        self.1
    }

    fn read_exact_at(&self, mut offset: u64, mut buf: &mut [u8]) -> std::io::Result<()> {
        while !buf.is_empty() {
            let n = self.0.seek_read(buf, offset)?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            offset += n as u64;
            buf = &mut buf[n..];
        }
        Ok(())
    }
}

#[test]
#[ignore]
fn longest_typed_unit() {
    let Some(dirs) = std::env::var_os("COMPURR_TYPED_DIRS") else {
        eprintln!("set COMPURR_TYPED_DIRS to the folders to time");
        return;
    };
    let mut worst: Option<(Duration, PathBuf, u64)> = None;
    let mut units = 0;
    for dir in std::env::split_paths(&dirs) {
        let Ok(list) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in list.flatten() {
            let path = item.path();
            let Ok(file) = std::fs::File::open(&path) else {
                continue;
            };
            let len = file.metadata().map_or(0, |m| if m.is_file() { m.len() } else { 0 });
            if len == 0 {
                continue;
            }
            let src = Src(file, len);
            let mut head = vec![0u8; len.min(compurr_typed::SNIFF_LEN as u64) as usize];
            if compurr_typed::ReadAt::read_exact_at(&src, 0, &mut head).is_err() {
                continue;
            }
            let class = compurr_typed::sniff(&head, len);
            // The budget a 256 MiB job gives its units.
            for unit in compurr_typed::plan(class, &src, 200 << 20, Effort::Full) {
                let mut raw = vec![0u8; unit.len as usize];
                if compurr_typed::ReadAt::read_exact_at(&src, unit.offset, &mut raw).is_err() {
                    continue;
                }
                let start = Instant::now();
                let out = compurr_typed::encode(&unit, &raw, Effort::Full, false);
                let took = start.elapsed();
                units += 1;
                println!(
                    "{:>8.3} s  {:>10} -> {:>10}  {:?}  {}",
                    took.as_secs_f64(),
                    unit.len,
                    out.map_or(0, |e| e.blob.len()),
                    unit.transform,
                    path.display()
                );
                if worst.as_ref().is_none_or(|w| took > w.0) {
                    worst = Some((took, path.clone(), unit.len));
                }
            }
        }
    }
    if let Some((took, path, len)) = worst {
        println!(
            "longest of {units} units: {:.3} s, {len} bytes, {}",
            took.as_secs_f64(),
            path.display()
        );
    }
}
