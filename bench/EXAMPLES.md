# What fits in a .purr archive?

We packed seven folders with the [Compurr 0.1.0 download](https://github.com/jestermaxdelta/licompress/releases/tag/v0.1.0) on Windows 11. Each folder went through Balanced and Light three times. We also made a ZIP of each folder with Python's Deflate compressor at level 6.

**All 42 Compurr extractions matched.** We checked the relative path and SHA-256 of every restored file. All seven ZIP files passed the same content check when read back. These examples describe these particular inputs. A different set of photos or documents can give very different results.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="results/sizes-0.1.0-dark.svg">
  <img src="results/sizes-0.1.0-light.svg" width="838" alt="Balanced made the smallest archives for the first five folders. Both modes tied on the two generated folders. Exact sizes follow.">
</picture>

## Archive sizes in bytes

Input is the sum of the original file lengths. Output includes the whole archive, including its index. All three runs of each Compurr setting gave the same length.

| Folder | Files | Input | Balanced | Light | ZIP |
| --- | ---: | ---: | ---: | ---: | ---: |
| Source folder | 140 | 1,753,877 | 345,019 | 482,462 | 531,837 |
| Both programs | 2 | 6,047,744 | 1,286,436 | 2,557,483 | 2,565,202 |
| Office files | 200 | 76,867,590 | 49,210,810 | 73,001,395 | 71,480,014 |
| Web JPEGs | 100 | 8,114,071 | 6,146,897 | 7,504,047 | 7,561,886 |
| Release ZIP | 1 | 3,142,082 | 1,742,087 | 3,130,457 | 3,122,878 |
| Random bytes | 1 | 1,048,576 | 1,048,833 | 1,048,833 | 1,049,030 |
| Four copies | 4 | 4,194,304 | 1,048,922 | 1,048,922 | 4,196,062 |

- **When is compression worth the work?** Balanced cut the Office folder to 49.21 MB. Light needed far less CPU time, but its archive was 1,521,381 bytes larger than ZIP. ZIP also beat Light on the already zipped release.
- **Can you compress a ZIP?** Balanced can look inside supported Deflate streams and store the information needed to reconstruct them exactly. It shrank this particular download to 1,742,087 bytes. Extracting that archive returns the original ZIP, still zipped.
- **What if the data won't shrink?** Both modes added 257 bytes to a single file of random data. Packing four identical copies took just 89 bytes more than packing one. Compurr stored the data once and kept four names. The ordinary ZIP we made compressed each file independently.

## CPU time and memory

The CPU columns give median **CPU-seconds** across three runs, summed over threads. Packing includes verification. The two peak columns give the **highest committed memory in MiB** reported by `purr.exe` for each operation. The desktop app was outside this measurement.

| Folder | Mode | Pack CPU | Extract CPU | Pack peak | Extract peak |
| --- | --- | ---: | ---: | ---: | ---: |
| Source folder | Balanced | 0.30 | 0.25 | 22.14 | 18.33 |
| | Light | 0.05 | 0.12 | 6.30 | 4.44 |
| Both programs | Balanced | 1.91 | 0.09 | 50.90 | 10.77 |
| | Light | 0.09 | 0.05 | 7.84 | 7.50 |
| Office files | Balanced | 85.44 | 8.98 | 165.98 | 91.90 |
| | Light | 0.52 | 0.27 | 15.48 | 10.40 |
| Web JPEGs | Balanced | 5.86 | 1.98 | 109.78 | 76.41 |
| | Light | 0.08 | 0.08 | 14.40 | 8.03 |
| Release ZIP | Balanced | 6.05 | 0.97 | 53.14 | 22.52 |
| | Light | 0.03 | 0.03 | 8.30 | 8.05 |
| Random bytes | Balanced | 0.03 | 0.02 | 3.66 | 3.46 |
| | Light | 0.02 | 0.02 | 3.92 | 3.46 |
| Four copies | Balanced | 0.03 | 0.03 | 5.80 | 3.46 |
| | Light | 0.02 | 0.03 | 5.55 | 3.47 |

The machine was shared. The harness skipped the quiet-window wait and recorded Windows Job Object user plus kernel CPU time. These figures measure work across the processes in each job. They cannot predict how long you'll wait. Small jobs are close to the counters' resolution. The ZIP comparison covers archive size only.

## Repeat the measurement

Run from a checkout on Windows x64 using Python 3.12. The [example script](examples.py) checks the pinned ZIP hash and its internal manifest before running the packaged CLI. It downloads the three NapierOne sets on first use and verifies the hashes in [corpora.toml](corpora.toml). It needs no private files, installed archivers or Rust build.

```powershell
$env:COMPURR_BENCH_CACHE = Join-Path $PWD 'target\example-cache'
New-Item -ItemType Directory -Force target | Out-Null
$kit = 'Compurr-0.1.0-windows-x64.zip'
Invoke-WebRequest "https://github.com/jestermaxdelta/licompress/releases/download/v0.1.0/$kit" -OutFile "target\$kit"
python -I bench/examples.py "target\$kit" --out target/examples.json
```

- **Release files** come from the same ZIP. We used its entire `source` directory, a folder containing just `compurr.exe` and `purr.exe`, and a folder holding the unmodified ZIP.
- **Office files** come from NapierOne DOCX-tiny and XLSX-tiny, 100 of each. **Web JPEGs** come from JPG-from-web-tiny. The [manifest](corpora.toml) lists sources, licences and selection rules.
- **Random bytes** come from `random.Random(42).randbytes(1 << 20)`. **Four copies** repeats those exact bytes in separate files. We set modification times to 2024-01-01 UTC for every case. Packing a freshly extracted folder by hand can change the index length.
- **Compurr** uses [the harness](bench.py) with the `verify` variant, automatic threads, a 256 MiB budget and the [standard commands](tools.toml). Only Light adds `--light`. After each pack, the harness extracts into a fresh directory and checks all files. **ZIP** uses Python `zipfile` with zlib 1.3.1, the same relative paths and no separate directory records.

The [raw measurements](results/examples-0.1.0.json) include the input tree hashes, all repetitions and the ZIP and CLI hashes. The run used Windows 11 Home build 26200, a Ryzen 5 5600X, 16 GiB RAM, an NVMe SSD and Python 3.12.10. Run `python -B tools/readme/build.py --check` to compare the chart with the checked-in measurements.

[Choose a mode](../GUIDE.md#choosing-a-mode) · [Full benchmark harness](README.md) · [Earlier measurements](OPTIMIZATION.md)
