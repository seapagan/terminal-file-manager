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

Each dataset uses seven matcher runs and five listing runs. Cold SFTP
classification clears the session rule cache. Warm classification reuses it.
The operating system's file cache stays enabled. Compare medians with
[the recorded baselines](baselines.md) on the same host.

Each `results.csv` row begins with generated entries, generated rules and
nesting depth. The remaining fields depend on the record type.

| Type | Fields |
| --- | --- |
| `match` | Listed entries, preparation in ms, paths per second, ignored hits |
| `native` | Iteration, listed entries, listing in ms, ignored entries |
| `sftp` | Iteration, cold or warm, listed entries, listing in ms, classification in ms, ignored entries |
| `peak_kib` | Whole-client peak RSS for the preceding process |

The benchmark stays out of normal tests and release packages. Compatibility
tests run through the usual Rust suite with Git as the oracle.
