"""Ablation aggregation, trade-off analysis, scaling estimation, and baseline comparison.

Implements:
- Paired ablation attribution (baseline vs variants) with bootstrap 95% CIs,
  permutation p-values, Mann-Whitney U p-values, and Cliff's delta effect sizes
- Zero-baseline and low-n safe arithmetic
- Scaling curve empirical exponent estimation (`> 1.25` flagged super-linear)
- Architectural trade-off extraction (cache budget vs scroll-back re-decode,
  virtual-window overscan vs repaints/blanks, decode concurrency scaling,
  single-entry memo thrash)
- CI-ready baseline vs candidate regression gating
"""

from __future__ import annotations

import hashlib
import re
from collections import defaultdict
from typing import Any, Sequence

from . import stats
from .schema import PerfRecord, RunArtifact

TRACKED_EXTRA_METRICS = (
    "decoded_bytes",
    "retained_mib",
    "peak_retained_mib",
    "evicted",
    "evictions",
    "redecode_count",
    "redecode_ms",
    "hit_rate",
    "visible_flicker_evictions",
    "avg_rendered_cards",
    "max_rendered_cards",
    "cull_ratio",
    "sentinel_repaints",
    "blank_frames",
    "covers_per_sec",
    "ns_per_item",
    "rss_mib",
    "wall_ms",
    "stale_pruned",
    "visible_wait_jobs",
    "prod_concurrency",
)

SCALING_PARAM_KEYS = ("n", "count", "items", "cards", "games", "lines", "entries", "size", "workers")
_NUMBER_IN_STR_RE = re.compile(r"(\d+(?:\.\d+)?)")


def _derive_seed(base_seed: int, *tokens: str) -> int:
    h = hashlib.sha256()
    h.update(str(base_seed).encode("utf-8"))
    for tok in tokens:
        h.update(b"\x00")
        h.update(tok.encode("utf-8"))
    return int.from_bytes(h.digest()[:8], "big")


def _safe_ratio(num: float, den: float) -> float | None:
    if den == 0.0:
        return None
    return num / den


def _safe_pct_delta(base: float, var: float) -> float | None:
    if base == 0.0:
        return None
    return ((var - base) / base) * 100.0


def _compute_direction_metrics(
    base_median: float,
    var_median: float,
    *,
    higher_is_better: bool,
) -> dict[str, float | None]:
    abs_delta = var_median - base_median
    ratio = _safe_ratio(var_median, base_median)
    pct_delta = _safe_pct_delta(base_median, var_median)
    if base_median == 0.0 or var_median == 0.0:
        speedup = None
    elif higher_is_better:
        speedup = var_median / base_median
    else:
        speedup = base_median / var_median
    if higher_is_better:
        improvement_pct = pct_delta
    else:
        improvement_pct = (-pct_delta) if pct_delta is not None else None
    return {
        "abs_delta": abs_delta,
        "ratio": ratio,
        "pct_delta": pct_delta,
        "speedup": speedup,
        "improvement_pct": improvement_pct,
    }


def _extract_extra_deltas(base: PerfRecord, var: PerfRecord) -> dict[str, dict[str, float | None]]:
    deltas: dict[str, dict[str, float | None]] = {}
    for key in TRACKED_EXTRA_METRICS:
        b_val = base.extra.get(key)
        v_val = var.extra.get(key)
        if (
            isinstance(b_val, (int, float))
            and not isinstance(b_val, bool)
            and isinstance(v_val, (int, float))
            and not isinstance(v_val, bool)
        ):
            bf = float(b_val)
            vf = float(v_val)
            deltas[key] = {
                "baseline": bf,
                "variant": vf,
                "abs_delta": vf - bf,
                "pct_delta": _safe_pct_delta(bf, vf),
            }
    return deltas


def _extract_scaling_n(rec: PerfRecord) -> float | None:
    for key in SCALING_PARAM_KEYS:
        val = rec.params.get(key)
        if isinstance(val, (int, float)) and not isinstance(val, bool) and val > 0:
            return float(val)
    m = _NUMBER_IN_STR_RE.search(rec.variant)
    if m:
        val = float(m.group(1))
        if val > 0:
            return val
    return None


def _derive_ns_per_item(rec: PerfRecord, n: float | None) -> float | None:
    explicit = rec.extra.get("ns_per_item")
    if isinstance(explicit, (int, float)) and not isinstance(explicit, bool):
        return float(explicit)
    if n is None or n <= 0:
        return None
    if rec.unit == "ns":
        return rec.median / n
    if rec.unit == "us":
        return (rec.median * 1_000.0) / n
    if rec.unit == "ms":
        return (rec.median * 1_000_000.0) / n
    return None


def _build_tradeoffs(records: Sequence[PerfRecord], paired: Sequence[dict[str, Any]]) -> dict[str, Any]:
    """Extract the four domain trade-off analyses from the contract."""
    tradeoffs: dict[str, Any] = {}

    # 1. Cache budget vs scroll-back re-decode cost
    budget_recs = [
        r
        for r in records
        if not r.skipped
        and r.suite == "artwork"
        and any(k in r.ablation_group.lower() or k in r.case.lower() for k in ("eviction", "scrollback", "cache_budget"))
    ]
    if budget_recs:
        by_group: dict[str, list[dict[str, Any]]] = defaultdict(list)
        for r in budget_recs:
            by_group[r.ablation_group].append(
                {
                    "case": r.case,
                    "variant": r.variant,
                    "is_baseline": r.is_baseline,
                    "unit": r.unit,
                    "median": r.median,
                    "retained_mib": r.extra.get("retained_mib", r.extra.get("peak_retained_mib")),
                    "evictions": r.extra.get("evictions", r.extra.get("evicted")),
                    "hit_rate": r.extra.get("hit_rate"),
                    "redecode_count": r.extra.get("redecode_count", r.median if r.unit == "count" else None),
                    "redecode_ms": r.extra.get("redecode_ms", r.median if r.unit == "ms" else None),
                    "visible_flicker_evictions": r.extra.get("visible_flicker_evictions"),
                }
            )
        notes: list[str] = []
        for grp, rows in by_group.items():
            redecode_rows = [row for row in rows if row.get("redecode_ms") is not None]
            if len(redecode_rows) >= 2:
                base_row = next((x for x in redecode_rows if x["is_baseline"]), redecode_rows[0])
                worst_row = max(redecode_rows, key=lambda x: float(x["redecode_ms"] or 0.0))
                if worst_row["variant"] != base_row["variant"]:
                    notes.append(
                        f"{grp}: tightening budget from {base_row['variant']} to {worst_row['variant']} "
                        f"changes scroll-back re-decode penalty from {base_row['redecode_ms']:.1f} ms "
                        f"to {worst_row['redecode_ms']:.1f} ms."
                    )
        tradeoffs["cache_budget_scrollback"] = {"groups": dict(by_group), "notes": notes}

    # 2. Virtual-window overscan & sentinel repaints
    virt_recs = [
        r
        for r in records
        if not r.skipped
        and r.suite == "virtualization"
        and any(k in r.ablation_group.lower() or k in r.case.lower() for k in ("virtual_window", "overscan", "cull"))
    ]
    if virt_recs:
        by_group_v: dict[str, list[dict[str, Any]]] = defaultdict(list)
        notes_v: list[str] = []
        for r in virt_recs:
            by_group_v[r.ablation_group].append(
                {
                    "case": r.case,
                    "variant": r.variant,
                    "is_baseline": r.is_baseline,
                    "unit": r.unit,
                    "median": r.median,
                    "avg_rendered_cards": r.extra.get("avg_rendered_cards"),
                    "max_rendered_cards": r.extra.get("max_rendered_cards"),
                    "cull_ratio": r.extra.get("cull_ratio"),
                    "sentinel_repaints": r.extra.get("sentinel_repaints"),
                    "blank_frames": r.extra.get("blank_frames"),
                }
            )
            blanks = r.extra.get("blank_frames")
            if isinstance(blanks, (int, float)) and blanks > 0:
                notes_v.append(
                    f"{r.ablation_group} ({r.variant}): observed {int(blanks)} blank frame(s) under fast scroll."
                )
        tradeoffs["virtual_window_overscan"] = {"groups": dict(by_group_v), "notes": notes_v}

    # 3. Decode concurrency scaling vs production clamp
    conc_recs = [
        r
        for r in records
        if not r.skipped
        and r.suite == "artwork"
        and any(k in r.ablation_group.lower() or k in r.case.lower() for k in ("parallel", "concurrency"))
    ]
    if conc_recs:
        by_group_c: dict[str, list[dict[str, Any]]] = defaultdict(list)
        notes_c: list[str] = []
        for r in conc_recs:
            workers = r.params.get("workers")
            if workers is None:
                m = _NUMBER_IN_STR_RE.search(r.variant)
                workers = int(float(m.group(1))) if m else None
            by_group_c[r.ablation_group].append(
                {
                    "case": r.case,
                    "variant": r.variant,
                    "workers": workers,
                    "is_baseline": r.is_baseline,
                    "unit": r.unit,
                    "median": r.median,
                    "covers_per_sec": r.extra.get("covers_per_sec", r.median if r.unit == "covers_per_sec" else None),
                    "prod_concurrency": r.extra.get("prod_concurrency"),
                }
            )
        for grp, rows in by_group_c.items():
            rows.sort(key=lambda x: (x["workers"] if x["workers"] is not None else 9999, x["variant"]))
            with_tps = [x for x in rows if x.get("covers_per_sec") is not None]
            if with_tps:
                best = max(with_tps, key=lambda x: float(x["covers_per_sec"]))
                clamped = [x for x in with_tps if x["workers"] is not None and 2 <= x["workers"] <= 4]
                if clamped:
                    best_clamped = max(clamped, key=lambda x: float(x["covers_per_sec"]))
                    if best["workers"] != best_clamped["workers"] and best_clamped["covers_per_sec"] > 0:
                        headroom = (
                            (float(best["covers_per_sec"]) / float(best_clamped["covers_per_sec"])) - 1.0
                        ) * 100.0
                        notes_c.append(
                            f"{grp}: peak throughput at workers={best['workers']} "
                            f"({best['covers_per_sec']:.1f} covers/s) vs prod clamp max "
                            f"workers={best_clamped['workers']} ({best_clamped['covers_per_sec']:.1f} covers/s, "
                            f"{headroom:+.1f}% headroom)."
                        )
        tradeoffs["decode_concurrency"] = {"groups": dict(by_group_c), "notes": notes_c}

    # 4. Single-entry memo thrash
    memo_pairs = [
        p
        for p in paired
        if p["suite"] == "state_cache"
        and any(k in p["ablation_group"].lower() or k in p["variant"].lower() for k in ("memo", "cache", "thrash"))
    ]
    if memo_pairs:
        by_group_m: dict[str, list[dict[str, Any]]] = defaultdict(list)
        notes_m: list[str] = []
        for p in memo_pairs:
            by_group_m[p["ablation_group"]].append(p)
        for grp, entries in by_group_m.items():
            hit = next((e for e in entries if "hit" in e["variant"].lower()), None)
            thrash = next((e for e in entries if "thrash" in e["variant"].lower()), None)
            if hit and thrash and hit.get("speedup") is not None and thrash.get("speedup") is not None:
                notes_m.append(
                    f"{grp}: cache_hit achieves {hit['speedup']:.1f}x speedup vs baseline, "
                    f"while {thrash['variant']} drops to {thrash['speedup']:.2f}x due to single-slot eviction."
                )
        tradeoffs["single_entry_memo_thrash"] = {"groups": dict(by_group_m), "notes": notes_m}

    return tradeoffs


def analyze_ablation(
    records: Sequence[PerfRecord],
    *,
    seed: int = 42,
    n_boot: int = 2000,
    n_perm: int = 2000,
    alpha: float = 0.05,
    superlinear_threshold: float = 1.25,
) -> dict[str, Any]:
    """Run full paired-ablation attribution, scaling analysis, and trade-off extraction."""
    by_group: dict[str, list[PerfRecord]] = defaultdict(list)
    group_order: list[str] = []
    for rec in records:
        if rec.ablation_group not in by_group:
            group_order.append(rec.ablation_group)
        by_group[rec.ablation_group].append(rec)

    paired_entries: list[dict[str, Any]] = []
    scaling_curves: list[dict[str, Any]] = []
    e2e_records: list[dict[str, Any]] = []
    warnings: list[str] = []

    for grp in group_order:
        recs = by_group[grp]
        if all(r.suite == "e2e_rss" for r in recs):
            for r in recs:
                e2e_records.append(r.to_dict())
            continue

        baselines = [r for r in recs if r.is_baseline]
        if len(baselines) > 1:
            warnings.append(
                f"ablation_group `{grp}` has {len(baselines)} baseline records; using first (`{baselines[0].case}`)."
            )

        if baselines:
            base = baselines[0]
            variants = [r for r in recs if r.case != base.case]
            for var in variants:
                pair_seed = _derive_seed(seed, grp, base.case, var.case)
                if base.skipped or var.skipped:
                    paired_entries.append(
                        {
                            "suite": var.suite,
                            "ablation_group": grp,
                            "baseline_case": base.case,
                            "baseline_variant": base.variant,
                            "variant_case": var.case,
                            "variant": var.variant,
                            "unit": var.unit,
                            "higher_is_better": var.higher_is_better,
                            "params": var.params,
                            "baseline_median": base.median,
                            "variant_median": var.median,
                            "baseline_n": len(base.samples),
                            "variant_n": len(var.samples),
                            "abs_delta": None,
                            "ratio": None,
                            "speedup": None,
                            "pct_delta": None,
                            "improvement_pct": None,
                            "ci_low": None,
                            "ci_high": None,
                            "speedup_ci_low": None,
                            "speedup_ci_high": None,
                            "p_value": None,
                            "mw_p_value": None,
                            "cliffs_delta": None,
                            "effect_magnitude": None,
                            "significant": False,
                            "low_n": False,
                            "status": "skipped",
                            "skip_reason": var.skip_reason or base.skip_reason,
                            "extra_deltas": {},
                            "variant_extra": var.extra,
                            "baseline_extra": base.extra,
                        }
                    )
                    continue

                dir_metrics = _compute_direction_metrics(
                    base.median,
                    var.median,
                    higher_is_better=var.higher_is_better,
                )
                boot = stats.bootstrap_median_ratio_ci(
                    base.samples,
                    var.samples,
                    n_boot=n_boot,
                    alpha=alpha,
                    seed=pair_seed,
                )
                perm_p = stats.permutation_test_rank_sum(
                    base.samples,
                    var.samples,
                    n_perm=n_perm,
                    seed=pair_seed ^ 0x9E3779B9,
                )
                mw = stats.mann_whitney_u(base.samples, var.samples)
                cd = stats.cliffs_delta(base.samples, var.samples)

                min_n = min(len(base.samples), len(var.samples))
                low_n = min_n < 5

                ci_low = boot["ci_low"]
                ci_high = boot["ci_high"]
                ci_excludes_one = bool(
                    ci_low is not None and ci_high is not None and (ci_low > 1.0 or ci_high < 1.0)
                )
                significant = bool(
                    not low_n
                    and perm_p < alpha
                    and (ci_excludes_one or (base.median == 0.0 and var.median != 0.0))
                )

                # Determine directional status (faster/slower/no_change).
                abs_delta = float(dir_metrics["abs_delta"] or 0.0)
                if abs_delta == 0.0:
                    status = "no_change"
                elif (var.higher_is_better and abs_delta > 0) or (not var.higher_is_better and abs_delta < 0):
                    status = "faster"
                else:
                    status = "slower"

                if var.higher_is_better:
                    sp_ci_low = ci_low
                    sp_ci_high = ci_high
                else:
                    sp_ci_low = boot["speedup_ci_low"]
                    sp_ci_high = boot["speedup_ci_high"]

                paired_entries.append(
                    {
                        "suite": var.suite,
                        "ablation_group": grp,
                        "baseline_case": base.case,
                        "baseline_variant": base.variant,
                        "variant_case": var.case,
                        "variant": var.variant,
                        "unit": var.unit,
                        "higher_is_better": var.higher_is_better,
                        "params": var.params,
                        "baseline_median": base.median,
                        "variant_median": var.median,
                        "baseline_n": len(base.samples),
                        "variant_n": len(var.samples),
                        "abs_delta": dir_metrics["abs_delta"],
                        "ratio": dir_metrics["ratio"],
                        "speedup": dir_metrics["speedup"],
                        "pct_delta": dir_metrics["pct_delta"],
                        "improvement_pct": dir_metrics["improvement_pct"],
                        "ci_low": ci_low,
                        "ci_high": ci_high,
                        "speedup_ci_low": sp_ci_low,
                        "speedup_ci_high": sp_ci_high,
                        "p_value": perm_p,
                        "mw_p_value": mw["p_value"],
                        "cliffs_delta": cd["delta"],
                        "effect_magnitude": cd["magnitude"],
                        "significant": significant,
                        "low_n": low_n,
                        "status": status,
                        "skip_reason": "",
                        "extra_deltas": _extract_extra_deltas(base, var),
                        "variant_extra": var.extra,
                        "baseline_extra": base.extra,
                    }
                )
        else:
            # No baseline => scaling / sweep curve (or standalone group).
            non_skipped = [r for r in recs if not r.skipped]
            points_rows: list[dict[str, Any]] = []
            xy_points: list[tuple[float, float]] = []
            for r in non_skipped:
                n_val = _extract_scaling_n(r)
                ns_per_item = _derive_ns_per_item(r, n_val)
                points_rows.append(
                    {
                        "case": r.case,
                        "variant": r.variant,
                        "n": n_val,
                        "median": r.median,
                        "mean": r.mean,
                        "p95": r.p95,
                        "unit": r.unit,
                        "ns_per_item": ns_per_item,
                        "params": r.params,
                        "extra": r.extra,
                    }
                )
                if n_val is not None and r.median > 0:
                    xy_points.append((n_val, r.median))
            points_rows.sort(key=lambda row: (row["n"] if row["n"] is not None else float("inf"), row["variant"]))
            scaling_info = stats.empirical_scaling_exponent(
                xy_points,
                superlinear_threshold=superlinear_threshold,
            )
            scaling_curves.append(
                {
                    "suite": recs[0].suite,
                    "ablation_group": grp,
                    "unit": recs[0].unit,
                    "points": points_rows,
                    **scaling_info,
                }
            )

    # Impact ranking of non-skipped paired ablations with numeric speedup.
    ranked_wins = sorted(
        [
            e
            for e in paired_entries
            if e["status"] == "faster" and e["speedup"] is not None
        ],
        key=lambda e: float(e["speedup"]),
        reverse=True,
    )
    ranked_overhead = sorted(
        [
            e
            for e in paired_entries
            if e["status"] == "slower"
        ],
        key=lambda e: float(e["speedup"]) if e["speedup"] is not None else 0.0,
    )

    superlinear_alerts = [
        {
            "suite": c["suite"],
            "ablation_group": c["ablation_group"],
            "ols_exponent": c["ols_exponent"],
            "tail_exponent": c["tail_exponent"],
        }
        for c in scaling_curves
        if c["superlinear"]
    ]

    tradeoffs = _build_tradeoffs(records, paired_entries)

    return {
        "summary": {
            "total_records": len(records),
            "paired_ablation_count": len(paired_entries),
            "faster_count": sum(1 for e in paired_entries if e["status"] == "faster"),
            "slower_count": sum(1 for e in paired_entries if e["status"] == "slower"),
            "skipped_count": sum(1 for e in paired_entries if e["status"] == "skipped"),
            "scaling_curve_count": len(scaling_curves),
            "superlinear_alert_count": len(superlinear_alerts),
            "e2e_rss_count": len(e2e_records),
        },
        "paired_ablations": paired_entries,
        "impact_ranking": ranked_wins,
        "overhead_or_regressions": ranked_overhead,
        "scaling_curves": scaling_curves,
        "superlinear_alerts": superlinear_alerts,
        "tradeoffs": tradeoffs,
        "e2e_rss": e2e_records,
        "warnings": warnings,
        "config": {
            "seed": seed,
            "n_boot": n_boot,
            "n_perm": n_perm,
            "alpha": alpha,
            "superlinear_threshold": superlinear_threshold,
        },
    }


def compare_runs(
    baseline: RunArtifact,
    candidate: RunArtifact,
    *,
    threshold_pct: float = 10.0,
    alpha: float = 0.05,
    seed: int = 42,
    n_boot: int = 2000,
    n_perm: int = 2000,
) -> dict[str, Any]:
    """Compare candidate run against a saved baseline artifact on matching `case` IDs.

    Regression rule:
    - For `min(n_base, n_cand) >= 5`: regression iff practical regression >= `threshold_pct`
      AND `p_value < alpha` AND bootstrap 95% CI on `cand / base` excludes `1.0` in the
      worse direction (or zero-baseline became non-zero in the worse direction with `p < alpha`).
    - For `min(n_base, n_cand) < 5`: emits `warning_low_n` when practical threshold is
      exceeded, without triggering a hard statistical failure.
    """
    base_map = {r.case: r for r in baseline.records}
    cand_map = {r.case: r for r in candidate.records}

    matched_cases = [r.case for r in candidate.records if r.case in base_map]
    added_cases = [r.case for r in candidate.records if r.case not in base_map]
    removed_cases = [r.case for r in baseline.records if r.case not in cand_map]

    comparisons: list[dict[str, Any]] = []
    regressions: list[dict[str, Any]] = []
    improvements: list[dict[str, Any]] = []
    low_n_warnings: list[dict[str, Any]] = []
    skipped_cases: list[str] = []

    for case in matched_cases:
        b = base_map[case]
        c = cand_map[case]
        if b.skipped or c.skipped:
            skipped_cases.append(case)
            comparisons.append(
                {
                    "case": case,
                    "suite": c.suite,
                    "ablation_group": c.ablation_group,
                    "variant": c.variant,
                    "unit": c.unit,
                    "higher_is_better": c.higher_is_better,
                    "baseline_median": b.median,
                    "candidate_median": c.median,
                    "baseline_n": len(b.samples),
                    "candidate_n": len(c.samples),
                    "abs_delta": None,
                    "ratio": None,
                    "pct_delta": None,
                    "regression_pct": None,
                    "ci_low": None,
                    "ci_high": None,
                    "p_value": None,
                    "mw_p_value": None,
                    "cliffs_delta": None,
                    "effect_magnitude": None,
                    "low_n": False,
                    "status": "skipped",
                    "note": c.skip_reason or b.skip_reason,
                }
            )
            continue

        higher_is_better = c.higher_is_better
        abs_delta = c.median - b.median
        ratio = _safe_ratio(c.median, b.median)
        pct_delta = _safe_pct_delta(b.median, c.median)
        if pct_delta is None:
            regression_pct = None
        else:
            regression_pct = (-pct_delta) if higher_is_better else pct_delta

        pair_seed = _derive_seed(seed, "compare", case)
        boot = stats.bootstrap_median_ratio_ci(
            b.samples,
            c.samples,
            n_boot=n_boot,
            alpha=alpha,
            seed=pair_seed,
        )
        perm_p = stats.permutation_test_rank_sum(
            b.samples,
            c.samples,
            n_perm=n_perm,
            seed=pair_seed ^ 0x9E3779B9,
        )
        mw = stats.mann_whitney_u(b.samples, c.samples)
        cd = stats.cliffs_delta(b.samples, c.samples)

        min_n = min(len(b.samples), len(c.samples))
        low_n = min_n < 5
        ci_low = boot["ci_low"]
        ci_high = boot["ci_high"]

        zero_base_worse = (
            b.median == 0.0
            and ((not higher_is_better and c.median > 0.0) or (higher_is_better and c.median < 0.0))
        )
        zero_base_better = (
            b.median == 0.0
            and ((higher_is_better and c.median > 0.0) or (not higher_is_better and c.median < 0.0))
        )

        practical_reg = bool(
            (regression_pct is not None and regression_pct >= threshold_pct) or zero_base_worse
        )
        practical_imp = bool(
            (regression_pct is not None and (-regression_pct) >= threshold_pct) or zero_base_better
        )

        if higher_is_better:
            ci_confirms_reg = bool(ci_high is not None and ci_high < 1.0)
            ci_confirms_imp = bool(ci_low is not None and ci_low > 1.0)
        else:
            ci_confirms_reg = bool(ci_low is not None and ci_low > 1.0)
            ci_confirms_imp = bool(ci_high is not None and ci_high < 1.0)

        note = ""
        if b.unit != c.unit:
            note = f"unit mismatch ({b.unit} vs {c.unit})"

        if low_n:
            if practical_reg:
                status = "warning_low_n"
                note = (note + "; " if note else "") + f"low sample count (min_n={min_n} < 5)"
            else:
                status = "unchanged"
                if practical_imp:
                    note = (note + "; " if note else "") + f"improvement candidate with low_n={min_n}"
        else:
            if practical_reg and perm_p < alpha and (ci_confirms_reg or zero_base_worse):
                status = "regression"
                if zero_base_worse:
                    note = (note + "; " if note else "") + "zero baseline became non-zero"
            elif practical_imp and perm_p < alpha and (ci_confirms_imp or zero_base_better):
                status = "improvement"
            else:
                status = "unchanged"

        entry = {
            "case": case,
            "suite": c.suite,
            "ablation_group": c.ablation_group,
            "variant": c.variant,
            "unit": c.unit,
            "higher_is_better": higher_is_better,
            "baseline_median": b.median,
            "candidate_median": c.median,
            "baseline_n": len(b.samples),
            "candidate_n": len(c.samples),
            "abs_delta": abs_delta,
            "ratio": ratio,
            "pct_delta": pct_delta,
            "regression_pct": regression_pct,
            "ci_low": ci_low,
            "ci_high": ci_high,
            "p_value": perm_p,
            "mw_p_value": mw["p_value"],
            "cliffs_delta": cd["delta"],
            "effect_magnitude": cd["magnitude"],
            "low_n": low_n,
            "status": status,
            "note": note,
        }
        comparisons.append(entry)
        if status == "regression":
            regressions.append(entry)
        elif status == "improvement":
            improvements.append(entry)
        elif status == "warning_low_n":
            low_n_warnings.append(entry)

    return {
        "baseline_run_id": baseline.run_id,
        "candidate_run_id": candidate.run_id,
        "baseline_git_commit": baseline.host.git_commit,
        "candidate_git_commit": candidate.host.git_commit,
        "threshold_pct": threshold_pct,
        "alpha": alpha,
        "has_regression": len(regressions) > 0,
        "summary": {
            "matched": len(matched_cases),
            "regressions": len(regressions),
            "improvements": len(improvements),
            "low_n_warnings": len(low_n_warnings),
            "unchanged": sum(1 for e in comparisons if e["status"] == "unchanged"),
            "skipped": len(skipped_cases),
            "added": len(added_cases),
            "removed": len(removed_cases),
        },
        "regressions": regressions,
        "improvements": improvements,
        "low_n_warnings": low_n_warnings,
        "added_cases": added_cases,
        "removed_cases": removed_cases,
        "skipped_cases": skipped_cases,
        "comparisons": comparisons,
    }
