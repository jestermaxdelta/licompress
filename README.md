<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/hero-dark.svg">
    <img src="assets/readme/hero-light.svg" width="838" alt="Compurr — Small files. Quiet purr. Every bit back.">
  </picture>
</p>

<p align="center">
  <strong>A tiny, lossless file compressor for Windows, disguised as a desktop cat.</strong><br>
  Drag a folder onto Loaf. Get one verified <code>.purr</code> archive. Drop it back to unpack.
</p>

<p align="center">
  <a href="https://github.com/jestermaxdelta/licompress/releases/download/v0.1.0/Compurr-0.1.0-windows-x64.zip"><img width="302" src="assets/readme/windows.svg" alt="Download Compurr for Windows x64"></a><br>
  <sub>3.14 MB ZIP · Portable · Works offline · No installer · No telemetry</sub>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#choose-a-mode">Choose a mode</a> ·
  <a href="#command-line">Command line</a> ·
  <a href="https://github.com/jestermaxdelta/licompress/releases/tag/v0.1.0">Release notes &amp; checksum</a>
</p>

## Quick start

1. **Unzip the download** and open `compurr.exe`. This build is unsigned, so Windows may show a warning.
2. **Drop files or folders onto Loaf.** Compurr saves the archive beside the first item and leaves your originals alone.
3. **Click the result** to find the archive. Drop the archive back onto Loaf to restore it. If a name is taken, Compurr adds a number.

<p align="center">
  <img src="assets/readme/captures/demo.gif" width="400" alt="A real compression job. Loaf kneads while the ring fills, then shows the space saved."><br>
  <sub>Loaf at work on a test folder. Savings depend on the contents.</sub>
</p>

**Sharing an archive?** Recipients need Compurr on Windows x64. The format has no password or encryption. Windows 11 x64 is tested. Windows 10 is untested.

## Choose a mode

Right-click Loaf or the tray icon. **Balanced** picks a compressor for each file. **Light** uses Zstandard for lower memory use and faster jobs. On a busy PC, try Light with a 128 MiB budget and Quiet mode.

Check the result for skipped files. The current source shows reasons for up to 50 worker warnings, counts the rest and lets you copy the list with **Ctrl+C**. Keep paths private.

## Command line

Run these in PowerShell from the extracted folder to compress, test and unpack a folder.

```powershell
.\purr.exe c "C:\Data\Photos"
.\purr.exe t "C:\Data\Photos.purr"
.\purr.exe x -o "C:\Restored" "C:\Data\Photos.purr"
```

<details>
<summary><strong>Verification and recovery limits</strong></summary>

Compurr compares the decoded contents with the original hashes before giving the archive its final name. It skips links and omits permissions and alternate data streams. Keep a separate backup. There is no recovery record. If the index and trailer survive damage, `--salvage` can extract files that still verify.

</details>

<details>
<summary><strong>Loaf controls and source builds</strong></summary>

<p align="center">
  <img src="assets/readme/state-carried.svg" width="72" alt="Loaf being carried">
  <img src="assets/readme/state-knead-a.svg" width="72" alt="Loaf kneading">
  <img src="assets/readme/state-loaf.svg" width="72" alt="Loaf showing an example result">
  <img src="assets/readme/state-petted.svg" width="72" alt="Loaf blushing">
</p>

Drag Loaf to move it and use the tray icon to bring it back. The right-click menu can pause, resume or cancel a job.

[Build from source](GUIDE.md) with Rust 1.100 or later, MSVC and Python 3.12. Builds with `--no-default-features` omit the LGPL Deflate dependency and cannot read archives that use that codec.

</details>

[Full guide](GUIDE.md) · [Format](docs/FORMAT.md) · [Benchmarks](bench/OPTIMIZATION.md) · [Report an issue](https://github.com/jestermaxdelta/licompress/issues)

Compurr is written in Rust and licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE). See [third-party credits and licences](THIRD-PARTY-LICENSES.md).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/night-dark.svg">
    <img src="assets/readme/night-light.svg" width="838" alt="Loaf asleep among the stars. Good night, big files.">
  </picture><br>
  <strong>If Loaf earned a spot in your tray, give Compurr a star.</strong>
</p>
