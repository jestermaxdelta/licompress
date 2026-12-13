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

**Sending a file?** Your recipient needs Compurr on Windows x64 to open a `.purr`. The archive stores the original file contents losslessly. It has no password or encryption.

## Choose a mode

Right-click Loaf or the tray icon to change settings.

| Mode | When to use it |
| --- | --- |
| **Balanced** · default | For smaller archives. Compurr picks a compressor based on file contents. |
| **Light** | For faster jobs. Zstandard keeps memory use low while you work. |

For a busy PC, combine **Light** with **Memory budget → 128 MiB** and **Settings → Quiet mode → Always**. Quiet mode halves the worker count. The worker exits when the job finishes.

Both modes store identical files once. Already compressed media may shrink very little or grow slightly. [See the local benchmark results and their limits](bench/OPTIMIZATION.md).

## Meet Loaf

<p align="center">
  <img src="assets/readme/state-carried.svg" width="72" alt="Loaf being carried">
  <img src="assets/readme/state-knead-a.svg" width="72" alt="Loaf kneading">
  <img src="assets/readme/state-loaf.svg" width="72" alt="Loaf showing an example result">
  <img src="assets/readme/state-petted.svg" width="72" alt="Loaf blushing">
</p>

- **Move** Loaf by dragging. Select **Always on top** to keep the drop target in reach.
- **Hide** Loaf by unticking **Pin Loaf on desktop**. Click the tray icon to bring Loaf back.
- **Pause, resume or cancel** a job from the right-click menu. Click a warning result for skipped files, reasons and codes. Press **Ctrl+C** in the dialog to copy the local review list. Keep paths private. The dialog shows up to 50 worker warnings and counts omitted entries. Save unsupported virtual items to disk before retrying. A numbered name means the item was stored.
- **Pet** Loaf by moving the pointer back and forth. Keep going for a heart.

## Command line

`purr.exe` works independently of the desktop app. Run these commands from the extracted folder in PowerShell.

```powershell
.\purr.exe c "C:\Data\Photos"
.\purr.exe t "C:\Data\Photos.purr"
.\purr.exe x -o "C:\Restored" "C:\Data\Photos.purr"
```

<details>
<summary><strong>More commands and recovery</strong></summary>

```powershell
.\purr.exe c --light --eco --budget 128 "C:\Data\Notes"
.\purr.exe l "C:\Data\Notes.purr"
.\purr.exe x --salvage "C:\Data\Damaged.purr"
.\purr.exe --help
```

Normal extraction stops on corruption. With an intact archive index and trailer, `--salvage` can recover files that pass verification. There is no recovery record. Keep a separate backup of important files.

</details>

<details>
<summary><strong>Verification, file limits and Windows metadata</strong></summary>

The app writes a temporary archive, decodes it, and compares each file's hash before giving the archive its final name. This checks what was written. It cannot protect against later disk damage.

- The archive keeps file contents, names, modification times and basic attributes. It omits access control lists, creation times, alternate data streams (including Mark of the Web) and hard-link relationships.
- Compurr skips symbolic links, junctions and mount points. Windows may download cloud placeholders when they are read.
- The default budget fits roughly 500,000 files. Long paths and available memory affect that limit. Extraction may need more memory than the selected budget.
- Compurr writes its own [archive format](docs/FORMAT.md). It cannot produce ZIP or 7z archives or extract a single selected file.
- Tested on Windows 11 x64. Windows 10 is untested. Windows blocks dragging from elevated apps to a normal desktop app.

</details>

<details>
<summary><strong>Build from source</strong></summary>

Use Windows x64 with Rust 1.100 or newer, the MSVC toolchain, Visual Studio C++ Build Tools and Python 3.12.

```powershell
cargo test --workspace --locked
python tools/build_release.py
python tools/portable.py
```

The programs land in `target\release`. The portable ZIP in `target` includes sources, checksums and licence notices.

The default build uses LGPL-licensed `cabac` through `preflate-rs`. To omit that dependency, build each package separately. These builds cannot read archives that use the specialised Deflate codec.

```powershell
cargo build --release --locked -p compurr-app --no-default-features
cargo build --release --locked -p compurr-cli --no-default-features
```

</details>

## Contributing

Found a file that barely shrinks or takes too long? [Open an issue](https://github.com/jestermaxdelta/licompress/issues) with the file type, approximate size, selected mode and Windows version. Keep private files out of reports.

Compurr is written in Rust and licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE). See [third-party credits and licences](THIRD-PARTY-LICENSES.md).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/night-dark.svg">
    <img src="assets/readme/night-light.svg" width="838" alt="Loaf asleep among the stars. Good night, big files.">
  </picture><br>
  <strong>If Loaf earned a spot in your tray, give Compurr a star.</strong>
</p>
