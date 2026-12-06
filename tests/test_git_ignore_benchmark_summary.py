"""Exercise the retained benchmark's command-line summary."""

import csv
import io
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

from scripts.git_ignore_benchmark_summary import _summarize


def _medians(matcher_samples: int, warm_checksum: str = "0123456789abcdef") -> str:
    with tempfile.TemporaryDirectory() as directory:
        cases = Path(directory) / "cases.csv"
        samples = Path(directory) / "results.csv"
        cases.write_text("256,24,1\n", encoding="utf-8")
        with samples.open("w", newline="", encoding="utf-8") as stream:
            writer = csv.writer(stream)
            prefix = (256, 24, 1)
            checksum = "0123456789abcdef"
            for sample in range(matcher_samples):
                writer.writerow(
                    (*prefix, "match", 257, sample, sample * 2, 7, checksum)
                )
            for sample in range(5):
                writer.writerow((*prefix, "native", sample, 257, sample, 7, checksum))
                for mode in ("cold", "warm"):
                    signature = warm_checksum if mode == "warm" else checksum
                    writer.writerow(
                        (
                            *prefix,
                            "sftp",
                            sample,
                            mode,
                            257,
                            sample,
                            sample * 3,
                            7,
                            signature,
                        )
                    )
        output = io.StringIO()
        with redirect_stdout(output):
            _summarize(cases, samples)
        return output.getvalue()


class BenchmarkSummaryTests(unittest.TestCase):
    """Verify median values and repetition counts."""

    def test_medians_are_grouped_by_workload_and_phase(self) -> None:
        """Use the odd sample counts and group by benchmark phase."""
        medians = {
            (row["run"], row["metric"]): (int(row["samples"]), float(row["median"]))
            for row in csv.DictReader(io.StringIO(_medians(matcher_samples=7)))
        }
        self.assertEqual(len(medians), 7)
        self.assertEqual(medians["match", "paths_per_second"], (7, 6.0))
        self.assertEqual(medians["native", "listing_ms"], (5, 2.0))
        self.assertEqual(medians["sftp-cold", "classification_ms"], (5, 6.0))
        self.assertEqual(medians["sftp-warm", "classification_ms"], (5, 6.0))

    def test_missing_samples_make_the_summary_fail(self) -> None:
        """Reject a benchmark with fewer than the expected repetitions."""
        with self.assertRaisesRegex(ValueError, "match: expected 7 samples, got 6"):
            _medians(matcher_samples=6)

    def test_equal_counts_do_not_mask_different_classifications(self) -> None:
        """Reject a warm SFTP result that disagrees with the same workload."""
        with self.assertRaisesRegex(ValueError, "sftp-warm: classifications differ"):
            _medians(matcher_samples=7, warm_checksum="fedcba9876543210")
