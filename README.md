<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/hero-dark.svg">
    <img src="assets/readme/hero-light.svg" width="838" alt="Compurr. Small files. Quiet purr. Every bit back.">
  </picture>
</p>

<p align="center">
  <strong>Compurr is a free Windows app that packs files and folders into one smaller archive, then proves it can give every byte back.</strong><br>
  Drop something on Loaf, the cat on your desktop, and get a <code>.purr</code> file. Drop that on Loaf to unpack it.<br>
  Only Compurr opens <code>.purr</code> files, so whoever you send one to needs it too. (The app is Compurr, the repo is licompress.)
</p>

<p align="center">
  <a href="https://github.com/jestermaxdelta/licompress/releases/download/v0.2.0/Compurr-0.2.0-windows-x64.zip"><img width="302" src="assets/readme/windows.svg" alt="Download Compurr for Windows x64"></a><br>
  <sub>For 64-bit Windows 11. Unzip and run, no installer. Free and open source.</sub>
</p>

<p align="center">
  <a href="#what-it-does">What it does</a> ·
  <a href="#set-it-up">Set it up</a> ·
  <a href="#results">Results</a> ·
  <a href="#command-line">Command line</a> ·
  <a href="#before-you-rely-on-it">Limits</a> ·
  <a href="https://github.com/jestermaxdelta/licompress/releases/tag/v0.2.0">Release notes &amp; checksum</a>
</p>

## What it does

The ZIP that Windows makes uses the same general method for every file. Compurr looks at what each file really is and picks a method made for it. That is why it can shrink files that are already compressed, such as photos, PDFs and Word documents, and still rebuild them exactly.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/steps-dark.svg">
    <img src="assets/readme/steps-light.svg" width="838" alt="Four steps. Look at the first bytes of every file. Choose a method for each one. Pack everything into one .purr file. Unpack it again and compare hashes before saving.">
  </picture>
</p>

## See it work

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/demo-dark.gif">
    <img src="assets/readme/captures/demo-light.gif" width="200" alt="A real job. Loaf swallows a folder, kneads while the ring fills and ends with minus 33 percent.">
  </picture><br>
  <sub>A real job in Balanced mode, recorded from the app. <a href="bench/RESULTS.md#the-sample-folder">14 everyday files</a> went from 16.6 MB to 11.1 MB.</sub>
</p>

Loaf shows how a job is going. These are pictures of the running app.

<table align="center">
  <tr>
    <td align="center" width="33%"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/idle-dark.png"><img src="assets/readme/captures/idle-light.png" width="76" alt="Loaf sitting and waiting"></picture><br><strong>Waiting</strong><br><sub>Drop something here.</sub></td>
    <td align="center" width="33%"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/working-dark.png"><img src="assets/readme/captures/working-light.png" width="76" alt="Loaf kneading while a dark green ring fills"></picture><br><strong>Packing</strong><br><sub>The dark ring fills.</sub></td>
    <td align="center" width="33%"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/checking-dark.png"><img src="assets/readme/captures/checking-light.png" width="76" alt="Loaf kneading while the light green part of the ring fills"></picture><br><strong>Checking</strong><br><sub>The light ring fills.</sub></td>
  </tr>
  <tr>
    <td align="center" width="33%"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/done-dark.png"><img src="assets/readme/captures/done-light.png" width="76" alt="Loaf happy above a pill that says minus 33 percent"></picture><br><strong>Done</strong><br><sub>33% saved.</sub></td>
    <td align="center" width="33%"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/warning-dark.png"><img src="assets/readme/captures/warning-light.png" width="76" alt="Loaf happy with a yellow exclamation mark"></picture><br><strong>Skipped files</strong><br><sub>Click for the reasons.</sub></td>
    <td align="center" width="33%"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/failed-dark.png"><img src="assets/readme/captures/failed-light.png" width="76" alt="Loaf grey and sad with a red exclamation mark"></picture><br><strong>Failed</strong><br><sub>Nothing is left behind.</sub></td>
  </tr>
</table>

## Set it up

You need a 64-bit PC with Windows 11. Windows 10 is untested.

1. **[Download the ZIP](https://github.com/jestermaxdelta/licompress/releases/download/v0.2.0/Compurr-0.2.0-windows-x64.zip)**, right-click it and choose **Extract All**. Put the folder somewhere it can stay.
2. **Open `compurr.exe`.** The app is unsigned, so Windows may show a warning. To check the download first, run the command below. Loaf then sits down on your desktop.
3. **Drop files or a folder onto Loaf.** The `.purr` archive appears next to the first item. Your originals stay where they are.
4. **Click the result** to see the archive in File Explorer.
5. **Drop the archive onto Loaf** to unpack it. If a name is taken, Compurr adds a number. It does not overwrite your files.

```powershell
Get-FileHash .\Compurr-0.2.0-windows-x64.zip -Algorithm SHA256
# 25b9d2e6c6c77634fa99b180691ebc483485cefb17533a03b7d3263734c1dc23
```

Right-click Loaf or the tray icon for everything else.

| I want to | Do this |
| --- | --- |
| Get the smallest archive | **Mode → Balanced, smallest** |
| Go easy on a busy PC | **Memory budget → 128 MiB** and **Settings → Quiet mode → Always** |
| Stop or pause a job | **Pause** or **Cancel**. Cancelling removes the unfinished archive. |
| Compress from File Explorer | **Settings → Add to right-click menu** |
| Unpack with a double-click | **Settings → Open .purr files with Compurr** |
| Keep only the tray icon | Untick **Pin Loaf on desktop** |
| Remove Compurr | **Settings → Remove Compurr's settings and shortcuts…**, then delete the folder |

The [guide](GUIDE.md) explains every setting.

## How it treats each kind of file

This is what **Balanced** does. **Fast**, the mode you start with, treats music, pictures and programs the same way. It skips the photo method and opens documents only when that is quick, so those shrink less.

| You drop | What Compurr does with it |
| --- | --- |
| **JPEG** photos | Packs the picture data more tightly. No quality is lost and the same file comes back. |
| **PNG, Word, Excel, PowerPoint, PDF, ZIP, gzip** | Opens the old compression inside, packs the contents better and rebuilds the exact original later. |
| **WAV** music | Stores the sound as lossless FLAC. |
| **BMP, PPM, PGM** pictures | Guesses each pixel from its neighbours and stores only the misses. |
| **Programs** (EXE, DLL) | Rewrites jump addresses so that they repeat, which packs better. |
| **Text, code and data** | Tries two methods on a sample of bigger files and keeps the smaller result. |
| **MP4, MP3, 7z, RAR** and similar | Stores them as they are. There is little left to squeeze. |
| **The same file twice** | Stores it once. |

It goes by the contents, so a wrong file extension does not fool it. When a special method saves too little, the file is packed the ordinary way.

## Results

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/sizes-dark.svg">
    <img src="assets/readme/sizes-light.svg" width="838" alt="Bar chart of the size left after packing 14 kinds of file with Windows ZIP, 7-Zip Ultra and Compurr Balanced. The numbers are in the table below.">
  </picture>
</p>

Compurr made the smallest archive for 13 of these 14 sets, and beat Windows ZIP on all of them. The gap is widest on files that other tools barely shrink, such as Word, Excel and WAV.

**Where it does worse:** 7-Zip Ultra packs programs smaller, 24% against 27%. Pictures inside Office files are not repacked, so documents full of photos kept 85%. Video, music and archives that are already packed stay about the same size.

<details>
<summary><strong>Every size in numbers</strong></summary>

<!-- results:sizes -->
| Files | Original | Windows ZIP | 7-Zip Ultra | Compurr Fast | Compurr Balanced |
| --- | ---: | ---: | ---: | ---: | ---: |
| Silesia test set | 212 MB | 68.2 MB (32.2%) | 48.7 MB (23.0%) | 58.1 MB (27.4%) | **45.3 MB (21.4%)** |
| Canterbury test set | 2.8 MB | 0.7 MB (26.2%) | 0.5 MB (17.2%) | 0.5 MB (17.6%) | **0.4 MB (15.2%)** |
| Wikipedia text | 100 MB | 36.5 MB (36.5%) | 24.8 MB (24.8%) | 31.2 MB (31.2%) | **23.4 MB (23.4%)** |
| BMP pictures | 36.0 MB | 14.5 MB (40.3%) | 11.9 MB (33.1%) | 8.8 MB (24.4%) | **8.4 MB (23.3%)** |
| WAV music | 90.6 MB | 84.4 MB (93.1%) | 66.6 MB (73.5%) | 35.3 MB (38.9%) | **35.3 MB (38.9%)** |
| Programs | 118 MB | 45.8 MB (38.9%) | **28.4 MB (24.1%)** | 38.3 MB (32.5%) | 31.3 MB (26.5%) |
| gzip files | 68.2 MB | 68.0 MB (99.7%) | 68.0 MB (99.6%) | 67.6 MB (99.1%) | **49.5 MB (72.5%)** |
| Word and Excel | 76.9 MB | 71.5 MB (93.0%) | 64.8 MB (84.3%) | 66.9 MB (87.1%) | **48.6 MB (63.2%)** |
| Office with photos | 332 MB | 301 MB (90.7%) | 286 MB (86.2%) | 296 MB (89.1%) | **283 MB (85.4%)** |
| PDFs | 108 MB | 89.1 MB (82.7%) | 77.6 MB (72.0%) | 80.5 MB (74.7%) | **69.9 MB (64.9%)** |
| PNG screenshots | 6.1 MB | 5.1 MB (83.3%) | 5.0 MB (82.4%) | 5.0 MB (83.0%) | **4.4 MB (71.9%)** |
| PNGs from the web | 38.1 MB | 37.9 MB (99.5%) | 37.7 MB (99.1%) | 37.5 MB (98.5%) | **33.9 MB (89.0%)** |
| JPEGs from the web | 8.1 MB | 7.6 MB (93.3%) | 7.3 MB (90.5%) | 7.5 MB (91.8%) | **6.1 MB (75.8%)** |
| Mixed downloads | 219 MB | 208 MB (95.0%) | 196 MB (89.7%) | 191 MB (87.6%) | **179 MB (82.0%)** |
<!-- /results -->

</details>

### Speed and memory

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/cost-dark.svg">
    <img src="assets/readme/cost-light.svg" width="838" alt="Three bar charts for the 212 MB Silesia set. Fast finishes in 1.9 seconds, Windows ZIP in 8.4, Balanced in 8.8, 7-Zip in 22.9 and 7-Zip Ultra in 50.7. Fast needs 161 MiB of memory, Balanced 637 MiB and 7-Zip Ultra 2,191 MiB.">
  </picture>
</p>

**Fast** packed this 212 MB set in 1.9 seconds. Windows ZIP took 8.4 seconds and its file was bigger. **Balanced** took about as long as Windows ZIP, 8.8 seconds, and made the smallest archive.

Unpacking is slower than Windows: 5 seconds for the Balanced archive and 2 for the Fast one, against half a second for the ZIP. In Balanced, PDFs and gzip files need patience, because it opens and rebuilds what is inside them: 108 MB of PDFs took 47 seconds. All packing times include the check at the end.

<sub>Measured on a Ryzen 5 5600X with Windows 11 while the PC was in normal use. Times are the middle of three runs. 7-Zip Ultra and the PDFs ran once. Every archive was unpacked and compared with the original. <a href="bench/RESULTS.md">All numbers, files and steps to repeat it</a>.</sub>

## Command line

`purr.exe` in the same folder does the same work without the cat. Open PowerShell there.

```powershell
.\purr.exe c "C:\Data\Photos"                         # pack a folder into Photos.purr
.\purr.exe t "C:\Data\Photos.purr"                    # check every file without unpacking
.\purr.exe l "C:\Data\Photos.purr"                    # list files and the method each one got
.\purr.exe x -o "C:\Restored" "C:\Data\Photos.purr"   # unpack
```

<details>
<summary><strong>What it prints</strong></summary>

The sample folder from the recording. The list shows each file, its size and the method it got. Some lines are left out and the columns are lined up.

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

</details>

It also prints JSON, returns [exit codes for scripts](GUIDE.md#command-line) and reads paths from standard input.

## Before you rely on it

- **Look for skipped files.** Loaf shows a warning when something could not be read. Click it for the reasons.
- **Keep a separate backup.** Compurr checks the new archive before giving the archive its final name, but it cannot protect against disk damage later. There is no recovery record. `purr x --salvage` can save the undamaged files if the end of the archive survived.
- **Do not use it to hide things.** The format has no password or encryption.
- **Some details are left out.** Links are skipped. Permissions, creation times and alternate data streams are not stored.

## Build it yourself

You need Rust 1.100 or newer with MSVC, Visual Studio C++ Build Tools and Python 3.12. The [guide](GUIDE.md#build-from-source) has the commands. Builds with `--no-default-features` leave out the LGPL part and cannot read archives that use the Deflate method.

[Full guide](GUIDE.md) · [All results](bench/RESULTS.md) · [Archive format](docs/FORMAT.md) · [How the code got faster](bench/OPTIMIZATION.md) · [Report an issue](https://github.com/jestermaxdelta/licompress/issues)

Compurr is written in Rust and licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE). See [third-party credits and licences](THIRD-PARTY-LICENSES.md).
