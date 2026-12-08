#!/usr/bin/env python3
"""Comprehensive unit tests for the Maltoria performance evaluation framework."""

from __future__ import annotations

import contextlib
import io
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

# Ensure `scripts/` is importable whether run via unittest discover or directly.
SCRIPTS_DIR = Path(__file__).resolve().parent.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

from perf import ablation, perf_eval, report, runners, schema, stats  # noqa: E402


def _make_host() -> schema.HostMetadata:
    return schema.HostMetadata(
        timestamp_utc="2026-12-09T02:00:00Z",
        hostname="test-mac.local",
        os_name="Darwin",
        os_release="25.0.0",
        os_version="Darwin Kernel Version 25.0.0",
        arch="arm64",
        cpu_model="Apple M3 Max",
        cpu_count_logical=16,
        cpu_count_physical=16,
        ram_mib=65536.0,
        git_commit="3d418f5d0f6b74087e3b2230626d1d0372eac1b4",
        git_branch="main",
        git_dirty=False,
        rustc_version="rustc 1.88.0",
        cargo_version="cargo 1.88.0",
        swiftc_version="Apple Swift version 6.1",
        python_version="3.15.2",
    )


def _make_record(
    *,
    suite: str = "artwork",
    case: str = "decode__imageio",
    group: str = "decode_backend",
    variant: str = "imageio",
    is_baseline: bool = False,
    params: dict | None = None,
    unit: str = "us",
    samples: list[float] | None = None,
    extra: dict | None = None,
) -> schema.PerfRecord:
    return schema.PerfRecord.from_samples(
        suite=suite,
        case=case,
        ablation_group=group,
        variant=variant,
        is_baseline=is_baseline,
        params=params or {},
        unit=unit,
        samples=samples if samples is not None else [100.0, 102.0, 99.0, 101.0, 100.5, 98.5, 101.5],
        extra=extra or {},
    )


def _make_artifact(records: list[schema.PerfRecord], run_id: str = "run-001") -> schema.RunArtifact:
    return schema.RunArtifact(
        schema_version=schema.CURRENT_SCHEMA_VERSION,
        run_id=run_id,
        profile="release",
        trials=1,
        quick=False,
        suites=sorted({r.suite for r in records}),
        filter=None,
        host=_make_host(),
        records=records,
    )


class TestSchemaAndParsing(unittest.TestCase):
    def test_perf_json_roundtrip_and_legacy_suppression(self):
        rec = _make_record(
            suite="artwork",
            case="decode_jpeg_2048x1536_e512__imageio",
            group="decode_backend_jpeg_2048x1536_e512",
            variant="imageio",
            is_baseline=False,
            params={"format": "jpeg", "width": 2048, "height": 1536, "edge": 512},
            unit="us",
            samples=[1100.0, 1120.0, 1110.0, 1130.0, 1115.0],
            extra={"decoded_bytes": 1048576},
        )
        stdout = "\n".join(
            [
                "running 1 test",
                f"PERF_JSON|{json.dumps(rec.to_dict())}",
                "PERF|decode_jpeg_2048x1536_e512__imageio|1115|decoded_bytes=1048576",
                "test perf_artwork_decode_backend ... ok",
            ]
        )
        parsed, warnings = schema.parse_perf_output(stdout)
        self.assertEqual(warnings, [])
        self.assertEqual(len(parsed), 1)
        self.assertEqual(parsed[0].case, rec.case)
        self.assertEqual(parsed[0].params["edge"], 512)
        self.assertEqual(parsed[0].extra["decoded_bytes"], 1048576)
        self.assertEqual(len(parsed[0].to_dict()), 17)

    def test_legacy_perf_fallback(self):
        stdout = "\n".join(
            [
                "PERF|decode_png_512|420|decoded_bytes=1048576 hit_rate=0.95",
                "PERF|imageio_skip|0|skipped=true reason=linux",
            ]
        )
        parsed, warnings = schema.parse_perf_output(stdout)
        self.assertEqual(len(parsed), 2)
        self.assertTrue(any("fell back" in w for w in warnings))
        self.assertEqual(parsed[0].suite, "artwork")
        self.assertEqual(parsed[0].median, 420.0)
        self.assertEqual(parsed[0].extra["decoded_bytes"], 1048576)
        self.assertTrue(parsed[1].skipped)

    def test_schema_validation_errors(self):
        base = _make_record().to_dict()

        bad_version = dict(base, schema_version=2)
        with self.assertRaises(schema.SchemaError):
            schema.PerfRecord.from_dict(bad_version)

        missing_field = dict(base)
        del missing_field["p99"]
        with self.assertRaises(schema.SchemaError):
            schema.PerfRecord.from_dict(missing_field)

        bad_unit = dict(base, unit="furlongs")
        with self.assertRaises(schema.SchemaError):
            schema.PerfRecord.from_dict(bad_unit)

        empty_non_skipped = dict(base, samples=[])
        with self.assertRaises(schema.SchemaError):
            schema.PerfRecord.from_dict(empty_non_skipped)

        # Skipped record with empty samples is valid.
        skipped_empty = dict(base, samples=[], extra={"skipped": True, "skip_reason": "non-macOS"})
        rec = schema.PerfRecord.from_dict(skipped_empty)
        self.assertTrue(rec.skipped)
        self.assertEqual(rec.skip_reason, "non-macOS")

    def test_direction_defaults_and_override(self):
        r_us = _make_record(unit="us")
        self.assertFalse(r_us.higher_is_better)

        r_cps = _make_record(unit="covers_per_sec")
        self.assertTrue(r_cps.higher_is_better)

        r_hr = _make_record(unit="hit_rate")
        self.assertTrue(r_hr.higher_is_better)

        r_override = _make_record(unit="count", extra={"higher_is_better": True})
        self.assertTrue(r_override.higher_is_better)

    def test_merge_trial_records(self):
        t1 = [_make_record(case="c1", samples=[10.0, 12.0, 11.0], extra={"retained_mib": 40.0})]
        t2 = [_make_record(case="c1", samples=[13.0, 14.0, 15.0], extra={"retained_mib": 42.0})]
        merged = schema.merge_trial_records([t1, t2])
        self.assertEqual(len(merged), 1)
        self.assertEqual(merged[0].samples, [10.0, 12.0, 11.0, 13.0, 14.0, 15.0])
        self.assertAlmostEqual(merged[0].median, 12.5)
        self.assertEqual(merged[0].extra["trials"], 2)
        self.assertEqual(merged[0].extra["trial_medians"], [11.0, 14.0])
        self.assertAlmostEqual(merged[0].extra["retained_mib"], 41.0)

    def test_artifact_save_load(self):
        art = _make_artifact([_make_record()])
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "results.json"
            art.save(p)
            loaded = schema.RunArtifact.load(p)
            self.assertEqual(loaded.run_id, art.run_id)
            self.assertEqual(len(loaded.records), 1)
            self.assertEqual(loaded.records[0].case, art.records[0].case)


class TestStats(unittest.TestCase):
    def test_summary_stats_exactness(self):
        # Even sample count: linear interpolation idx = p * (n - 1)
        s = stats.summary_stats([10.0, 20.0, 30.0, 40.0])
        self.assertAlmostEqual(s["median"], 25.0)
        self.assertAlmostEqual(s["mean"], 25.0)
        # Sample stddev: sqrt(((15^2+5^2+5^2+15^2)/3)) = sqrt(500/3)
        self.assertAlmostEqual(s["stddev"], (500.0 / 3.0) ** 0.5, places=6)
        self.assertAlmostEqual(s["p95"], 10.0 + 0.95 * 3 * 10.0, places=6)
        self.assertAlmostEqual(s["min"], 10.0)
        self.assertAlmostEqual(s["max"], 40.0)

        s1 = stats.summary_stats([42.0])
        self.assertEqual(s1["stddev"], 0.0)
        self.assertEqual(s1["median"], 42.0)

        s0 = stats.summary_stats([])
        self.assertEqual(s0["median"], 0.0)

    def test_bootstrap_ci_determinism_and_zero_baseline(self):
        base = [100.0, 102.0, 98.0, 101.0, 99.0, 100.5, 101.5]
        var = [50.0, 51.0, 49.0, 50.5, 49.5, 50.2, 49.8]
        r1 = stats.bootstrap_median_ratio_ci(base, var, n_boot=500, seed=123)
        r2 = stats.bootstrap_median_ratio_ci(base, var, n_boot=500, seed=123)
        self.assertEqual(r1, r2)
        self.assertAlmostEqual(r1["ratio"], 0.5, places=2)
        self.assertLess(r1["ci_high"], 0.55)
        self.assertGreater(r1["speedup_ci_low"], 1.9)

        # Zero baseline must never divide by zero.
        zero_res = stats.bootstrap_median_ratio_ci([0.0, 0.0, 0.0, 0.0, 0.0], [5.0, 5.0, 5.0, 5.0, 5.0], n_boot=200)
        self.assertIsNone(zero_res["ratio"])
        self.assertIsNone(zero_res["ci_low"])
        self.assertIsNone(zero_res["ci_high"])

        # Single-sample constant
        single = stats.bootstrap_median_ratio_ci([10.0], [5.0])
        self.assertAlmostEqual(single["ratio"], 0.5)
        self.assertAlmostEqual(single["speedup_ci_low"], 2.0)

    def test_permutation_mann_whitney_and_cliffs_delta(self):
        a = [100.0, 101.0, 99.0, 100.5, 99.5, 102.0, 98.0]
        b = [50.0, 51.0, 49.0, 50.5, 49.5, 52.0, 48.0]

        p_sep = stats.permutation_test_rank_sum(a, b, n_perm=1000, seed=7)
        self.assertLess(p_sep, 0.01)

        p_same = stats.permutation_test_rank_sum(a, a, n_perm=500, seed=7)
        self.assertEqual(p_same, 1.0)

        # Deterministic constant separation (e.g. 0 vs 12 re-decodes) must still detect difference.
        p_const_sep = stats.permutation_test_rank_sum([0.0] * 5, [12.0] * 5, n_perm=1000, seed=7)
        self.assertLess(p_const_sep, 0.02)

        # Single extreme outlier must not trigger false significance in rank-sum permutation.
        p_outlier = stats.permutation_test_rank_sum([100.0] * 5, [100.0, 100.0, 100.0, 100.0, 99999.0], n_perm=500, seed=7)
        self.assertGreater(p_outlier, 0.1)

        mw_sep = stats.mann_whitney_u(a, b)
        self.assertEqual(mw_sep["u"], 0.0)
        self.assertLess(mw_sep["p_value"], 0.01)

        # Constant identical arrays -> zero variance, p = 1.0, no ZeroDivisionError.
        mw_const = stats.mann_whitney_u([5.0, 5.0, 5.0], [5.0, 5.0, 5.0])
        self.assertEqual(mw_const["p_value"], 1.0)

        cd_sep = stats.cliffs_delta(a, b)
        self.assertEqual(cd_sep["delta"], -1.0)
        self.assertEqual(cd_sep["magnitude"], "large")

        cd_same = stats.cliffs_delta([5.0, 5.0], [5.0, 5.0])
        self.assertEqual(cd_same["delta"], 0.0)
        self.assertEqual(cd_same["magnitude"], "negligible")

    def test_empirical_scaling_exponent(self):
        linear = stats.empirical_scaling_exponent([(100, 10.0), (500, 50.0), (2000, 200.0), (10000, 1000.0)])
        self.assertAlmostEqual(linear["ols_exponent"], 1.0, places=4)
        self.assertFalse(linear["superlinear"])

        quad = stats.empirical_scaling_exponent([(100, 1.0), (200, 4.0), (400, 16.0), (800, 64.0)])
        self.assertAlmostEqual(quad["ols_exponent"], 2.0, places=4)
        self.assertTrue(quad["superlinear"])


class TestAblationAndCompare(unittest.TestCase):
    def _sample_full_records(self) -> list[schema.PerfRecord]:
        return [
            # Paired lower-is-better (artwork decode backend)
            _make_record(
                suite="artwork",
                case="decode_jpeg_2048x1536_e512__software",
                group="decode_backend_jpeg_2048x1536_e512",
                variant="software",
                is_baseline=True,
                params={"format": "jpeg", "width": 2048, "height": 1536, "edge": 512},
                unit="us",
                samples=[4000.0, 4050.0, 3980.0, 4020.0, 4010.0, 3990.0, 4030.0],
            ),
            _make_record(
                suite="artwork",
                case="decode_jpeg_2048x1536_e512__imageio",
                group="decode_backend_jpeg_2048x1536_e512",
                variant="imageio",
                is_baseline=False,
                params={"format": "jpeg", "width": 2048, "height": 1536, "edge": 512},
                unit="us",
                samples=[1000.0, 1010.0, 990.0, 1005.0, 995.0, 1002.0, 998.0],
                extra={"decoded_bytes": 1048576},
            ),
            # Zero-baseline deterministic cache scrollback trade-off
            _make_record(
                suite="artwork",
                case="eviction_scrollback__96MiB",
                group="eviction_scrollback_redecode",
                variant="96MiB",
                is_baseline=True,
                unit="count",
                samples=[0.0, 0.0, 0.0, 0.0, 0.0],
                extra={"retained_mib": 96.0, "redecode_count": 0, "redecode_ms": 0.0, "hit_rate": 1.0},
            ),
            _make_record(
                suite="artwork",
                case="eviction_scrollback__40MiB",
                group="eviction_scrollback_redecode",
                variant="40MiB",
                is_baseline=False,
                unit="count",
                samples=[48.0, 48.0, 48.0, 48.0, 48.0],
                extra={"retained_mib": 40.0, "redecode_count": 48, "redecode_ms": 48.5, "hit_rate": 0.76},
            ),
            # Decode concurrency trade-off (higher_is_better via covers_per_sec)
            _make_record(
                suite="artwork",
                case="decode_parallel__workers_2",
                group="decode_parallelism_jpeg",
                variant="workers_2",
                is_baseline=True,
                params={"workers": 2},
                unit="covers_per_sec",
                samples=[100.0, 102.0, 98.0, 101.0, 99.0],
                extra={"covers_per_sec": 100.0, "prod_concurrency": 4},
            ),
            _make_record(
                suite="artwork",
                case="decode_parallel__workers_6",
                group="decode_parallelism_jpeg",
                variant="workers_6",
                is_baseline=False,
                params={"workers": 6},
                unit="covers_per_sec",
                samples=[240.0, 245.0, 238.0, 242.0, 241.0],
                extra={"covers_per_sec": 241.0, "prod_concurrency": 4},
            ),
            # State cache memo vs single-entry thrash
            _make_record(
                suite="state_cache",
                case="view_cache_shelf_2000__uncached",
                group="view_cache_memo_shelf_2000",
                variant="uncached_recompute",
                is_baseline=True,
                unit="us",
                samples=[500.0, 505.0, 495.0, 502.0, 498.0],
            ),
            _make_record(
                suite="state_cache",
                case="view_cache_shelf_2000__cache_hit_arc",
                group="view_cache_memo_shelf_2000",
                variant="cache_hit_arc",
                is_baseline=False,
                unit="us",
                samples=[1.0, 1.1, 0.9, 1.0, 1.0],
            ),
            _make_record(
                suite="state_cache",
                case="view_cache_shelf_2000__single_entry_thrash",
                group="view_cache_memo_shelf_2000",
                variant="single_entry_thrash",
                is_baseline=False,
                unit="us",
                samples=[520.0, 525.0, 515.0, 522.0, 518.0],
            ),
            # Virtualization overscan trade-off
            _make_record(
                suite="virtualization",
                case="virtual_window_2000__unculled",
                group="virtual_window_shelf_2000",
                variant="unculled",
                is_baseline=True,
                unit="us",
                samples=[900.0, 910.0, 895.0, 905.0, 900.0],
                extra={"avg_rendered_cards": 2000.0, "cull_ratio": 0.0, "sentinel_repaints": 0, "blank_frames": 0},
            ),
            _make_record(
                suite="virtualization",
                case="virtual_window_2000__overscan_0.5x_trig_0.20",
                group="virtual_window_shelf_2000",
                variant="overscan_0.5x_trig_0.20",
                is_baseline=False,
                unit="us",
                samples=[120.0, 122.0, 118.0, 121.0, 119.0],
                extra={"avg_rendered_cards": 48.0, "cull_ratio": 0.976, "sentinel_repaints": 12, "blank_frames": 2},
            ),
            # Scaling curve (super-linear to trigger alert)
            _make_record(
                suite="layout",
                case="scaling_layout_staggered__n100",
                group="scaling_layout_staggered",
                variant="n100",
                is_baseline=False,
                params={"n": 100},
                unit="us",
                samples=[10.0, 10.5, 9.5, 10.2, 9.8],
            ),
            _make_record(
                suite="layout",
                case="scaling_layout_staggered__n500",
                group="scaling_layout_staggered",
                variant="n500",
                is_baseline=False,
                params={"n": 500},
                unit="us",
                samples=[120.0, 122.0, 118.0, 121.0, 119.0],
            ),
            _make_record(
                suite="layout",
                case="scaling_layout_staggered__n2000",
                group="scaling_layout_staggered",
                variant="n2000",
                is_baseline=False,
                params={"n": 2000},
                unit="us",
                samples=[1100.0, 1110.0, 1090.0, 1105.0, 1095.0],
            ),
            # E2E RSS
            _make_record(
                suite="e2e_rss",
                case="e2e_rss_decode_backend",
                group="e2e_rss_decode_backend",
                variant="release",
                is_baseline=False,
                params={"workload": "decode_backend"},
                unit="mib",
                samples=[64.5, 65.0, 64.8],
                extra={"wall_ms": 420.5, "peak_footprint_mib": 58.2},
            ),
        ]

    def test_analyze_ablation_and_tradeoffs(self):
        records = self._sample_full_records()
        res = ablation.analyze_ablation(records, seed=42, n_boot=300, n_perm=300)

        self.assertEqual(res["summary"]["total_records"], len(records))
        self.assertEqual(res["summary"]["e2e_rss_count"], 1)
        self.assertEqual(res["summary"]["superlinear_alert_count"], 1)

        # Decode backend speedup ~4x
        dec = next(e for e in res["paired_ablations"] if e["variant_case"] == "decode_jpeg_2048x1536_e512__imageio")
        self.assertAlmostEqual(dec["speedup"], 4.0, places=1)
        self.assertTrue(dec["significant"])
        self.assertEqual(dec["status"], "faster")

        # Zero-baseline scrollback handled cleanly
        ev = next(e for e in res["paired_ablations"] if e["variant_case"] == "eviction_scrollback__40MiB")
        self.assertIsNone(ev["ratio"])
        self.assertIsNone(ev["speedup"])
        self.assertEqual(ev["abs_delta"], 48.0)
        self.assertEqual(ev["status"], "slower")

        # Higher-is-better concurrency speedup ~2.41x
        conc = next(e for e in res["paired_ablations"] if e["variant_case"] == "decode_parallel__workers_6")
        self.assertAlmostEqual(conc["speedup"], 2.41, places=1)
        self.assertEqual(conc["status"], "faster")

        # All 4 trade-off sections populated
        for key in (
            "cache_budget_scrollback",
            "virtual_window_overscan",
            "decode_concurrency",
            "single_entry_memo_thrash",
        ):
            self.assertIn(key, res["tradeoffs"])
            self.assertTrue(res["tradeoffs"][key]["notes"], f"expected notes for {key}")

    def test_compare_runs_gating(self):
        base_recs = [
            _make_record(case="case_reg", unit="us", samples=[100.0, 101.0, 99.0, 100.5, 99.5, 100.2, 99.8]),
            _make_record(case="case_imp", unit="us", samples=[200.0, 202.0, 198.0, 201.0, 199.0, 200.5, 199.5]),
            _make_record(case="case_noisy", unit="us", samples=[100.0, 150.0, 70.0, 130.0, 80.0, 120.0, 90.0]),
            _make_record(case="case_low_n", unit="us", samples=[100.0, 101.0, 99.0]),
            _make_record(case="case_cps_reg", unit="covers_per_sec", samples=[200.0, 202.0, 198.0, 201.0, 199.0]),
            _make_record(case="case_zero_reg", unit="count", samples=[0.0, 0.0, 0.0, 0.0, 0.0]),
            _make_record(case="case_removed", unit="us", samples=[50.0] * 5),
        ]
        cand_recs = [
            _make_record(case="case_reg", unit="us", samples=[130.0, 131.0, 129.0, 130.5, 129.5, 130.2, 129.8]),
            _make_record(case="case_imp", unit="us", samples=[120.0, 121.0, 119.0, 120.5, 119.5, 120.2, 119.8]),
            _make_record(case="case_noisy", unit="us", samples=[112.0, 160.0, 65.0, 140.0, 75.0, 125.0, 85.0]),
            _make_record(case="case_low_n", unit="us", samples=[150.0, 151.0, 149.0]),
            _make_record(case="case_cps_reg", unit="covers_per_sec", samples=[140.0, 142.0, 138.0, 141.0, 139.0]),
            _make_record(case="case_zero_reg", unit="count", samples=[12.0, 12.0, 12.0, 12.0, 12.0]),
            _make_record(case="case_added", unit="us", samples=[50.0] * 5),
        ]
        diff = ablation.compare_runs(
            _make_artifact(base_recs, "base"),
            _make_artifact(cand_recs, "cand"),
            threshold_pct=10.0,
            alpha=0.05,
            seed=42,
            n_boot=500,
            n_perm=500,
        )
        self.assertTrue(diff["has_regression"])
        by_case = {c["case"]: c for c in diff["comparisons"]}
        self.assertEqual(by_case["case_reg"]["status"], "regression")
        self.assertEqual(by_case["case_cps_reg"]["status"], "regression")
        self.assertEqual(by_case["case_zero_reg"]["status"], "regression")
        self.assertEqual(by_case["case_imp"]["status"], "improvement")
        self.assertEqual(by_case["case_noisy"]["status"], "unchanged")
        self.assertEqual(by_case["case_low_n"]["status"], "warning_low_n")
        self.assertEqual(diff["added_cases"], ["case_added"])
        self.assertEqual(diff["removed_cases"], ["case_removed"])


class TestRunners(unittest.TestCase):
    def test_cargo_command_always_serial(self):
        cmd = runners.build_cargo_perf_command(release=True, suites=["virtualization"])
        self.assertIn("--locked", cmd)
        self.assertIn("--release", cmd)
        self.assertIn("--ignored", cmd)
        self.assertIn("--nocapture", cmd)
        self.assertIn("--test-threads=1", cmd)
        self.assertIn("perf_virtual_", cmd)
        self.assertIn("perf_ambient_", cmd)
        self.assertIn("perf_lazy_", cmd)

        cmd_dev = runners.build_cargo_perf_command(release=False, filter_substr="perf_decode")
        self.assertNotIn("--release", cmd_dev)
        self.assertIn("perf_decode", cmd_dev)
        self.assertIn("--test-threads=1", cmd_dev)

    def test_parse_time_output_macos_and_linux(self):
        macos_stderr = """
        1.25 real         0.90 user         0.12 sys
            67108864  maximum resident set size
            52428800  peak memory footprint
        """
        mac = runners.parse_time_output(macos_stderr, os_name="Darwin")
        self.assertEqual(mac["max_rss_bytes"], 67108864)
        self.assertAlmostEqual(mac["max_rss_mib"], 64.0)
        self.assertAlmostEqual(mac["peak_footprint_mib"], 50.0)
        self.assertAlmostEqual(mac["wall_ms"], 1250.0)

        linux_stderr = """
        Elapsed (wall clock) time (h:mm:ss or m:ss): 0:02.35
        Maximum resident set size (kbytes): 32768
        """
        lin = runners.parse_time_output(linux_stderr, os_name="Linux")
        self.assertEqual(lin["max_rss_bytes"], 32768 * 1024)
        self.assertAlmostEqual(lin["max_rss_mib"], 32.0)
        self.assertAlmostEqual(lin["wall_ms"], 2350.0)

    def test_extract_test_executable_from_cargo_json(self):
        cargo_json = "\n".join(
            [
                json.dumps({"reason": "compiler-artifact", "target": {"name": "dep", "kind": ["lib"]}, "profile": {"test": False}, "executable": None}),
                json.dumps(
                    {
                        "reason": "compiler-artifact",
                        "target": {"name": "whisky-gpui", "kind": ["bin"]},
                        "profile": {"test": True},
                        "executable": "/tmp/target/release/deps/whisky_gpui-abc123",
                    }
                ),
            ]
        )
        exe = runners.extract_test_executable_from_cargo_json(cargo_json)
        self.assertEqual(exe, Path("/tmp/target/release/deps/whisky_gpui-abc123"))

    def test_parse_swift_console_output(self):
        sample = """
lines=10000 bytes=350000 mode=current median_ms=18.42
lines=10000 bytes=350000 mode=precompiled_regex median_ms=6.11
lines=10000 bytes=350000 mode=direct_prefix median_ms=1.05
checksum=60000
"""
        rows = runners.parse_swift_console_output(sample)
        self.assertEqual(len(rows), 3)
        self.assertEqual(rows[2]["mode"], "direct_prefix")
        self.assertAlmostEqual(rows[2]["median_ms"], 1.05)

    def test_mocked_rust_e2e_and_swift_runners(self):
        rec = _make_record(suite="layout", case="pack__fast", group="pack_dp", variant="fast", samples=[10.0, 11.0, 9.0])
        seen_envs: list[dict] = []

        def fake_rust_runner(cmd, **kwargs):
            seen_envs.append(kwargs.get("env", {}))
            self.assertIn("--test-threads=1", cmd)
            return subprocess.CompletedProcess(cmd, 0, stdout=f"PERF_JSON|{json.dumps(rec.to_dict())}\n", stderr="")

        recs, raw_log, warnings = runners.run_rust_perf(
            release=False,
            suites=["layout"],
            trials=2,
            quick=True,
            runner=fake_rust_runner,
        )
        self.assertEqual(warnings, [])
        self.assertEqual(len(recs), 1)
        self.assertEqual(len(recs[0].samples), 6)
        self.assertEqual(seen_envs[0].get("MALTORIA_PERF_QUICK"), "1")
        self.assertIn("rust trial 2/2", raw_log)

        def fake_e2e_runner(cmd, **kwargs):
            if "--message-format=json" in cmd:
                payload = json.dumps(
                    {
                        "reason": "compiler-artifact",
                        "target": {"name": "whisky-gpui", "kind": ["bin"]},
                        "profile": {"test": True},
                        "executable": "/tmp/whisky_gpui_test",
                    }
                )
                return subprocess.CompletedProcess(cmd, 0, stdout=payload + "\n", stderr="")
            self.assertEqual(cmd[0], "/usr/bin/time")
            return subprocess.CompletedProcess(
                cmd,
                0,
                stdout="",
                stderr="        0.50 real\n  52428800  maximum resident set size\n  41943040  peak memory footprint\n",
            )

        e2e_recs, _, e2e_warn = runners.run_e2e_rss(
            release=True,
            trials=2,
            workloads=(("layout_scaling", "perf_layout_scaling"),),
            app_binary=Path("/tmp/fake-whisky-gpui"),
            runner=fake_e2e_runner,
            os_name="Darwin",
        )
        self.assertEqual(e2e_warn, [])
        self.assertEqual(len(e2e_recs), 2)
        self.assertAlmostEqual(e2e_recs[0].median, 50.0)
        self.assertEqual(e2e_recs[1].case, "e2e_rss_app_binary")

        def fake_swift_runner(cmd, **kwargs):
            if cmd[0] == "swiftc":
                return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")
            return subprocess.CompletedProcess(
                cmd,
                0,
                stdout="lines=10000 bytes=350000 mode=current median_ms=10.00\nlines=10000 bytes=350000 mode=direct_prefix median_ms=1.00\n",
                stderr="",
            )

        sw_recs, _, sw_warn = runners.run_swift_console_bench(trials=2, runner=fake_swift_runner)
        self.assertEqual(sw_warn, [])
        self.assertEqual(len(sw_recs), 2)
        self.assertTrue(sw_recs[0].is_baseline)
        self.assertFalse(sw_recs[1].is_baseline)
        self.assertEqual(sw_recs[0].ablation_group, "console_classify_n10000")


class TestReportAndCLI(unittest.TestCase):
    def test_full_markdown_report_sections(self):
        helper = TestAblationAndCompare()
        records = helper._sample_full_records()
        art = _make_artifact(records, "20261209-release")
        summary = ablation.analyze_ablation(records, seed=42, n_boot=200, n_perm=200)
        diff = ablation.compare_runs(art, art, seed=42, n_boot=200, n_perm=200)

        md = report.render_full_report(art, summary, comparison=diff)
        for required_heading in (
            "## Executive Scorecard",
            "## Ablation Attribution by Subsystem",
            "## Trade-off Analyses",
            "### Cache Budget vs Scroll-back Re-decode Cost",
            "### Virtual-Window Overscan & Sentinel Repaints",
            "### Decode Concurrency Scaling vs Production Clamp",
            "### Single-Entry Memoisation Thrash",
            "## Scaling Curves & Empirical Exponents",
            "## End-to-End Binary Peak RSS & Wall Clock",
            "# Maltoria Performance Comparison Report",
            "## Methodology & Host Environment",
            "```text",
        ):
            self.assertIn(required_heading, md)

    def test_cli_end_to_end_subcommands(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            baselines_dir = tmp_path / "baselines"

            base_recs = [
                _make_record(
                    case="decode__software",
                    group="decode_backend",
                    variant="software",
                    is_baseline=True,
                    samples=[200.0, 202.0, 198.0, 201.0, 199.0, 200.5, 199.5],
                ),
                _make_record(
                    case="decode__imageio",
                    group="decode_backend",
                    variant="imageio",
                    is_baseline=False,
                    samples=[50.0, 51.0, 49.0, 50.5, 49.5, 50.2, 49.8],
                ),
            ]
            cand_reg_recs = [
                base_recs[0],
                _make_record(
                    case="decode__imageio",
                    group="decode_backend",
                    variant="imageio",
                    is_baseline=False,
                    samples=[80.0, 81.0, 79.0, 80.5, 79.5, 80.2, 79.8],
                ),
            ]
            base_path = tmp_path / "base.json"
            cand_path = tmp_path / "cand.json"
            _make_artifact(base_recs, "base-run").save(base_path)
            _make_artifact(cand_reg_recs, "cand-run").save(cand_path)

            # baseline save / list / show
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                rc = perf_eval.main(
                    ["baseline", "--baselines-dir", str(baselines_dir), "save", str(base_path), "--name", "main-rel"]
                )
            self.assertEqual(rc, 0)
            self.assertTrue((baselines_dir / "main-rel.json").exists())

            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                rc = perf_eval.main(["baseline", "--baselines-dir", str(baselines_dir), "list"])
            self.assertEqual(rc, 0)
            self.assertIn("main-rel", buf.getvalue())

            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                rc = perf_eval.main(["baseline", "--baselines-dir", str(baselines_dir), "show", "main-rel"])
            self.assertEqual(rc, 0)
            self.assertEqual(json.loads(buf.getvalue())["run_id"], "base-run")

            # ablate
            abl_md = tmp_path / "ablation.md"
            abl_json = tmp_path / "ablation.json"
            rc = perf_eval.main(
                ["ablate", str(base_path), "--n-boot", "200", "--n-perm", "200", "--out", str(abl_md), "--json-out", str(abl_json)]
            )
            self.assertEqual(rc, 0)
            self.assertTrue(abl_md.exists())
            self.assertTrue(abl_json.exists())

            # compare: regression exits 2 (resolving named baseline!)
            diff_md = tmp_path / "diff.md"
            diff_json = tmp_path / "diff.json"
            rc = perf_eval.main(
                [
                    "compare",
                    "main-rel",
                    str(cand_path),
                    "--baselines-dir",
                    str(baselines_dir),
                    "--n-boot",
                    "200",
                    "--n-perm",
                    "200",
                    "--out",
                    str(diff_md),
                    "--json-out",
                    str(diff_json),
                ]
            )
            self.assertEqual(rc, 2)
            self.assertTrue(json.loads(diff_json.read_text(encoding="utf-8"))["has_regression"])

            # compare with --warn-only exits 0
            rc = perf_eval.main(
                [
                    "compare",
                    str(base_path),
                    str(cand_path),
                    "--n-boot",
                    "200",
                    "--n-perm",
                    "200",
                    "--warn-only",
                    "--out",
                    str(diff_md),
                ]
            )
            self.assertEqual(rc, 0)

            # report with --baseline
            rep_md = tmp_path / "report.md"
            rc = perf_eval.main(
                [
                    "report",
                    str(cand_path),
                    "--baseline",
                    "main-rel",
                    "--baselines-dir",
                    str(baselines_dir),
                    "--n-boot",
                    "200",
                    "--n-perm",
                    "200",
                    "--out",
                    str(rep_md),
                ]
            )
            self.assertEqual(rc, 0)
            self.assertIn("FAIL (regressions detected)", rep_md.read_text(encoding="utf-8"))

            # mocked run subcommand
            out_dir = tmp_path / "perf-out"
            with mock.patch.object(
                perf_eval.runners,
                "run_rust_perf",
                return_value=(base_recs, "PERF_JSON|mock\n", []),
            ), mock.patch.object(
                perf_eval.runners,
                "collect_host_metadata",
                return_value=_make_host(),
            ):
                rc = perf_eval.main(
                    ["run", "--dev", "--quick", "--out-dir", str(out_dir), "--run-id", "mock-run", "--report"]
                )
            self.assertEqual(rc, 0)
            self.assertTrue((out_dir / "mock-run" / "results.json").exists())
            self.assertTrue((out_dir / "mock-run" / "raw.log").exists())
            self.assertTrue((out_dir / "mock-run" / "report.md").exists())


if __name__ == "__main__":
    unittest.main()
