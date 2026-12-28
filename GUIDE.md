# Compurr guide

The [README](README.md) covers what Compurr does, its results and the first setup. This page is the reference for every setting, command and limit.

[Desktop settings](#desktop-settings) · [Loaf](#loaf) · [Modes and memory](#modes-and-memory) · [Command line](#command-line) · [Damaged archives](#damaged-archives) · [What an archive keeps](#what-an-archive-keeps) · [Build from source](#build-from-source)

## Desktop settings

Right-click Loaf or the tray icon.

| Menu item | What it does |
| --- | --- |
| **Compress files…**, **Compress a folder…**, **Extract an archive…** | Pick items in a Windows dialog instead of dragging them. |
| **Pause**, **Resume**, **Cancel** | Control the running job. Cancelling removes the unfinished archive. |
| **Pin Loaf on desktop** | Untick it to keep only the tray icon. Click the tray icon to bring Loaf back. |
| **Always on top** | Keeps Loaf above other windows so the drop target stays in reach. |
| **Mode** | **Fast, smaller than ZIP** or **Balanced, smallest**. |
| **Memory budget** | 128 MiB, 256 MiB (the default), 512 MiB or 1 GiB for a job. |
| **Settings → Loaf size** | Small, Medium or Large. |
| **Settings → Quiet mode** | **On battery** (the default), **Always** or **Never**. Quiet mode halves the worker threads and asks Windows to run them efficiently. |
| **Settings → Animations** | **Follow Windows**, **Always full** or **Minimal**. |
| **Settings → Start with Windows** | Starts Compurr when you sign in. |
| **Settings → Add to "Send to"**, **Add to right-click menu** | Lets you compress from File Explorer. |
| **Settings → Open .purr files with Compurr** | Makes a double-click unpack an archive. |
| **Settings → Remove Compurr's settings and shortcuts…** | Cleans up before you delete the folder. |

Windows blocks dragging from a program that runs as administrator onto a normal one. Use the menu or the command line for those files.

## Loaf

- **Move** Loaf by dragging.
- **Pet** Loaf by moving the pointer back and forth. Keep going for a heart.
- **Click a result** to find the archive or the extracted folder.
- **Click a warning** to see the skipped files and reasons. Builds from the current source show up to 50 reasons, count the rest and copy the list with **Ctrl+C**. The list contains file paths, so keep it private.

A numbered name in a warning means the item was stored under that name. Save virtual items, such as files dragged out of an email, to disk before you drop them.

## Modes and memory

**Fast** is the default. It uses the methods in the [README table](README.md#how-it-treats-each-kind-of-file) at settings that finish quickly, with Zstandard for programs and most data. **Balanced** spends more time for the smallest archive. Both store identical files once and both check the archive.

On a busy PC, combine **Memory budget → 128 MiB** and **Quiet mode → Always**. Without quiet mode, a job uses all but one of your logical processors at normal priority. The worker process exits when the job finishes.

The budget covers compression. Unpacking an archive made with a bigger budget can need more memory than the budget you have set now. **Automatic** takes a sixteenth of your PC's memory, at least 256 MiB and at most 1 GiB. 256 MiB fits roughly 500,000 files. Long paths lower that number.

## Command line

`purr.exe` works without the desktop app.

| Command | What it does |
| --- | --- |
| `purr c PATH...` | Compresses files and folders into one archive. |
| `purr x ARCHIVE...` | Extracts each archive. |
| `purr t ARCHIVE...` | Decodes each archive and checks every hash without writing files. |
| `purr l ARCHIVE` | Lists path, size and method as tab-separated text. |
| `purr x --salvage ARCHIVE...` | Saves the undamaged files of a damaged archive. |
| `purr auto PATH...` | Does what a drop on Loaf does. |

| Option | What it does |
| --- | --- |
| `-o PATH` | Output file for `c`. Destination folder for `x` and `auto`. |
| `--fast` | Fast mode, the default. `--light` from 0.1.0 still works and means the same. |
| `--balanced` | Balanced mode. |
| `--budget MIB` | Memory budget from 128 to 4096. The default is a sixteenth of your PC's memory, from 256 to 1024. |
| `--threads N` | Worker threads. The default is one less than your logical processors, at most 16. |
| `--eco` | Quiet mode. |
| `--no-typed` | Skips the special methods for photos, documents, music and pictures. |
| `--safe` | `--no-typed` with one thread. |
| `--json` | Prints one JSON object per finished job. |
| `--stdin-paths` | Reads paths from standard input, one per line. |

```powershell
.\purr.exe c --eco --budget 128 "C:\Data\Notes"
.\purr.exe l "C:\Data\Notes.purr"
```

<details>
<summary><strong>Exit codes for scripts</strong></summary>

| Code | Meaning |
| ---: | --- |
| 0 | Done |
| 1 | Done with warnings, such as skipped files |
| 2 | Wrong options |
| 3 | A file could not be read or written |
| 4 | Disk full |
| 5 | Not an archive, or a damaged one |
| 6 | The new archive failed its check and was not kept |
| 7 | Cancelled |
| 8 | Made by a newer version, or by a feature this build leaves out |
| 9 | Internal error |
| 10 | Nothing to do |
| 11 | Too many files for the memory budget |

</details>

## Damaged archives

A normal extraction stops at the first sign of corruption. `--salvage` keeps going and saves every file that still matches its hash.

```powershell
.\purr.exe x --salvage "C:\Data\Damaged.purr"
```

Salvage needs the index and trailer at the end of the archive. There is no recovery record, so if those are damaged nothing can be read. Keep a separate backup of important files.

## What an archive keeps

| Kept | Left out |
| --- | --- |
| File contents | Permissions (access control lists) |
| Names, including Unicode and long paths | Creation times |
| Modification times | Alternate data streams, including Mark of the Web |
| Read-only, hidden and system attributes | Hard-link relationships |
| Empty files and folders | Symbolic links, junctions and mount points |

- The check runs on the archive that was just written. It cannot protect against disk damage later.
- Windows may download cloud placeholders when Compurr reads them.
- Compurr writes only `.purr`. It cannot make ZIP or 7z files, or extract one selected file from an archive.
- The [format description](docs/FORMAT.md) is complete enough to write another reader from.

## Build from source

You need Windows x64, Rust 1.100 or newer with the MSVC toolchain, Visual Studio C++ Build Tools and Python 3.12.

```powershell
git clone https://github.com/jestermaxdelta/licompress.git
cd licompress
cargo test --workspace --locked
python tools/build_release.py
python tools/portable.py
```

The programs land in `target\release`. The portable ZIP in `target` includes sources, checksums and licence notices.

The default build uses the LGPL-licensed `cabac` through `preflate-rs`. To leave it out, build each package on its own. These builds cannot read archives that use the Deflate method.

```powershell
cargo build --release --locked -p compurr-app --no-default-features
cargo build --release --locked -p compurr-cli --no-default-features
```

The README pictures come from [`tools/readme`](tools/readme/build.py) and [`tools/e2e/captures.py`](tools/e2e/captures.py), its charts and tables from [`bench/results`](bench/RESULTS.md).

## Contributing

Found a file that barely shrinks or takes too long? [Open an issue](https://github.com/jestermaxdelta/licompress/issues) with the file type, rough size, mode and Windows version. Keep private files out of reports.
