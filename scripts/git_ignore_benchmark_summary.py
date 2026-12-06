"""Summarise a complete run, retaining the raw samples separately."""

import csv
import re
import sys
from collections import defaultdict
from pathlib import Path
from statistics import median

SCHEMA = {
    "match": (7, (5, 6), ("prepare_ms", "paths_per_second")),
    "native": (5, (6,), ("listing_ms",)),
    "sftp-cold": (5, (7, 8), ("listing_ms", "classification_ms")),
    "sftp-warm": (5, (7, 8), ("listing_ms", "classification_ms")),
}


def _read_samples(results: Path) -> dict[tuple[str, ...], list[list[str]]]:
    samples: dict[tuple[str, ...], list[list[str]]] = defaultdict(list)
    with results.open(newline="") as stream:
        for row in csv.reader(stream):
            kind = f"sftp-{row[5]}" if row[3] == "sftp" else row[3]
            if kind != "peak_kib":
                key = (*row[:3], kind)
                samples[key].append(row)
    return samples


def _check_classifications(
    rows: list[list[str]], width: int, label: str, expected: str | None
) -> str:
    checksum = rows[0][-1] if expected is None else expected
    for row in rows:
        if len(row) != width or not re.fullmatch("[0-9a-f]{16}", row[-1]):
            message = f"{label}: invalid classification checksum"
            raise ValueError(message)
        if row[-1] != checksum:
            message = (
                f"{label}: classifications differ for checksum {row[-1]} "
                f"(expected {checksum})"
            )
            raise ValueError(message)
    return checksum


def _summarize(cases: Path, results: Path) -> None:
    with cases.open(newline="") as stream:
        expected = [tuple(row[:3]) for row in csv.reader(stream)]
    samples = _read_samples(results)
    writer = csv.writer(sys.stdout)
    writer.writerow(("entries", "rules", "depth", "run", "metric", "samples", "median"))
    for case in expected:
        checksum = None
        for kind, (count, columns, names) in SCHEMA.items():
            rows = samples.pop((*case, kind), [])
            if len(rows) != count:
                message = f"{case} {kind}: expected {count} samples, got {len(rows)}"
                raise ValueError(message)
            checksum = _check_classifications(
                rows, columns[-1] + 3, f"{case} {kind}", checksum
            )
            for column, name in zip(columns, names, strict=True):
                value = median(float(row[column]) for row in rows)
                writer.writerow((*case, kind, name, count, f"{value:.6f}"))
    if samples:
        message = f"unexpected cases or sample types: {list(samples)}"
        raise ValueError(message)


if __name__ == "__main__":
    _summarize(Path(sys.argv[1]), Path(sys.argv[2]))
