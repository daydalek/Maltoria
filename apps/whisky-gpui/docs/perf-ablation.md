# Maltoria Performance Evaluation & Ablation Framework

This document describes Maltoria's end-to-end performance evaluation, ablation
attribution, scaling analysis, and CI regression gating framework for the GPUI
library (`apps/whisky-gpui`) and companion Swift benchmarks.

## Architecture Overview

```text
apps/whisky-gpui/src/                  scripts/perf/
├── perf_harness.rs  (PERF_JSON| v1)   ├── perf_eval.py   (Unified CLI)
├── artwork.rs       (artwork)         ├── schema.py      (v1 validation + PERF| fallback)
├── library_layout.rs(layout)          ├── stats.py       (Bootstrap CI, perm/MWU, Cliff's δ, scaling)
├── library_view.rs  (library_view)    ├── runners.py     (Serial cargo test, /usr/bin/time RSS, swiftc)
├── state.rs         (state_cache)     ├── ablation.py    (Paired A/B attribution, trade-offs, compare gate)
├── views/library.rs (virtualization)  ├── report.py      (Markdown scorecard, tables, ASCII bars)
└── upscale/tests.rs (upscale)         └── test_perf_eval.py (unittest suite)
```

Artifacts are written to gitignored `build/perf-results/<run-id>/` (`results.json`,
`raw.log`, and optional `report.md`) so benchmark runs never dirty the git working tree.

## Quick Start

### Via the Unified CLI (`scripts/perf/perf_eval.py`)

```bash
# Full release benchmark + ablation report (recommended for real numbers)
python3 scripts/perf/perf_eval.py run --release --trials 3 --include-e2e --include-swift --report

# Fast dev smoke run (shrinks inner sample counts via MALTORIA_PERF_QUICK=1)
python3 scripts/perf/perf_eval.py run --dev --quick --suite layout

# Run and immediately generate structured ablation JSON + Markdown report
python3 scripts/perf/perf_eval.py ablate --run --release --out build/perf-results/ablation.md \
    --json-out build/perf-results/ablation.json

# Analyze an already-saved results.json
python3 scripts/perf/perf_eval.py ablate build/perf-results/<run-id>/results.json \
    --out build/perf-results/<run-id>/ablation.md

# Save a named baseline and compare a candidate run against it (CI gate)
python3 scripts/perf/perf_eval.py baseline save build/perf-results/<base-id>/results.json --name main-release
python3 scripts/perf/perf_eval.py baseline list
python3 scripts/perf/perf_eval.py baseline show main-release
python3 scripts/perf/perf_eval.py compare main-release build/perf-results/<cand-id>/results.json \
    --threshold-pct 10.0 --alpha 0.05 --out build/perf-results/<cand-id>/diff.md

# Generate full Markdown report including a baseline comparison section
python3 scripts/perf/perf_eval.py report build/perf-results/<cand-id>/results.json \
    --baseline main-release --out build/perf-results/<cand-id>/report.md
```

### Via the Backwards-Compatible Wrapper (`perf-ablation.sh`)

`apps/whisky-gpui/tools/perf-ablation.sh` delegates directly to `scripts/perf/perf_eval.py run --report`
while preserving the legacy flags and positional filter interface:

```bash
apps/whisky-gpui/tools/perf-ablation.sh                  # release, all perf_ suites
apps/whisky-gpui/tools/perf-ablation.sh --dev            # dev profile smoke
apps/whisky-gpui/tools/perf-ablation.sh --dev --quick    # fast dev smoke
apps/whisky-gpui/tools/perf-ablation.sh perf_decode      # substring filter
apps/whisky-gpui/tools/perf-ablation.sh --suite artwork --include-e2e
```

## Benchmark Suites

All heavy Rust performance cases are `#[ignore]`d and executed serially with
`--test-threads=1` so parallel test threads cannot contend on CPU or interleave stdout.
Regular `cargo test --locked --manifest-path apps/whisky-gpui/Cargo.toml` stays fast and
deterministic, running only the correctness and baseline-vs-optimized equivalence tests.

| Suite (`--suite`) | Module / Source | What It Ablates & Measures |
|---|---|---|
| `artwork` | `src/artwork.rs` | ImageIO vs software decode (JPEG/PNG/WebP + blur), fine 13-bucket `EDGES` vs `pow2`/`old7`, cache budget (`96/56/40/24 MiB`) + scroll-back re-decode trade-off, `slot_index` HashMap vs linear scan, 2s TTL `cached_fingerprint` vs `fs::metadata`, two-tier visible-first prefetch queue vs FIFO, decode worker concurrency `1..8` vs `2..=4` clamp, coalesced `pending_notify` vs immediate notify |
| `layout` | `src/library_layout.rs` | Pre-`5901e778` `BTreeMap`/`BTreeSet` reference DP vs `pack` wrapper vs zero-alloc stack bitmask `pack_for_each`; scaling of `shelf`, `classic`, `timeline`, and `staggered` across `n = 24..50,000` |
| `library_view` | `src/library_view.rs` | `merge_bottles` HashSet vs old `BTreeSet`, zero-alloc `contains_lower` search filter vs `.to_lowercase()`, streaming `natural_cmp` vs `Vec<char>` legacy sort, byte-level `parse_ymd` vs `chrono::NaiveDate::parse_from_str`, fused single-pass vs 2-pass tag/studio aggregations and `CachedStatistics::build` scaling |
| `state_cache` | `src/state.rs` | `ViewCache` `Arc` memoisation hits vs uncached recomputation vs alternating single-entry memo thrash across `filtered_arc`, `ordered_arc`, `tag_counts`, `studio_clusters`, `shelf_layout`, and `statistics` |
| `virtualization` | `src/views/library.rs` | `virtual_window` culling & `virtual_scroll_sentinel` sensitivity across overscan (`0.5x..2.0x`) and trigger thresholds (`0.10..0.50`) on steady + fast fling traces, sparse `ambient_active` backdrop vs `O(N)` loop, lazy `game_menu` closure vs eager menu build |
| `upscale` | `src/upscale/tests.rs` | `valid_cached_png` header+IEND seek vs `valid_output` full PNG decode on realistic `>= 64 KiB` PNGs; bounded deduped `MAX_COVER_QUEUE=32` vs unbounded enqueue and `capped_passes` 24M-pixel ceiling |
| `e2e_rss` | `--include-e2e` | Compiles test binary via `cargo test --no-run --message-format=json` and executes targeted workloads directly under `/usr/bin/time -l` (macOS) or `/usr/bin/time -v` (Linux) so peak RSS excludes `cargo`/`rustc`. Optional `--app-binary` hook runs an isolated binary with a temp `HOME`/`XDG_CONFIG_HOME` |
| `swift_console` | `--include-swift` | Compiles `scripts/bench-console-classification.swift` with `swiftc -O` in a temp directory and ablates `current` regex vs `precompiled_regex` vs `direct_prefix` at 10k and 50k lines |

## JSONL Wire Protocol (`schema_version = 1`)

Rust benchmarks emit one compact single-line JSON record prefixed with `PERF_JSON|`
alongside legacy `PERF|<case>|<median_int>|<detail>` lines. When `PERF_JSON|` lines are
present, `schema.py` parses them as the primary source and ignores legacy `PERF|` lines to
prevent double-counting; if only legacy `PERF|` lines exist, it falls back gracefully.

Each `PERF_JSON|` record has 17 top-level fields:

```json
{
  "schema_version": 1,
  "suite": "artwork",
  "case": "decode_jpeg_2048x1536_e512__imageio",
  "ablation_group": "decode_backend_jpeg_2048x1536_e512",
  "variant": "imageio",
  "is_baseline": false,
  "params": {"format": "jpeg", "width": 2048, "height": 1536, "edge": 512},
  "unit": "us",
  "samples": [1120.4, 1105.2, 1134.1],
  "median": 1120.4,
  "mean": 1119.9,
  "stddev": 14.45,
  "p95": 1132.7,
  "p99": 1133.8,
  "min": 1105.2,
  "max": 1134.1,
  "extra": {"decoded_bytes": 1048576}
}
```

- **Allowed `unit` values**: `us`, `ns`, `ms`, `bytes`, `mib`, `ratio`, `covers_per_sec`, `hit_rate`, `count`.
- **Direction semantics**: `covers_per_sec` and `hit_rate` default to higher-is-better; all latency, memory, ratio, and count units default to lower-is-better. Override per record with `extra.higher_is_better`.
- **Group types**: an `ablation_group` containing one `is_baseline: true` record is analyzed as a **paired ablation**; a group with no baseline (e.g. `scaling_*`) is analyzed as a **scaling curve**.
- **Multi-trial pooling**: `--trials N` runs the benchmark `N` times, pools all raw `samples` by `case`, recomputes summary statistics, and records per-trial medians in `extra.trial_medians`.

## Statistical Methodology & CI Regression Gating

All statistics are implemented in pure Python 3 stdlib (`scripts/perf/stats.py`) with
deterministic per-case seeds derived from SHA-256 so results are reproducible:

- **Summary stats**: sample standard deviation (`n - 1` when `n > 1`, `0.0` otherwise) and linear-interpolated percentiles (`idx = p * (n - 1)`).
- **Confidence intervals**: seeded percentile bootstrap (`B = 2000`, 95% CI) on `median(variant) / median(baseline)` and speedup ratio. Zero-baseline deterministic metrics (such as `redecode_count = 0` at 96 MiB) are guarded against division by zero and reported with exact absolute deltas (`abs_delta`).
- **Hypothesis tests & effect size**: seeded two-sided permutation test on difference of medians (with Phipson-Smyth `(exceed + 1) / (n_perm + 1)` calibration), tie-corrected Mann-Whitney U test, and Cliff's delta (`negligible` / `small` / `medium` / `large`).
- **Scaling exponents**: empirical `log(t2 / t1) / log(n2 / n1)` pairwise and OLS log-log slope across `(n, median)` points; curves with exponent `> 1.25` are flagged as super-linear.
- **CI Regression Gate (`compare`)**:
  - Joins baseline and candidate runs 1-to-1 on `case`.
  - When `min(n_base, n_cand) >= 5`, a case is flagged as a confirmed **regression** only if degradation meets `--threshold-pct` (default `10.0%`) **and** `p < alpha` (default `0.05`) **and** the 95% bootstrap CI excludes `1.0` in the worse direction (or a zero-baseline metric becomes significantly non-zero in the worse direction).
  - When `min(n_base, n_cand) < 5`, practical threshold breaches emit a `warning_low_n` instead of a hard failure so low-sample smoke runs do not cause false positives.
  - Exits with code **`2`** when any confirmed regression is present (or **`0`** with `--warn-only`).

## Framework Self-Tests

Run the Python `unittest` suite covering parsing, statistics, ablation attribution,
trade-off extraction, CI regression gating, runner parsers, and Markdown reporting:

```bash
python3 -m unittest discover -s scripts/perf -p 'test_*.py' -v
```
