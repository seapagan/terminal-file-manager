# Historical release baselines

Measured on Linux x86-64 with an Intel Core i7-14700K, Rust 1.99.1 and
Debian OpenSSH 10.0p2. The original evaluation measured the `native` and `remote`
matchers at `94f3b1f`, the `gix-ignore` 0.25.0 prototype and the `shared` matcher
delivered in `9ff28b4`. The tables show medians. The table uses listed entry
counts, including the leaf `.gitignore`. The workloads used 27, 139 and 523
rules in total at depths 1, 4 and 8.

For a direct comparison of subsequent shared-engine changes, run the current
harness twice on the same host. First use `--revision e8d56d0` to measure
the accepted pre-review tree, then use the candidate revision. Compare the
two `medians.csv` files and keep their corresponding manifests and raw
samples. Generate both with the same harness. The historical matcher table
used a separate matching loop and measured pattern compilation alone.

| Entries | Engine | Prepare, ms | Match, M paths/s | Peak RSS, MiB |
|---:|---|---:|---:|---:|
| 257 | native | 0.358 | 3.924 | 5.8 |
| 257 | remote | 0.430 | 5.099 | 5.8 |
| 257 | gix | 0.012 | 3.452 | 5.3 |
| 257 | shared | 0.281 | 4.830 | 6.3 |
| 4,097 | native | 0.659 | 1.604 | 6.6 |
| 4,097 | remote | 1.431 | 2.046 | 6.5 |
| 4,097 | gix | 0.019 | 0.653 | 5.6 |
| 4,097 | shared | 1.067 | 1.834 | 6.7 |
| 40,001 | native | 1.990 | 0.624 | 11.1 |
| 40,001 | remote | 2.869 | 0.767 | 10.7 |
| 40,001 | gix | 0.056 | 0.143 | 8.3 |
| 40,001 | shared | 2.449 | 0.732 | 11.3 |

| Entries | Engine | Local list, ms | SFTP list only, ms | Cold SFTP rules, ms | Warm SFTP rules, ms | Local / SFTP peak RSS, MiB |
|---:|---|---:|---:|---:|---:|---:|
| 257 | old local / SSH | 0.9 | 44.2 | 45.6 | 0.1 | 6.5 / 8.0 |
| 257 | gix-ignore | 1.2 | 43.6 | 45.5 | 0.1 | 6.6 / 7.8 |
| 257 | shared | 1.0 | 43.7 | 45.9 | 0.1 | 6.8 / 8.4 |
| 4,097 | old local / SSH | 37.0 | 62.7 | 50.7 | 1.5 | 9.6 / 9.3 |
| 4,097 | gix-ignore | 46.9 | 59.1 | 53.2 | 5.9 | 9.9 / 8.6 |
| 4,097 | shared | 8.1 | 65.3 | 49.5 | 1.3 | 11.1 / 9.3 |
| 40,001 | old local / SSH | 960.4 | 438.8 | 88.7 | 28.9 | 34.7 / 18.5 |
| 40,001 | gix-ignore | 1868.6 | 408.1 | 306.8 | 260.6 | 32.2 / 17.4 |
| 40,001 | shared | 85.3 | 425.0 | 90.9 | 28.2 | 35.1 / 17.9 |
