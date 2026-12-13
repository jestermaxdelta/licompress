# Compurr benchmarks

The [optimization notes](OPTIMIZATION.md) explain the local measurements. The Windows 11 harness uses Python 3.12+ and its standard library. Each generated report includes executable hashes and run conditions. Generated reports and samples stay local.

## Reproduce a run

```
python -I bench/bench.py fetch          # competitors and corpora, SHA-256 checked, each in its own folder
python -I bench/bench.py gen            # screenshots, WAV, gzip, Office-with-images, versions, downloads mix, stress set
python -I bench/bench.py selftest       # the measurement core against children of known cost
python -I bench/bench.py run --release-set --dry-run  # the rows and the repetitions planned for each; measures nothing
python -I bench/bench.py run --release-set --bin-dir target/release
python -I bench/bench.py idle --bin-dir target/release
python -I bench/bench.py startup --bin-dir target/release
python -I bench/bench.py report         # writes bench/results/stats.json
python -I bench/bench.py report --check # exit 1 if stats.json is not valid, no longer matches its run, or the binaries changed
python -I bench/bench.py report --sample          # rewrites bench/results/stats.sample.json from bench/sample.py
python -I bench/bench.py report --sample --check  # the same checks for the sample
python -B -m unittest discover bench
```

`-I` keeps Python from loading code from the data folders the harness reads. `run --quick` does one repetition at default threads and waits only 5 s for a quiet hold. It is for development only: every timing of a `--quick` run is noisy, and its `stats.json` says `"provisional": true`. `stats.json` is provisional whenever the run was not the whole release set, or a timing that a stat or gate reads is noisy or not quiet; `provisional_why` says which. A noisy timing that only the tables show leaves `stats.json` final: it is left out of the losses table, shown as `noisy` in the full results and counted in `noisy_timings`. `--release-set` combined with a filter (`--corpus`, `--tool`, `--preset`, `--variant`, `--threads`) or with `--reps` under 3 keeps the release defaults but is recorded with `harness.release_set` false, so its `stats.json` is provisional too. `run` also takes `--corpus`, `--tool`, `--preset`, `--variant`, `--threads`, `--reps`, `--gate`, `--quiet-threshold`, `--fresh` and `--dry-run`, which prints the rows of the run with the repetitions planned for each and the totals, and measures nothing; `fetch --only ID...` fetches single tools or downloads, and `fetch --only photos` the CC0 photo set. `gen` needs `ffmpeg` on PATH for the WAV set and half of the screenshots.

## A run can be stopped

`run` writes `<cache>\runs\<run_id>.json` and `latest.json` after every repetition of every row, next to `<run_id>.state.json`, which holds the plan and the raw repetitions. Start the same command again and it continues that run: finished rows are not measured again, and the run keeps its id. A run is resumed only when the plan is the same: corpora and their hashes, tools, settings, repetitions and the binaries' SHA-256. `--fresh` gives up the interrupted run and starts a new one. `harness.complete`, `rows_finished` and `rows_planned` in the results file say how far a run got; the state file is deleted when it finishes.

A run also stops by itself after 10 missed quiet windows in a row (see below): it saves its state, prints why, and exits with code 3. Close what keeps the machine busy and start the same command again to continue.

## Where things go

- Cache: `%LOCALAPPDATA%\compurr-bench-cache`, or `COMPURR_BENCH_CACHE`. It holds downloads, unpacked tools, corpora, scratch output and `runs\<run_id>.json` with `runs\latest.json`.
- Binaries: `--bin-dir`, else `COMPURR_BIN_DIR`, else `target\release`.
- Only `report` writes into `bench/results/`: `stats.json`, plus the run it came from as `<run_id>.json` and `latest.json`. `report --check` compares against that `latest.json`.

## How a row is measured

- Each command is created suspended with `CreateProcessW`, put in its own Job Object, and its primary thread is resumed; the clock starts at the resume. The self-test checks that the harness adds under 5 ms per launch. Every measured process, the app under the idle probe included, is created in `NORMAL_PRIORITY_CLASS`, so none inherits the below-normal or idle class of the shell that started the harness, and the run file records this as `harness.priority_class`.
- User and kernel CPU, peak commit and the process count come from the job, so children count. Windows attaches `conhost.exe` to every console program started without a console, so a single console tool shows 2 processes and its peak commit includes conhost's 1 to 2 MB, for every tool alike. Cycles and peak working set are the root process's only.
- **Quiet rule.** Before every timed step the harness waits up to 60 s for a quiet hold: 1 s in which the whole machine used at most the threshold of its CPU. The threshold is 1 divided by the number of logical processors, one processor's worth (0.125 on the 8-processor project machine). A step is `quiet` only when it had its hold and `busy_during`, the share of all logical processors that something other than the timed commands kept busy while they ran, stayed at or under the threshold. `harness.quiet` holds the threshold, hold and wait of the run; `--gate` changes the wait, `--quick` shortens it to 5 s, `run --quiet-threshold` and `startup --quiet-threshold` change the threshold. Each timing records `quiet`, `busy_before` (the busy share last seen before it) and `busy_during` (the largest over its repetitions); the row keeps every repetition's value in `compress_busy_during` and `decompress_busy_during`. A timing that was not quiet never becomes a chart or a stat, and the speed gate it belongs to is `not measured`. A Compurr compress job, its verify pass included, runs its workers below normal priority; an extract, test, salvage or list job runs them at normal priority. Either way, on a busy machine a job's wall time says nothing about the engine.
- **Missed windows.** When no hold comes within the wait, the step still runs and counts as a missed window. At the end of the run every missed step is measured once more; a second measurement that gets its hold replaces the first. `harness.missed_windows` counts the steps that stayed missed. After 10 missed windows in a row the run stops, as above. `--quick` and `--gate 0` neither measure again nor stop.
- **CPU seconds.** Every timing also records `cpu_s` (user plus kernel CPU of the whole job, one value per repetition) and `cpu_s_median`. They are published for every row in the `cpu_seconds` table whatever the machine was doing. Only the sum is used: on this machine CPU time splits about evenly into user and kernel for any program.
- Sizes, ratios and peak memory need no quiet window and are valid from any run.
- A row compresses, then extracts with the same tool, then compares every file by SHA-256 and checks that every empty folder came back. zstd and xz rows include a Windows `tar` step, because they compress streams, not folders. Compress-Archive rows include PowerShell's start-up; the run file records a no-op `powershell -Command exit` next to them.
- **Repetitions.** Default-thread rows run 3 repetitions and one-thread rows run once; every timing records the number planned for it in `reps`. Outside Compurr's `verify` rows, a default-thread row whose first repetition had a compress or extract step of 30 s or more is not repeated. A timing planned with 3 is the median of 3 and is `noisy` when its spread is above 10 %, when a repetition was not quiet, or when fewer than 3 ran. A timing planned with 1 is `noisy` only when it was not quiet; the full results table marks it `(1 run)`, and it never judges a gate or feeds a stat or chart.
- **The release set.** `--release-set` runs every release corpus with Compurr `verify` at Balanced and Light at default threads and at one thread, Compurr `noverify`, `notyped` and `budget1g` at default threads only, and every other tool setting at default threads and at one thread: 544 rows (1,088 timings), 2,368 timed steps at most and 1,216 if every row the 30 s rule can cut is cut.
- Compurr rows run `purr c --json` and `purr x --json`. Each launch gets its own `COMPURR_TEST` name and stdin set to NUL, and its test key and data folder are deleted afterwards. The `budget1g` variant writes at `--budget 1024` and extracts at the default 256 MiB.
- The idle probe follows CONTRACTS.md 13.1:
  - It waits 90 s, reads counters 0 to 2 through the `Compurr.Test` message, samples for 60 s, then reads them again.
  - An asleep or tray sample is valid only if nothing woke the app. An invalid sample is retried up to 3 times.
  - State `busy` measures the UI process over a job, as PLAN.md 8 defines its budgets. It sets the test key's `Motion` to 1 (always Full), the motion level of the redraw target, whatever Windows' animation setting is. It drops 3 copies of the input at once, which the app collects into one job; copy 2 and copy 3 have 1 and 2 zero bytes added to every file, because the engine stores identical files only once and plain copies would not make the job longer. It samples only while the app's jobs counter is above 0: the sample stops at the first 0, or after 60 s if the job is still running. Redraws a second, CPU, the private-bytes median and the process count all cover that span alone, recorded as `busy_span_s`. A span under 10 s is too short to judge: the sample is invalid, is retried up to 3 times, and its three gates (`busy_redraws`, `ui_cpu_busy`, `ui_memory_busy`) then read `not measured`. So does a busy record without `busy_span_s`.
  - State `after_use` drops one input on the app, waits for the job to end, notes how long the worker process outlived it and the app's private bytes 5 s later, waits 60 s and samples. It covers the finished-job part of "idle memory after use". The file picker, the dialogs and the pill click are driven by the integration run, so that part of the budget, and with it the budget as a whole, stays `not measured` here.
  - A probe of the real app holds the mutex `Local\Compurr.GuiTests` (CONTRACTS.md 11.4) while its window is open, so it never shares the screen with another GUI test.
  - `idle --state ...` replaces only the states it measured.
  - `idle` measures every state it was asked for and stores every record, then exits 1 when a state got no sample in 3 attempts; an invalid sample is still a sample and keeps exit 0.

## Gates

`stats.json` has a `gates` list with exactly one entry for every budget of PLAN.md section 8, in the order of that table (`report.BUDGET_IDS`), and a `route_gates` list for the route gates of section 9.

- Each entry has `id`, `what`, `value`, `target`, `gate`, `result` (`pass`, `fail` or `not measured`), `status` (the same as one token: `pass`, `fail`, `not_measured`), `target_met` (true, false, or null when there is nothing to compare), `higher_is_better`, `needs_quiet` and `note`.
- A missed target with a passed gate is `pass` with `target_met: false`.
- A budget with several measurements (typed corpora, the two extract-memory cases, idle memory after use, the UI process during a job, after a job) has `parts`, each with the same fields. It fails when one part fails and passes only when every part passes.
- `not measured` always comes with a `note` that says why: no row, no idle record, a timing that was not quiet or was planned as one run, a field `purr --json` did not report (`typed_unit_max_ms`, `decode_need_bytes`), or a budget this harness has no probe for (cancel to part file gone, mascot frame time). The note of a speed gate also gives the CPU seconds. A wall time from a busy machine is never used in its place.
- `report` and `report --check` run `report.validate` on what they build; `stats.sample.json` goes through the same check.

## The JPEG set

The JPEG corpus is the CC0 photo set (`photos`, frozen in `photos-cc0.json`) when it was measured. `fetch` asks for its files one at a time, keeps every file that is already here and checked, and waits out the server's whole `Retry-After` before the one retry a refused request gets. While that set is not complete, the pinned NapierOne web JPEG set (`web-jpeg`) is the JPEG corpus, and then the stat label, the chart title, the gate texts and the tables all say "web JPEGs". The chart keeps its contract id `size_photos`. Ids that carry a corpus id follow the run's JPEG set: `typed_speed_photos`, `typed_extract_photos` and `route_jpeg_photos` with the photo set, `typed_speed_web-jpeg`, `typed_extract_web-jpeg` and `route_jpeg_web-jpeg` with the web set. `stats.sample.json` uses the photo set, so it shows the first three.

## Manifests

- `tools.toml`: competitor archives with URL, size and SHA-256, plus the argument templates. Installers (WinRAR, Bandizip) are opened as archives with 7-Zip and never run.
- `corpora.toml`: downloads and corpora, each with a licence line and a recipe.
- `photos-cc0.json`: the frozen list of CC0 Wikimedia Commons photos.
- `sample.py`: made-up results that `report --sample` turns into `results/stats.sample.json`, so the sample always has every id the harness can emit.

A tool that cannot run here without installing it gets a `not_measured` line, never a number.

## Privacy

Paths are stored as `{bin}`, `{corpus}`, `{out}` and `{tools}`. The user profile path, in any spelling, is replaced, and so are the user and computer names as whole words. The machine block holds only cpu, cores, threads, ram_bytes, os and disk; `threads` is the number of logical processors Windows schedules (8 on the project machine), and the machine line of `stats.json` states it. Downloads identify the harness as `benchmark-fetch/1.0` and send nothing else.

## Portable ZIP check

Windows CI builds a fresh kit and uploads `portable-check.json`. Compare
`archive_bytes` across commits only for matching corpus versions. The one-shot
timing includes process startup and verification on a shared runner. Use the
release set above for performance claims.

From a clean release build, run `python tools/portable.py` and pass the exact
output ZIP to `python tools/verify_portable.py PATH --report target/portable-check.json`.
This executes the CLI from the kit. Only test trusted builds. Compare the
recorded ZIP SHA-256 with the artifact selected for release.
