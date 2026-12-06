# Git ignore benchmarks

Use a Linux checkout with the repository's Rust toolchain, Bash, Git, GNU
time, Python 3.10+, `ssh-keygen` and a running Docker Engine.

```sh
bash benchmarks/git-ignore/run.sh
```

The runner builds a release driver from a copy of the working source. It
generates three datasets and uses a disposable Debian OpenSSH container on
loopback. Native and SFTP listings read the same files. The runner records
the revision, worktree status, compiler, container image, server version,
raw samples and `medians.csv` under `.runs/`. Set `TFM_BENCH_OUTPUT` to
retain the data elsewhere. Use `--revision REV` to apply the same harness to
an archived revision with the shared matcher.
Cargo reuses `target/`. The container and disposable private keys are removed
on exit.

Each dataset uses seven matcher runs and five listing runs. The matcher run
prepares rules through the native reader, then times the shared production
classifier over sorted names after one warm-up pass. Cold SFTP classification
clears the session rule cache. Warm classification reuses it. The operating
system's file cache stays enabled. Compare medians from the same harness and
host. See [the recorded baselines](baselines.md) for historical context.

Each `results.csv` row begins with generated entries, generated rules and
nesting depth. The remaining fields depend on the record type.

| Type | Fields |
| --- | --- |
| `match` | Listed entries, rule discovery and preparation in ms, paths per second, ignored hits, checksum |
| `native` | Iteration, listed entries, listing in ms, ignored entries, checksum |
| `sftp` | Iteration, cold or warm, listed entries, listing in ms, classification in ms, ignored entries, checksum |
| `peak_kib` | Whole-client peak RSS for the preceding process |

The checksum covers each raw name in sorted order, its directory flag and its
ignore result. The summary requires identical checksums across samples and
backends for each dataset. Sorting and checksum calculation occur outside the
reported timings.

The benchmark stays out of normal tests and release packages. Compatibility
tests run through the usual Rust suite with Git as the oracle.
