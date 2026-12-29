# Which Compurr mode should I use?

**Fast** is the default since 0.2.0. It beats a Windows ZIP on size and is usually quicker. Choose **Balanced** when you want the smallest archive and can wait. For a busy PC, set **Memory budget → 128 MiB** and **Settings → Quiet mode → Always**. Quiet mode halves the worker threads and asks Windows to run them efficiently.

## What changed in 0.2.0

| Files | 0.1.0 | 0.2.0 |
| --- | ---: | ---: |
| Silesia, Balanced | 45.0 MB in 25.8 s | 45.3 MB in 8.8 s |
| Silesia, Light, now Fast | 66.5 MB in 0.8 s | 58.1 MB in 1.9 s |
| Word and Excel, Balanced | 49.2 MB in 58.5 s | 48.6 MB in 9.9 s |
| Word and Excel, Light, now Fast | 73.0 MB in 0.4 s | 66.9 MB in 1.6 s |

- Files are packed and checked side by side, the longest work first, and big files are split into pieces so no core waits at the end.
- Fast takes longer than Light did and packs much smaller. It now has methods for music, pictures and programs, and opens documents when that is quick.
- Balanced uses more memory than before: 637 MiB instead of 198 MiB on Silesia. A smaller **Memory budget** brings that down.

The rest of this page is about 0.1.0 and the builds before it.

## Measurements from the 0.1.0 download

One run per row on Windows 11 x64, Ryzen 7 7800X3D, 32 GB RAM. Peak commit is memory committed to the CLI during compression and verification, measured by [winproc.py](winproc.py). The desktop app runs separately. Other jobs were active, so these samples show archive sizes and memory use only.

| Input | Mode | Input bytes | Archive bytes | Peak commit |
| --- | --- | ---: | ---: | ---: |
| Silesia | Balanced, defaults | 211,938,580 | 44,971,281 | 197.60 MiB |
| Silesia | Light, quiet, 128 MiB | 211,938,580 | 66,490,348 | 20.39 MiB |
| Screenshots | Balanced, defaults | 6,066,384 | 4,359,260 | 153.64 MiB |
| 100,000 tiny files | Balanced, 8 threads, 128 MiB | 3,266,635 | 1,955,666 | 73.89 MiB |

Recreate the inputs using the [benchmark guide](README.md). The second row uses `--light --eco --budget 128`. The last row uses the `stress/many` folder and `--threads 8 --budget 128`. Extraction can require a larger budget than compression.

The new packer reuses the file table when building the index. Previously, it copied every file name and allocated an extra table even if no files were skipped. On the tiny-file test the earlier build used 92.23 MiB peak commit and wrote a byte-identical archive. Both builds read each other's archives on all four tests. Different thread schedules can change the order of compressed data.

The packaged CLI has SHA-256 `b280d02f6358ffbc587101936768181d134d618081d24dbfae1506e31138a83b`. All 147 checksums inside the ZIP matched.

### Repeated small-file test

After the other local tests finished, we ran the 100,000-file job five times per build, reversing the order for each pair. These are medians. Every archive matched byte for byte. CPU time sums user and kernel time across all threads, so it differs from time on the clock.

| CLI | Pack and verify CPU | Peak commit | Separate archive test CPU |
| --- | ---: | ---: | ---: |
| Previous prototype | 5.31 s | 92.80 MiB | 0.188 s |
| 0.1.0 download | 5.06 s | 73.81 MiB | 0.125 s |

These results apply to many tiny files. Very short timings have coarse resolution. Large files spend more time in the codecs and may see little change.

### Idle in the tray

Over 61 seconds with Loaf hidden and no worker running, Windows reported 2.09 MiB of private memory and a 14.38 MiB total working set including shared pages. The app recorded no redraws or timer starts. Windows counted no disk writes. CPU time and GPU utilization were below the counters' resolution. To repeat this test, run `python -I bench/bench.py idle --state tray --settle 10 --sample 60 --results target/tray.json`.

## Earlier development builds

The remaining figures come from prototypes tested on 12 December 2026. The `new` prototype predates the file-table and desktop optimizations in the download.

### One folder, three settings

The Silesia corpus contains 211,938,580 bytes across 12 files. These are medians of three local runs on the same PC.


| Mode | Budget | CLI flags for compression | Archive bytes | Peak commit | Pack + verify CPU | Extract CPU |
|---|---:|---|---:|---:|---:|---:|
| Balanced | 256 MiB | defaults | 44,971,280 | 197.83 MiB | 35.89 s | 5.45 s |
| Balanced | 128 MiB | `--eco --budget 128` | 44,971,280 | 73.18 MiB | 35.14 s | 5.63 s |
| Light | 128 MiB | `--light --eco --budget 128` | 66,490,348 | 20.46 MiB | 0.98 s | 0.33 s |

Both Balanced settings produced the same archive size here. Light used about one CPU-second and saved 68.6% of the input bytes. File contents, folder sizes and available parallelism all affect the tradeoff. The budget controls the worker. Large indexes and extraction of archives made with larger budgets can require more memory.

Two further checks used Balanced at 128 MiB. A desktop drop of the web JPEG set peaked at 66.31 MiB in the worker and extracted identically with no retry. A CLI run with eight threads verified 100,000 files with a peak of 91.52 MiB and zero warnings.

### What changed in the prototypes

Balanced now checks several regions before choosing a small, fast LZMA2 dictionary for repeated records. It uses smaller samples to choose a general compressor, reuses hashes for tiny files and buffers PPMd reads. The reader uses the validated index length directly, avoiding another copy of the archive index. Other LZMA2 data keeps preset 6, and PPMd stays at order 6.

Each pair below shows the 5 December build followed by the second prototype, both with defaults. On Silesia, packing and verification took 10.4% fewer CPU-seconds. Peak commit increased by 0.79 MiB at default settings. The largest gain came from a deliberately repetitive log.

| Input | Archive bytes | Pack + verify CPU (s) | Peak commit (MiB) | Extract CPU (s) |
|---|---:|---:|---:|---:|
| Repeated log | 3,056 → 2,864 | 0.828 → 0.109 | 57.58 → 5.22 | 0.031 → 0.016 |
| 2,500 JSON files | 62,532 → 62,532 | 0.313 → 0.188 | 21.65 → 21.68 | 0.453 → 0.453 |
| Eight identical binary files | 33,555,487 → 33,555,487 | 0.188 → 0.172 | 10.01 → 10.19 | 0.094 → 0.047 |
| Silesia dickens | 2,296,962 → 2,296,962 | 1.250 → 0.906 | 70.42 → 70.38 | 0.484 → 0.422 |
| Full Silesia | 44,971,281 → 44,971,280 | 40.078 → 35.891 | 197.05 → 197.83 | 6.047 → 5.453 |

### How to read these figures

The [36 trials](results/optimization.json) use Windows process user plus kernel time and peak committed memory from [winproc.py](winproc.py). CPU time sums work across threads. Other programs were active, so these runs cannot establish elapsed speed. Very short CPU times have coarse resolution. Earlier baseline trials were retained across a restart. Each compression included verification, followed by default extraction and a SHA-256 check of every file and relative path. All 36 checks passed.

The raw labels are `old` for the 5 December CLI, `new` for the second prototype with defaults, `quiet` for Balanced at 128 MiB with efficiency mode and `light` for Light at the same settings. CLI SHA-256 values are `3b67c4d7fcde93e517f509d95999df72261e0e9f86c21b959a6f2b7eede08832` and `0263d6c940796a864d93cc4de78f6d273d2217d02e7719822aab1d774280e2f6`, respectively for the two builds.

The [benchmark guide](README.md) covers the public corpora. The synthetic inputs used the following Python 3.12 expressions.

* `repeat.log` contained `b"2026-01-01T09:00:00Z cache hit user 567 example request\r\n" * 300000`.
* For each `i` in `range(2500)`, `f"item-{i:05d}.json"` contained `(f'{{"user":"{i:05d}","status":"pending","enabled":false}}\n' * 10).encode()`.
* Each of `file-0.bin` through `file-7.bin` contained the same `random.Random(542).randbytes(32 << 20)`.
