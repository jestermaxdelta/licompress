# Compurr 0.1.0 results

Every number here was measured with the programs in the [0.1.0 download](https://github.com/jestermaxdelta/licompress/releases/tag/v0.1.0). The charts and tables in the [README](../README.md) are drawn from the same file, [`results/v0.1.0.json`](results/v0.1.0.json).

[Sizes](#sizes) · [Speed and memory](#speed-and-memory) · [The desktop app](#the-desktop-app) · [The sample folder](#the-sample-folder) · [The files](#the-files) · [Method](#method)

## Sizes

What was left after packing, and the share of the original. The smallest result in each row is bold.

<!-- results:all-sizes -->
| Files | Original | Windows ZIP | 7-Zip | 7-Zip Ultra | Compurr Light | Compurr Balanced |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Silesia test set | 212 MB | 68.2 MB (32.2%) | 49.6 MB (23.4%) | 48.7 MB (23.0%) | 66.5 MB (31.4%) | **45.0 MB (21.2%)** |
| Canterbury test set | 2.8 MB | 0.7 MB (26.2%) | 0.5 MB (17.3%) | 0.5 MB (17.2%) | 0.6 MB (22.5%) | **0.4 MB (15.2%)** |
| Wikipedia text | 100 MB | 36.5 MB (36.5%) | 25.4 MB (25.4%) | 24.8 MB (24.8%) | 35.6 MB (35.6%) | **23.3 MB (23.3%)** |
| BMP pictures | 36.0 MB | 14.5 MB (40.3%) | 11.9 MB (33.1%) | 11.9 MB (33.1%) | 15.5 MB (42.9%) | **8.4 MB (23.3%)** |
| WAV music | 90.6 MB | 84.4 MB (93.1%) | 66.6 MB (73.5%) | 66.6 MB (73.5%) | 84.4 MB (93.2%) | **35.3 MB (38.9%)** |
| Programs | 118 MB | 45.8 MB (38.9%) | 30.2 MB (25.7%) | **28.4 MB (24.1%)** | 43.8 MB (37.2%) | 31.1 MB (26.4%) |
| gzip files | 68.2 MB | 68.0 MB (99.7%) | 68.0 MB (99.6%) | 68.0 MB (99.6%) | 68.2 MB (100.0%) | **58.2 MB (85.3%)** |
| Word and Excel | 76.9 MB | 71.5 MB (93.0%) | 64.9 MB (84.5%) | 64.8 MB (84.3%) | 73.0 MB (95.0%) | **49.2 MB (64.0%)** |
| Office with photos | 332 MB | 301 MB (90.7%) | 287 MB (86.5%) | 286 MB (86.2%) | 300 MB (90.5%) | **283 MB (85.3%)** |
| PDFs | 108 MB | 89.1 MB (82.7%) | 77.9 MB (72.3%) | 77.6 MB (72.0%) | 81.8 MB (75.9%) | **71.2 MB (66.1%)** |
| PNG screenshots | 6.1 MB | 5.1 MB (83.3%) | 5.0 MB (82.4%) | 5.0 MB (82.4%) | 5.1 MB (84.1%) | **4.4 MB (71.9%)** |
| PNGs from the web | 38.1 MB | 37.9 MB (99.5%) | 37.7 MB (99.1%) | 37.7 MB (99.1%) | 38.0 MB (99.8%) | **34.1 MB (89.5%)** |
| JPEGs from the web | 8.1 MB | 7.6 MB (93.3%) | 7.3 MB (90.5%) | 7.3 MB (90.5%) | 7.5 MB (92.5%) | **6.1 MB (75.8%)** |
| Mixed downloads | 219 MB | 208 MB (95.0%) | 196 MB (89.7%) | 196 MB (89.7%) | 206 MB (94.3%) | **180 MB (82.3%)** |
<!-- /results -->

Balanced made the smallest archive for 13 of the 14 sets. 7-Zip Ultra packs programs smaller. Light beat Windows ZIP on 8 of them.

## Speed and memory

One run each, on a PC in normal use with other programs open, so expect a few seconds either way. Compurr's packing time includes the check: it unpacks the whole archive and compares hashes before the job counts as done. ZIP and 7-Zip were timed without a check. Memory is the peak each program had committed.

<!-- results:speed -->
| Files and tool | Packed | Pack | Pack, CPU | Unpack | Pack memory | Unpack memory |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Silesia test set, Windows ZIP | 68.2 MB | 7.6 s | 7.6 s | 0.4 s | 3 MiB | 3 MiB |
| Silesia test set, 7-Zip | 49.6 MB | 22.6 s | 63.7 s | 1.1 s | 1,168 MiB | 254 MiB |
| Silesia test set, 7-Zip Ultra | 48.7 MB | 47.3 s | 75.1 s | 1.6 s | 2,191 MiB | 252 MiB |
| Silesia test set, Compurr Light | 66.5 MB | 0.8 s | 2.1 s | 0.2 s | 25 MiB | 25 MiB |
| Silesia test set, Compurr Balanced | 45.0 MB | 25.8 s | 71.2 s | 6.1 s | 198 MiB | 138 MiB |
| Word and Excel, 7-Zip | 64.9 MB | 7.8 s | 15.2 s | 1.4 s | 379 MiB | 139 MiB |
| Word and Excel, 7-Zip Ultra | 64.8 MB | 6.9 s | 12.9 s | 1.4 s | 836 MiB | 139 MiB |
| Word and Excel, Compurr Light | 73.0 MB | 0.4 s | 0.6 s | 0.2 s | 17 MiB | 12 MiB |
| Word and Excel, Compurr Balanced | 49.2 MB | 58.5 s | 85.5 s | 7.7 s | 155 MiB | 94 MiB |
<!-- /results -->

Balanced takes longest on Word and Excel files, because it opens the compression inside every file and keeps what it needs to rebuild it.

## The desktop app

Waiting in the tray for 30 seconds, the app held 2.2 MiB of private memory, used no measurable CPU time, wrote nothing to disk and drew nothing. Neither program imports a network function.

## The sample folder

14 everyday files, 16.6 MB: documents, a photo, music, a program and a video. This is the folder in the README recording. Balanced left 11.1 MB, Light 15.2 MB and Windows ZIP 15.2 MB.

<!-- results:sample -->
| File | Bytes | Method |
| --- | ---: | --- |
| _ssl.dll | 179,432 | LZMA2 with jump addresses rewritten |
| alice29.txt | 152,089 | PPMd or LZMA2, whichever is smaller |
| figures.xlsx | 20,801 | Old compression opened, contents packed again |
| leaflet.pdf | 1,461,493 | Old compression opened, contents packed again |
| logo.png | 2,233 | Old compression opened, contents packed again |
| photo.jpg | 5,111,804 | Lepton |
| piano.wav | 3,528,044 | FLAC |
| report (copy).docx | 96,846 | Old compression opened, contents packed again |
| report.docx | 96,846 | Same as another file, stored once |
| scan.bmp | 807,554 | PPMd or LZMA2, whichever is smaller |
| screenshot.png | 80,077 | PPMd or LZMA2, whichever is smaller |
| table.csv | 20,332 | PPMd or LZMA2, whichever is smaller |
| trailer.mp4 | 4,372,373 | Stored as it is |
| xml.gz | 688,009 | Old compression opened, contents packed again |
<!-- /results -->

## The files

<!-- results:sources -->
| Files | Count | Bytes | Where they come from |
| --- | ---: | ---: | --- |
| Silesia test set | 12 | 211,938,580 | Silesia.zip unpacked: 12 files |
| Canterbury test set | 11 | 2,810,784 | The 11 files of cantrbry.zip (Cloudflare refuses scripts at times; then the same files from the GitHub mirror pfalcon/canterbury-corpus at commit c380ef9) |
| Wikipedia text | 1 | 100,000,000 | Enwik8.zip unpacked: 1 file of 100,000,000 bytes |
| BMP pictures | 100 | 36,018,348 | NapierOne BMP-FROM-WEB-tiny: 100 BMPs |
| WAV music | 4 | 90,616,808 | Open Goldberg Variations (CC0) tracks 02, 05 and 11 decoded by ffmpeg to 16-bit 44.1 kHz WAV, and track 05 also at its native 24-bit; decoded by ffmpeg version 8.1.2-full_build-www.gyan.dev |
| Programs | 32 | 117,845,808 | The .exe, .dll and .pyd files of Node.js 26.14.0 win-x64 and Python 3.12.10 embeddable amd64 |
| gzip files | 12 | 68,220,631 | Each Silesia file gzipped by Python's gzip module at level 6 with mtime 0 |
| Word and Excel | 200 | 76,867,590 | NapierOne DOCX-tiny and XLSX-tiny: 100 DOCX and 100 XLSX from gov.uk |
| Office with photos | 82 | 331,554,984 | Every DOCX and PPTX of NapierOne DOCX-tiny and PPTX-tiny whose pictures (word/media, ppt/media) are at least half of the unpacked bytes; Compurr does not recompress pictures inside Office files |
| PDFs | 100 | 107,717,044 | NapierOne PDF-tiny: 100 PDFs from gov.uk (the set's own description, PDF.pdf, left out) |
| PNG screenshots | 60 | 6,066,384 | 60 UI screenshots rendered off screen with Windows GDI (text, code, table and form views) at 1920x1080 and 2560x1440; half written by zlib level 6, half re-encoded by ffmpeg with mixed prediction; 60 PNGs; re-encoder ffmpeg version 8.1.2-full_build-www.gyan.dev |
| PNGs from the web | 100 | 38,094,168 | NapierOne PNG-FROM-WEB-tiny: 100 web PNGs |
| JPEGs from the web | 100 | 8,114,071 | NapierOne JPG-from-web-tiny: 100 web JPEGs; the JPEG set of a run whenever the CC0 camera set is not built |
| Mixed downloads | 155 | 218,624,181 | Our own recipe: installers and archives still packed (7-Zip installer, Node.js and Python zips, zstd and xz zips), 20 PDF, 15 DOCX, 15 XLSX, 5 PPTX, 30 photos (when the photos corpus is built), 20 screenshots, 20 web JPEGs, 20 web PNGs, both Sintel trailers, 2 FLAC, 1 WAV, 10 CSV, 10 TXT, 10 HTML, the first files by name of each set; built without the 30 photos: the photos corpus was not available |
<!-- /results -->

Hashes and download addresses are in [`corpora.toml`](corpora.toml). NapierOne is a public research set. Its documents come from gov.uk.

## Method

- **Machine:** AMD Ryzen 5 5600X (6 cores, 12 threads), 16 GB of memory, NVMe SSD, Windows 11 Home 10.0.26200
- **Tools:** Compurr 0.1.0, 7-Zip 26.06 at `-mx5` and `-mx9`, and the ZIP writer that comes with Windows (`tar.exe`, bsdtar 3.8.4)
- **Compurr** ran with its defaults: a 256 MiB memory budget and one worker less than the logical processors, at most 8.
- **Every archive was unpacked again** and compared with the original, for every tool.
- **Sizes and memory** come from one run each. They do not depend on what else the PC is doing, apart from a few bytes in Balanced mode. **Times** come from a separate run.
- One PC and one set of files. Your files will give other numbers.

Repeat it with [these steps](README.md). This turns the runs into the published file and redraws the pages:

```powershell
python -I bench/summary.py --zip Compurr-0.1.0-windows-x64.zip --sizes SIZES.json --speed SPEED.json --sample FOLDER
python tools/readme/build.py
```
