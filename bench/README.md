# Compurr benchmarks

For results from the Windows download, [compare Balanced, Light and ZIP](EXAMPLES.md). The seven examples include the release itself, Office documents, web JPEGs and files that grow. The script there runs without a Rust build.

The full harness below measures compression, memory use, startup and idle cost on Windows 11. Use Python 3.12 or later with FFmpeg on PATH. Build the [release binaries](../GUIDE.md) first.

## Plan a run

From the repository root, fetch the comparison tools and test data, generate local samples and check the measurement harness. Downloads are verified against SHA-256 hashes.

```powershell
python -I bench/bench.py fetch
python -I bench/bench.py gen
python -I bench/bench.py selftest
python -I bench/bench.py run --release-set --dry-run
```

## Measure and verify

Close other applications and keep the machine idle. The same command resumes an interrupted run if the plan, inputs and binaries match.

```powershell
python -I bench/bench.py run --release-set --bin-dir target/release
python -I bench/bench.py idle --bin-dir target/release
python -I bench/bench.py startup --bin-dir target/release
python -I bench/bench.py report
python -I bench/bench.py report --check
```

Check `bench/results/stats.json` for the run conditions and `provisional_why` before comparing results. Quick runs are always provisional. Keep samples and generated reports local.

[Measurement methods](METHODS.md) · [Optimization notes](OPTIMIZATION.md) · [Compurr](../README.md)
