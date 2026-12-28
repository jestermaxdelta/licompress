<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/hero-dark.svg">
    <img src="assets/readme/hero-light.svg" width="838" alt="Compurr. Small files. Quiet purr. Every bit back.">
  </picture>
</p>

<p align="center">
  <strong>Compurr is a free Windows app that packs files and folders into one smaller archive, then proves it can give every byte back.</strong><br>
  Drop something on Loaf, the cat on your desktop, and get a <code>.purr</code> file. Drop that on Loaf to unpack it.
</p>

<p align="center">
  <a href="https://github.com/jestermaxdelta/licompress/releases/download/v0.1.0/Compurr-0.1.0-windows-x64.zip"><img width="302" src="assets/readme/windows.svg" alt="Download Compurr for Windows x64"></a><br>
  <sub>Free · Portable · Works offline</sub>
</p>

<p align="center">
  <a href="#what-it-does">What it does</a> ·
  <a href="#results">Results</a> ·
  <a href="#set-it-up">Set it up</a> ·
  <a href="#command-line">Command line</a> ·
  <a href="#before-you-rely-on-it">Limits</a> ·
  <a href="https://github.com/jestermaxdelta/licompress/releases/tag/v0.1.0">Release notes &amp; checksum</a>
</p>

## What it does

A ZIP file runs one method over everything. Compurr looks at what each file really is and uses a method made for it. That is why it can shrink files that are already compressed, such as photos, PDFs and Word documents, and still rebuild them exactly.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/steps-dark.svg">
    <img src="assets/readme/steps-light.svg" width="838" alt="Four steps. Look at the first bytes of every file. Choose a method for each one. Pack everything into one .purr file. Unpack it again and compare hashes before saving.">
  </picture>
</p>

| You drop | What Compurr does with it |
| --- | --- |
| **JPEG** photos | Recodes the picture data with Lepton. No quality is lost. The same file comes back. |
| **PNG, Word, Excel, PowerPoint, PDF, ZIP, gzip** | Opens the old compression inside, packs the contents better and keeps the notes needed to rebuild the original. |
| **WAV** music | Stores the sound as FLAC inside the archive. |
| **BMP, PPM, PGM** pictures | Predicts each pixel from its neighbours and stores only the misses. |
| **EXE and DLL** | Rewrites jump addresses so they repeat, then uses LZMA2. |
| **Text, code and data** | Tries PPMd and LZMA2 on a sample of bigger files and keeps the smaller. |
| **MP4, MP3, 7z, RAR** and similar | Stores them as they are. There is little left to squeeze. |
| **The same file twice** | Stores it once. |

Compurr goes by a file's contents, so a wrong extension does not fool it. If a special method saves less than 1 in 100 bytes, the file takes the general route.

## See it work

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/demo-dark.gif">
    <img src="assets/readme/captures/demo-light.gif" width="200" alt="A real job. Loaf swallows a folder, kneads while the ring fills and ends with minus 33 percent.">
  </picture><br>
  <sub>A real job, recorded from the app. <a href="bench/RESULTS.md#the-sample-folder">14 everyday files</a> went from 16.6 MB to 11.1 MB.</sub>
</p>

Loaf tells you how a job is going. These are pictures of the running app.

<table>
  <tr>
    <td align="center" width="140"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/idle-dark.png"><img src="assets/readme/captures/idle-light.png" width="112" alt="Loaf sitting and waiting"></picture><br><strong>Waiting</strong><br><sub>Drop something here.</sub></td>
    <td align="center" width="140"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/working-dark.png"><img src="assets/readme/captures/working-light.png" width="112" alt="Loaf kneading while a dark green ring fills"></picture><br><strong>Packing</strong><br><sub>The dark ring fills.</sub></td>
    <td align="center" width="140"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/checking-dark.png"><img src="assets/readme/captures/checking-light.png" width="112" alt="Loaf kneading while the light green part of the ring fills"></picture><br><strong>Checking</strong><br><sub>The light ring fills.</sub></td>
    <td align="center" width="140"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/done-dark.png"><img src="assets/readme/captures/done-light.png" width="112" alt="Loaf happy above a pill that says minus 33 percent"></picture><br><strong>Done</strong><br><sub>33% saved.</sub></td>
    <td align="center" width="140"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/warning-dark.png"><img src="assets/readme/captures/warning-light.png" width="112" alt="Loaf happy with a yellow exclamation mark"></picture><br><strong>Skipped files</strong><br><sub>Click for the reasons.</sub></td>
    <td align="center" width="140"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/failed-dark.png"><img src="assets/readme/captures/failed-light.png" width="112" alt="Loaf grey and sad with a red exclamation mark"></picture><br><strong>Failed</strong><br><sub>Nothing is left behind.</sub></td>
  </tr>
</table>

## Results

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/sizes-dark.svg">
    <img src="assets/readme/sizes-light.svg" width="838" alt="Bar chart of the size left after packing 14 kinds of file with Windows ZIP, 7-Zip Ultra and Compurr Balanced. The numbers are in the table below.">
  </picture>
</p>

Compurr made the smallest archive for 13 of these 14 sets, and beat Windows ZIP on all of them. The gap is widest on files other tools can barely shrink. Word and Excel files kept 64% of their size, against 84% with 7-Zip Ultra and 93% with Windows ZIP. WAV music kept 39%, against 73% and 93%.

**Where it does worse:** 7-Zip Ultra packs programs smaller, 24% against 26%. Pictures inside Office files are not repacked, so documents full of photos kept 85%. Video, music and archives that are already packed stay about the same size.

<details>
<summary><strong>Every size in numbers</strong></summary>

<!-- results:sizes -->
| Files | Original | Windows ZIP | 7-Zip Ultra | Compurr Light | Compurr Balanced |
| --- | ---: | ---: | ---: | ---: | ---: |
| Silesia test set | 212 MB | 68.2 MB (32.2%) | 48.7 MB (23.0%) | 66.5 MB (31.4%) | **45.0 MB (21.2%)** |
| Canterbury test set | 2.8 MB | 0.7 MB (26.2%) | 0.5 MB (17.2%) | 0.6 MB (22.5%) | **0.4 MB (15.2%)** |
| Wikipedia text | 100 MB | 36.5 MB (36.5%) | 24.8 MB (24.8%) | 35.6 MB (35.6%) | **23.3 MB (23.3%)** |
| BMP pictures | 36.0 MB | 14.5 MB (40.3%) | 11.9 MB (33.1%) | 15.5 MB (42.9%) | **8.4 MB (23.3%)** |
| WAV music | 90.6 MB | 84.4 MB (93.1%) | 66.6 MB (73.5%) | 84.4 MB (93.2%) | **35.3 MB (38.9%)** |
| Programs | 118 MB | 45.8 MB (38.9%) | **28.4 MB (24.1%)** | 43.8 MB (37.2%) | 31.1 MB (26.4%) |
| gzip files | 68.2 MB | 68.0 MB (99.7%) | 68.0 MB (99.6%) | 68.2 MB (100.0%) | **58.2 MB (85.3%)** |
| Word and Excel | 76.9 MB | 71.5 MB (93.0%) | 64.8 MB (84.3%) | 73.0 MB (95.0%) | **49.2 MB (64.0%)** |
| Office with photos | 332 MB | 301 MB (90.7%) | 286 MB (86.2%) | 300 MB (90.5%) | **283 MB (85.3%)** |
| PDFs | 108 MB | 89.1 MB (82.7%) | 77.6 MB (72.0%) | 81.8 MB (75.9%) | **71.2 MB (66.1%)** |
| PNG screenshots | 6.1 MB | 5.1 MB (83.3%) | 5.0 MB (82.4%) | 5.1 MB (84.1%) | **4.4 MB (71.9%)** |
| PNGs from the web | 38.1 MB | 37.9 MB (99.5%) | 37.7 MB (99.1%) | 38.0 MB (99.8%) | **34.1 MB (89.5%)** |
| JPEGs from the web | 8.1 MB | 7.6 MB (93.3%) | 7.3 MB (90.5%) | 7.5 MB (92.5%) | **6.1 MB (75.8%)** |
| Mixed downloads | 219 MB | 208 MB (95.0%) | 196 MB (89.7%) | 206 MB (94.3%) | **180 MB (82.3%)** |
<!-- /results -->

</details>

### Speed and memory

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/cost-dark.svg">
    <img src="assets/readme/cost-light.svg" width="838" alt="Three bar charts for the 212 MB Silesia set. Light finishes in 0.8 seconds, Windows ZIP in 7.6, 7-Zip in 22.6, Balanced in 25.8 and 7-Zip Ultra in 47.3. Light needs 25 MiB of memory, Balanced 198 MiB and 7-Zip Ultra 2,191 MiB.">
  </picture>
</p>

**Light** is the quick one. It packed this 212 MB set in 0.8 seconds, about ten times faster than Windows ZIP, and the result was still a little smaller. **Balanced** took 25.8 seconds and made the smallest archive with a tenth of the memory 7-Zip Ultra asked for.

Balanced needs patience for Word and Excel files, because it opens and rebuilds what is inside them: 77 MB took 59 seconds. Both times include the check at the end.

<sub>Measured on a Ryzen 5 5600X with Windows 11 while the PC was in normal use, one run each. Every archive was unpacked and compared with the original. <a href="bench/RESULTS.md">All numbers, files and steps to repeat it</a>.</sub>

## Set it up

You need a 64-bit PC with Windows 11. Windows 10 is untested.

1. **[Download the ZIP](https://github.com/jestermaxdelta/licompress/releases/download/v0.1.0/Compurr-0.1.0-windows-x64.zip)**, right-click it and choose **Extract All**. Put the folder somewhere it can stay.
2. **Open `compurr.exe`.** The app is unsigned, so Windows may show a warning. To check the download first, run the command below. Loaf then sits down on your desktop.
3. **Drop files or a folder onto Loaf.** The `.purr` archive appears next to the first item. Your originals stay where they are.
4. **Click the result** to see the archive in File Explorer.
5. **Drop the archive onto Loaf** to unpack it. If a name is taken, Compurr adds a number. It does not overwrite your files.

```powershell
Get-FileHash .\Compurr-0.1.0-windows-x64.zip -Algorithm SHA256
# cecdbfcc322730fd7657cfab16f359ff97c1fb43e5787dd54425c7334be1846e
```

Right-click Loaf or the tray icon for everything else.

| I want to | Do this |
| --- | --- |
| Go easy on a busy PC | **Mode → Light, fastest** and **Memory budget → 128 MiB** |
| Stop or pause a job | **Pause** or **Cancel**. Cancelling removes the unfinished archive. |
| Compress from File Explorer | **Settings → Add to right-click menu** |
| Unpack with a double-click | **Settings → Open .purr files with Compurr** |
| Keep only the tray icon | Untick **Pin Loaf on desktop** |
| Remove Compurr | **Settings → Remove Compurr's settings and shortcuts…**, then delete the folder |

The [guide](GUIDE.md) explains every setting.

## Command line

`purr.exe` in the same folder does the same work without the cat. Open PowerShell there.

```powershell
.\purr.exe c "C:\Data\Photos"                         # pack a folder into Photos.purr
.\purr.exe t "C:\Data\Photos.purr"                    # check every file without unpacking
.\purr.exe l "C:\Data\Photos.purr"                    # list files and the method each one got
.\purr.exe x -o "C:\Restored" "C:\Data\Photos.purr"   # unpack
```

This is what it prints for the sample folder from the recording. The list shows each file, its size and the method it got. Some lines are left out here and the columns are lined up.

```text
PS> .\purr.exe c "X:\Sample folder"
Compressed 14 files and 1 folders into X:\Sample folder.purr: 11.1 MB from 16.6 MB, 33% saved.

PS> .\purr.exe l "X:\Sample folder.purr"
Sample folder                       0   dir
Sample folder/_ssl.dll         179432   exec
Sample folder/alice29.txt      152089   generic
Sample folder/figures.xlsx      20801   deflate
Sample folder/leaflet.pdf     1461493   deflate
Sample folder/photo.jpg       5111804   jpeg
Sample folder/piano.wav       3528044   pcm
Sample folder/report.docx       96846   dup
Sample folder/trailer.mp4     4372373   stored
...
```

It also prints JSON, returns [exit codes for scripts](GUIDE.md#command-line) and reads paths from standard input.

## Before you rely on it

- **Look for skipped files.** Loaf shows a warning when something could not be read. Click it for the reasons.
- **Keep a separate backup.** Compurr checks the new archive before giving the archive its final name, but it cannot protect against disk damage later. There is no recovery record. `purr x --salvage` can save the undamaged files if the end of the archive survived.
- **Do not use it to hide things.** The format has no password or encryption.
- **The other person needs Compurr too.** Only Compurr opens `.purr` files, and only on Windows x64.
- **Some details are left out.** Links are skipped. Permissions, creation times and alternate data streams are not stored.

## Build it yourself

You need Rust 1.100 or newer with MSVC, Visual Studio C++ Build Tools and Python 3.12.

```powershell
git clone https://github.com/jestermaxdelta/licompress.git
cd licompress
cargo test --workspace --locked
python tools/build_release.py
```

The programs land in `target\release`. Builds with `--no-default-features` leave out the LGPL part and cannot read archives that use the Deflate method. [More about building](GUIDE.md#build-from-source).

[Full guide](GUIDE.md) · [All results](bench/RESULTS.md) · [Archive format](docs/FORMAT.md) · [How the code got faster](bench/OPTIMIZATION.md) · [Report an issue](https://github.com/jestermaxdelta/licompress/issues)

Compurr is written in Rust and licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE). See [third-party credits and licences](THIRD-PARTY-LICENSES.md).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/night-dark.svg">
    <img src="assets/readme/night-light.svg" width="838" alt="Loaf asleep among the stars. Good night, big files.">
  </picture><br>
  <strong>If Loaf earned a spot in your tray, give Compurr a star.</strong>
</p>
