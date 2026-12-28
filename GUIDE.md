# Using Compurr on Windows

[Download the Windows x64 ZIP](https://github.com/jestermaxdelta/licompress/releases/download/v0.1.0/Compurr-0.1.0-windows-x64.zip) · [Release notes and SHA-256](https://github.com/jestermaxdelta/licompress/releases/tag/v0.1.0) · [Back to the README](README.md)

Extract the ZIP into a folder you want to keep. The unsigned build may trigger a Windows warning. To check the download, compare the output below with the checksum in the release notes.

```powershell
Get-FileHash .\Compurr-0.1.0-windows-x64.zip -Algorithm SHA256
```

Open `compurr.exe` to put Loaf on your desktop. For scripts, `purr.exe` works by itself. The ZIP also includes the source code, licences and `SHA256SUMS.txt`. The automatic **Source code** downloads on GitHub omit the executables.

## What happens when you drop something

| Drop | Result |
| --- | --- |
| One folder called `Notes` | `Notes.purr` beside the folder. Your original stays in place. |
| `Notes` and a second item | One archive named `Notes and 1 more.purr` beside the first item. |
| `Notes.purr` from the first example | A restored `Notes` folder, or `Notes (2)` if the original is still there. |
| Several Compurr archives | Each archive unpacks separately. |
| An archive and an ordinary file | Both go into a new archive. Drop the archive alone to unpack it. |

Compurr checks the file header to recognise an archive. Renaming a ZIP to `.purr` won't convert it. If the first item's folder is unwritable, Compurr can fall back to Downloads. Click a successful result to select the output in Explorer.

Can't drag from an elevated window? Use **Compress files…**, **Compress a folder…** or **Extract an archive…** in Loaf's right-click menu.

## Reading Loaf's signals

These [captures](tools/e2e/captures.py) show the 0.1.0 Windows app on generated files. The numbers belong to those jobs.

| Checking | Finished | Warning | Failed |
| :---: | :---: | :---: | :---: |
| <img src="assets/readme/captures/checking.png" width="192" alt="Pale green arc after the dark packing arc"> | <img src="assets/readme/captures/drop.png" width="192" alt="Loaf with stars and a savings figure"> | <img src="assets/readme/captures/warning.png" width="192" alt="Yellow exclamation mark on a finished job"> | <img src="assets/readme/captures/failed.png" width="192" alt="Sad Loaf with a red exclamation mark"> |

- **While packing**, the dark arc fills first. The lighter arc tracks a second pass that decodes the temporary archive and checks each section against the BLAKE3 hash recorded during packing.
- **After packing**, the number below Loaf shows the whole percentage saved, rounded down. A zero can mean the archive grew. Check the file sizes in Explorer for the exact difference.
- **The yellow badge** appeared because this folder contained a junction. Compurr skipped it and kept the other files. Click the result for details. Select the original folder directly to include its contents.
- **The red badge** appeared when we tried to unpack a damaged archive. Normal extraction stopped without publishing the damaged result. Keep the original archive if you want to [try recovery](#recovery).

The 0.1.0 warning dialog lists affected paths. The current source also explains the reason and code for up to 50 worker warnings, counts omitted entries and lets you copy the report with **Ctrl+C**. A numbered name means the item was stored. Check for skipped files before relying on an archive. Save virtual items to disk before retrying, and keep paths private.

## Choosing a mode

Right-click Loaf or its tray icon and open **Mode**. Both modes preserve the bytes of stored files, store exact duplicates once per archive and verify the result.

- **Balanced** is the default. It can choose LZMA2 for programs, PPMd for text or a reversible transform for formats such as JPEG and PCM WAV. The original JPEG file comes back byte for byte, including its embedded metadata.
- **Light** uses Zstandard or stores data directly. It skips the specialised transforms. Try it on a busy machine or when small differences in archive size don't matter.

The default memory budget is 256 MiB. To use less memory while you work, try **Light**, **Memory budget → 128 MiB** and **Settings → Quiet mode → Always**. Quiet mode halves the worker count, down to a minimum of one. The worker exits after the job.

The budget guides compression. A large archive can require more memory to extract. If you see “too many files”, try a larger budget or split the folder. The [scanner](crates/compurr-core/src/scan.rs) reserves up to half the budget for its file table, counting 240 bytes plus the encoded name per file or directory.

[Compare archive sizes, CPU time and memory on the same inputs](bench/EXAMPLES.md) · [Earlier measurements](bench/OPTIMIZATION.md)

## Desktop controls

- **Move** Loaf by dragging. Toggle **Always on top** to keep the drop target in reach.
- **Hide** Loaf by clearing **Pin Loaf on desktop**. Click the tray icon to bring Loaf back.
- **Pause**, **Resume** or **Cancel** from the right-click menu. For less motion, choose **Settings → Animations → Minimal**.
- **Pet** Loaf by moving the pointer back and forth. Keep going for a heart.
- **Remove** the app's settings and shortcuts from **Settings** before deleting the program folder.

## Command line

Open PowerShell in the extracted kit. This example uses the included `source` folder. Start with a fresh copy of the kit so the output names are free.

```powershell
.\purr.exe c .\source
.\purr.exe l .\source.purr
.\purr.exe t .\source.purr
.\purr.exe x -o .\Restored .\source.purr
```

`c` creates an archive. `l` reads the index and prints paths, sizes and compression routes. `t` decodes and verifies the contents without writing restored files. `x` restores the whole tree under `Restored\source`. Compurr cannot extract a single selected file.

For a script, `-o` names the archive file with `c` and the destination directory with `x` or `auto`. The `auto` command follows the desktop drop rules. This example requests Light mode, fewer workers and a JSON summary.

```powershell
.\purr.exe c --light --eco --budget 128 --json -o .\Light.purr .\source
.\purr.exe --help
```

Check `$LASTEXITCODE` immediately after each command. On a normal pack or extract, `0` means success and `1` means there were warnings. Higher codes signal a problem. JSON and file listings can contain local paths.

## What's in an archive

The [format](docs/FORMAT.md) stores file contents, names, folder structure, modification times and read-only, hidden and system attributes. It omits permissions, creation times, alternate data streams (including Mark of the Web) and hard-link relationships. Symbolic links, junctions and mount points are skipped. Reading cloud placeholders may download their contents.

Compurr writes `.purr` archives only. Recipients need Compurr on Windows x64. There is no password or encryption. Windows 11 x64 is tested. Windows 10 is untested.

## Recovery

A successful check covers the data at the time of the check. Keep a separate backup. The archive has no recovery record. If the index and trailer are intact, salvage can write the files that still pass verification into a new folder.

```powershell
.\purr.exe x --salvage .\Damaged.purr
```

Inspect `Damaged salvaged` and the warnings. Salvage returns `5` when it skips damaged files. If the index or trailer is unreadable, even salvage cannot open the archive.

## Build from source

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
