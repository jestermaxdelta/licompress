<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/hero-dark.svg">
    <img src="assets/readme/hero-light.svg" width="838" alt="Compurr. Lossless archives for Windows.">
  </picture>
</p>

<p align="center">
  <strong>A lossless Windows compressor with a desktop cat named Loaf.</strong><br>
  Drop files or folders onto Loaf to make one verified <code>.purr</code> archive beside your originals.<br>
  Drop the archive back to unpack it.
</p>

<p align="center">
  <a href="https://github.com/jestermaxdelta/licompress/releases/download/v0.1.0/Compurr-0.1.0-windows-x64.zip"><img width="302" src="assets/readme/windows.svg" alt="Download Compurr for Windows x64"></a><br>
  <sub>0.1.0 · 3.14 MB ZIP · Portable · Offline · No telemetry</sub><br>
  <a href="https://github.com/jestermaxdelta/licompress/releases/tag/v0.1.0">Release notes and SHA-256</a> ·
  <a href="#archive-sizes">Archive sizes</a> ·
  <a href="#command-line">Command line</a> ·
  <a href="GUIDE.md">Full guide</a>
</p>

## Try it with the download

1. **Extract the ZIP** and open `compurr.exe`. Windows may warn you that the build is unsigned.
2. **Drop the included `source` folder onto Loaf.** Click the result to find `source.purr` in Explorer.
3. **Drop `source.purr` back onto Loaf.** With the original still there, the restored folder gets the name `source (2)`. You can compare them side by side.

<p align="center">
  <picture>
    <source media="(prefers-reduced-motion: reduce) and (prefers-color-scheme: dark)" srcset="assets/readme/captures/drop-dark.png">
    <source media="(prefers-reduced-motion: reduce)" srcset="assets/readme/captures/drop.png">
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/captures/demo-dark.gif">
    <img src="assets/readme/captures/demo.gif" width="336" alt="A real job on generated files. Loaf kneads as the green ring fills, then shows the space saved.">
  </picture><br>
  <sub>Compurr 0.1.0 on a generated test folder. Dark green tracks packing. Pale green tracks verification.</sub>
</p>

**Sharing a file?** Your recipient needs Compurr on Windows x64. The download is a ZIP, but Compurr itself reads and writes `.purr` archives. They have no password or encryption.

## Archive sizes

Right-click Loaf or the tray icon to choose a mode. **Balanced** is the default. It looks at the contents and can use specialised compression for files like JPEGs and Office documents. **Light** uses Zstandard or stores bytes directly to reduce the work.

The **140 files** in the download's source folder totalled **1,753,877 bytes**. Balanced packed them into **345,019 bytes** and Light into **482,462 bytes**. We also tried Office documents, web JPEGs, Compurr's own Windows binaries and the original download ZIP.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="bench/results/sizes-0.1.0-dark.svg">
    <img src="bench/results/sizes-0.1.0-light.svg" width="838" alt="Balanced made the smallest archives on source, programs, Office files, JPEGs and the download ZIP. Both modes tied on random data and its copies.">
  </picture><br>
  <sub>Compurr 0.1.0 and ZIP with Deflate level 6. Each bar includes the archive overhead.</sub>
</p>

For 200 Office files, Light cut peak committed memory from **165.98 MiB to 15.48 MiB** during packing and verification. Its archive was larger than ZIP.

Some files grow in either mode. A 1 MiB file of random bytes grew by 257 bytes. Adding three identical copies to the same job cost just 89 more bytes because both modes store duplicate contents once.

All **42 extractions** across seven folders matched the original paths and SHA-256 hashes. The tests used fixed timestamps, so your archive may differ slightly. [See exact sizes, CPU and memory measurements, raw data and commands](bench/EXAMPLES.md).

## Command line

`purr.exe` works without the desktop app. In PowerShell, start in a freshly extracted copy of the download. These commands pack the included folder, list the contents, test the archive and extract it under `Restored`.

```powershell
.\purr.exe c .\source
.\purr.exe l .\source.purr
.\purr.exe t .\source.purr
.\purr.exe x -o .\Restored .\source.purr
```

## What gets checked

Compurr writes a temporary archive, decodes it and checks the contents against the original BLAKE3 hashes before giving the archive its final name. **Check for skipped files** if Loaf shows a yellow exclamation mark. A verified archive can still be missing a file Compurr couldn't read.

<details>
<summary><strong>What gets restored, and what happens if a file is damaged?</strong></summary>

Compurr keeps file contents, names, directories, modification times and basic attributes. It skips links and junctions and omits permissions and alternate data streams. Keep a separate backup. There is no recovery record. If the index and trailer survive, `--salvage` can recover files that still verify.

[Read the guide to warnings and recovery](GUIDE.md) · [Explore the archive format](docs/FORMAT.md)

</details>

<details>
<summary><strong>Move, hide or pet Loaf</strong></summary>

<p align="center">
  <img src="assets/readme/state-carried.svg" width="72" alt="Loaf being carried">
  <img src="assets/readme/state-knead-a.svg" width="72" alt="Loaf kneading">
  <img src="assets/readme/state-loaf.svg" width="72" alt="Loaf after a job">
  <img src="assets/readme/state-petted.svg" width="72" alt="Loaf blushing">
</p>

Drag Loaf to move it. Untick **Pin Loaf on desktop** to hide it and click the tray icon to bring it back. The right-click menu can pause, resume or cancel a job. To pet Loaf, move the pointer back and forth.

</details>

<details>
<summary><strong>Windows support and building from source</strong></summary>

Tested on Windows 11 x64. Windows 10 is untested. [Build from source](GUIDE.md) with Rust 1.100 or later, MSVC and Python 3.12. Builds with `--no-default-features` omit the LGPL Deflate dependency and cannot read archives that use that codec.

</details>

[User guide](GUIDE.md) · [Benchmark tools](bench/README.md) · [Report an issue](https://github.com/jestermaxdelta/licompress/issues)

Compurr is written in Rust and licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE). See [third-party credits and licences](THIRD-PARTY-LICENSES.md).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/night-dark.svg">
    <img src="assets/readme/night-light.svg" width="838" alt="Loaf asleep among the stars. Good night, big files.">
  </picture>
</p>
