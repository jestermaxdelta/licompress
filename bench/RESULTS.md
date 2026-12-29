# Compurr 0.2.0 results

Every number here was measured with the programs in the [0.2.0 download](https://github.com/jestermaxdelta/licompress/releases/tag/v0.2.0). The charts and tables in the [README](../README.md) are drawn from the same file, [`results/v0.2.0.json`](results/v0.2.0.json). The numbers of the last version are in [`results/v0.1.0.json`](results/v0.1.0.json).

[Sizes](#sizes) · [Speed and memory](#speed-and-memory) · [The desktop app](#the-desktop-app) · [The sample folder](#the-sample-folder) · [The files](#the-files) · [Method](#method)

## Sizes

What was left after packing, and the share of the original. The smallest result in each row is bold.

<!-- results:all-sizes -->
| Files | Original | Windows ZIP | 7-Zip | 7-Zip Ultra | Compurr Fast | Compurr Balanced |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Silesia test set | 212 MB | 68.2 MB (32.2%) | 49.6 MB (23.4%) | 48.7 MB (23.0%) | 58.1 MB (27.4%) | **45.3 MB (21.4%)** |
| Canterbury test set | 2.8 MB | 0.7 MB (26.2%) | 0.5 MB (17.3%) | 0.5 MB (17.2%) | 0.5 MB (17.6%) | **0.4 MB (15.2%)** |
| Wikipedia text | 100 MB | 36.5 MB (36.5%) | 25.4 MB (25.4%) | 24.8 MB (24.8%) | 31.2 MB (31.2%) | **23.4 MB (23.4%)** |
| BMP pictures | 36.0 MB | 14.5 MB (40.3%) | 11.9 MB (33.1%) | 11.9 MB (33.1%) | 8.8 MB (24.4%) | **8.4 MB (23.3%)** |
| WAV music | 90.6 MB | 84.4 MB (93.1%) | 66.6 MB (73.5%) | 66.6 MB (73.5%) | 35.3 MB (38.9%) | **35.3 MB (38.9%)** |
| Programs | 118 MB | 45.8 MB (38.9%) | 30.2 MB (25.7%) | **28.4 MB (24.1%)** | 38.3 MB (32.5%) | 31.3 MB (26.5%) |
| gzip files | 68.2 MB | 68.0 MB (99.7%) | 68.0 MB (99.6%) | 68.0 MB (99.6%) | 67.6 MB (99.1%) | **49.5 MB (72.5%)** |
| Word and Excel | 76.9 MB | 71.5 MB (93.0%) | 64.9 MB (84.5%) | 64.8 MB (84.3%) | 66.9 MB (87.1%) | **48.6 MB (63.2%)** |
| Office with photos | 332 MB | 301 MB (90.7%) | 287 MB (86.5%) | 286 MB (86.2%) | 296 MB (89.1%) | **283 MB (85.4%)** |
| PDFs | 108 MB | 89.1 MB (82.7%) | 77.9 MB (72.3%) | 77.6 MB (72.0%) | 80.5 MB (74.7%) | **69.9 MB (64.9%)** |
| PNG screenshots | 6.1 MB | 5.1 MB (83.3%) | 5.0 MB (82.4%) | 5.0 MB (82.4%) | 5.0 MB (83.0%) | **4.4 MB (71.9%)** |
| PNGs from the web | 38.1 MB | 37.9 MB (99.5%) | 37.7 MB (99.1%) | 37.7 MB (99.1%) | 37.5 MB (98.5%) | **33.9 MB (89.0%)** |
| JPEGs from the web | 8.1 MB | 7.6 MB (93.3%) | 7.3 MB (90.5%) | 7.3 MB (90.5%) | 7.5 MB (91.8%) | **6.1 MB (75.8%)** |
| Mixed downloads | 219 MB | 208 MB (95.0%) | 196 MB (89.7%) | 196 MB (89.7%) | 191 MB (87.6%) | **179 MB (82.0%)** |
<!-- /results -->

Balanced made the smallest archive for 13 of the 14 sets. 7-Zip Ultra packs programs smaller. Fast beat Windows ZIP on all 14.

## Speed and memory

The middle of three runs, on a PC in normal use with other programs open. 7-Zip Ultra on Silesia ran once. Expect some seconds either way. Compurr's packing time includes the check: it unpacks the whole archive and compares hashes before the job counts as done. ZIP and 7-Zip were timed without a check. Memory is the peak each program had committed.

<!-- results:speed -->
| Files and tool | Packed | Pack | Pack, CPU | Unpack | Pack memory | Unpack memory |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Silesia test set, Windows ZIP | 68.2 MB | 8.4 s | 8.4 s | 0.4 s | 3 MiB | 3 MiB |
| Silesia test set, 7-Zip | 49.6 MB | 22.9 s | 63.5 s | 1.2 s | 1,168 MiB | 254 MiB |
| Silesia test set, 7-Zip Ultra | 48.7 MB | 50.7 s | 79.0 s | 1.8 s | 2,191 MiB | 252 MiB |
| Silesia test set, Compurr Fast | 58.1 MB | 1.9 s | 14.5 s | 2.0 s | 161 MiB | 48 MiB |
| Silesia test set, Compurr Balanced | 45.3 MB | 8.8 s | 64.7 s | 5.0 s | 637 MiB | 211 MiB |
| Word and Excel, Windows ZIP | 71.5 MB | 2.6 s | 2.6 s | 0.3 s | 3 MiB | 3 MiB |
| Word and Excel, 7-Zip | 64.9 MB | 7.4 s | 14.3 s | 1.4 s | 379 MiB | 139 MiB |
| Word and Excel, 7-Zip Ultra | 64.8 MB | 7.2 s | 13.6 s | 1.4 s | 836 MiB | 139 MiB |
| Word and Excel, Compurr Fast | 66.9 MB | 1.6 s | 6.3 s | 0.7 s | 106 MiB | 86 MiB |
| Word and Excel, Compurr Balanced | 48.6 MB | 9.9 s | 73.0 s | 3.9 s | 529 MiB | 113 MiB |
<!-- /results -->

Balanced takes longest on PDFs and gzip files, because it opens the compression inside every file and keeps what it needs to rebuild it. In the size run, 108 MB of PDFs took 47 seconds and 68 MB of gzip files 44 seconds.

## The desktop app

Waiting in the tray for 31 seconds, the app held 2.2 MiB of private memory, used no measurable CPU time, wrote nothing to disk and drew nothing. Neither program imports a network function.

## The sample folder

14 everyday files, 16.6 MB: documents, a photo, music, a program and a video. This is the folder in the README recording. Balanced left 11.1 MB, Fast 13.0 MB and Windows ZIP 15.2 MB. The table shows what Balanced did.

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
- **Tools:** Compurr 0.2.0, 7-Zip 26.06 at `-mx5` and `-mx9`, and the ZIP writer that comes with Windows (`tar.exe`, bsdtar 3.8.4)
- **Compurr** ran with its defaults: a memory budget of a sixteenth of the PC's memory, 1 GiB here, and one worker less than the logical processors, 11 here.
- **Every archive was unpacked again** and compared with the original, for every tool.
- **Sizes and memory** come from one run each. They do not depend on what else the PC is doing, apart from a few bytes in Balanced mode. **Times** come from a separate run.
- One PC and one set of files. Your files will give other numbers.

Repeat it with [these steps](README.md). This turns the runs into the published file and redraws the pages:

```powershell
python -I bench/summary.py --zip Compurr-0.2.0-windows-x64.zip --sizes SIZES.json --speed SPEED.json --sample FOLDER
python tools/readme/build.py
```
