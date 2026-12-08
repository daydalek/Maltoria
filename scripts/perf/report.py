"""Markdown report rendering for Maltoria performance evaluations, ablations, and diffs."""

from __future__ import annotations

from collections import defaultdict
from typing import Any, Sequence

from .schema import RunArtifact

SUITE_DISPLAY_ORDER = (
    "artwork",
    "layout",
    "library_view",
    "state_cache",
    "virtualization",
    "upscale",
    "swift_console",
    "e2e_rss",
)

SUITE_TITLES = {
    "artwork": "Artwork Decode, Cache & Prefetch",
    "layout": "Library Layout & DP Packing",
    "library_view": "Library View, Search, Sort & Aggregations",
    "state_cache": "State ViewCache Memoisation",
    "virtualization": "Virtual Window Culling & UI Overhead",
    "upscale": "Cover Upscale Validation & Queue",
    "swift_console": "Swift Console Log Classification",
    "e2e_rss": "End-to-End Binary Peak RSS & Wall Clock",
}


def _fmt_num(val: float | int | None, unit: str = "") -> str:
    if val is None:
        return "n/a"
    v = float(val)
    if unit in ("bytes", "count"):
        if abs(v - round(v)) < 1e-6:
            return f"{int(round(v)):,}"
        return f"{v:,.2f}"
    if abs(v) >= 1000.0:
        return f"{v:,.1f}"
    if abs(v) >= 10.0:
        return f"{v:.2f}"
    if abs(v) >= 0.1 or v == 0.0:
        return f"{v:.3f}"
    return f"{v:.4f}"


def _fmt_speedup(entry: dict[str, Any]) -> str:
    if entry.get("status") == "skipped":
        return "skipped"
    sp = entry.get("speedup")
    if sp is not None:
        return f"{sp:.2f}x"
    abs_delta = entry.get("abs_delta")
    if abs_delta is not None:
        sign = "+" if abs_delta > 0 else ""
        tag = "0-base" if entry.get("baseline_median") == 0.0 else "to-0"
        return f"{sign}{_fmt_num(abs_delta, entry.get('unit', ''))} ({tag})"
    return "n/a"


def _fmt_ci(low: float | None, high: float | None, *, suffix: str = "x") -> str:
    if low is None or high is None:
        return "n/a"
    return f"[{low:.2f}{suffix}, {high:.2f}{suffix}]"


def _fmt_p(p: float | None) -> str:
    if p is None:
        return "n/a"
    if p < 0.001:
        return "<0.001"
    return f"{p:.3f}"


def _fmt_pct(pct: float | None) -> str:
    if pct is None:
        return "n/a"
    sign = "+" if pct > 0 else ""
    return f"{sign}{pct:.1f}%"


def _fmt_cliffs(delta: float | None, mag: str | None) -> str:
    if delta is None:
        return "n/a"
    return f"{delta:+.2f} ({mag or ''})"


def _fmt_key_extras(entry: dict[str, Any]) -> str:
    extra = entry.get("variant_extra") or {}
    parts: list[str] = []
    for key, label, fmt in (
        ("decoded_bytes", "bytes", "{:,.0f}"),
        ("retained_mib", "ret_MiB", "{:.1f}"),
        ("peak_retained_mib", "peak_MiB", "{:.1f}"),
        ("redecode_count", "redec", "{:.0f}"),
        ("redecode_ms", "redec_ms", "{:.1f}"),
        ("hit_rate", "hit", "{:.2f}"),
        ("avg_rendered_cards", "cards", "{:.1f}"),
        ("cull_ratio", "cull", "{:.2f}"),
        ("sentinel_repaints", "repaints", "{:.0f}"),
        ("blank_frames", "blanks", "{:.0f}"),
        ("covers_per_sec", "cov/s", "{:.1f}"),
        ("stale_pruned", "pruned", "{:.0f}"),
        ("visible_wait_jobs", "vis_wait", "{:.0f}"),
    ):
        val = extra.get(key)
        if isinstance(val, (int, float)) and not isinstance(val, bool):
            parts.append(f"{label}={fmt.format(val)}")
    if entry.get("status") == "skipped" and entry.get("skip_reason"):
        parts.append(f"skip={entry['skip_reason']}")
    elif entry.get("low_n"):
        parts.append(f"low_n={min(entry.get('baseline_n', 0), entry.get('variant_n', 0))}")
    return ", ".join(parts) if parts else "-"


def render_ascii_bars(rows: Sequence[tuple[str, float, str]], *, width: int = 28) -> str:
    """Render a compact monospace horizontal ASCII bar chart."""
    if not rows:
        return ""
    max_val = max((v for _, v, _ in rows), default=0.0)
    label_w = max(len(label) for label, _, _ in rows)
    lines = ["```text"]
    for label, val, val_str in rows:
        if max_val > 0:
            filled = max(1 if val > 0 else 0, int(round((val / max_val) * width)))
        else:
            filled = 0
        bar = "#" * filled + "." * max(0, width - filled)
        lines.append(f"{label:<{label_w}} | {bar} | {val_str}")
    lines.append("```")
    return "\n".join(lines)


def _render_tradeoffs_section(tradeoffs: dict[str, Any]) -> list[str]:
    if not tradeoffs:
        return []
    out: list[str] = ["## Trade-off Analyses", ""]

    if "cache_budget_scrollback" in tradeoffs:
        cb = tradeoffs["cache_budget_scrollback"]
        out.append("### Cache Budget vs Scroll-back Re-decode Cost")
        out.append("")
        for grp, rows in cb.get("groups", {}).items():
            out.append(f"**Group: `{grp}`**")
            out.append("")
            out.append(
                "| Variant | Baseline | Unit | Median | Retained MiB | Evictions | Hit Rate | Re-decodes | Re-decode ms | Visible Flicker |"
            )
            out.append("|---|---:|---|---:|---:|---:|---:|---:|---:|---:|")
            for r in rows:
                out.append(
                    f"| `{r['variant']}` | {'yes' if r['is_baseline'] else 'no'} | {r['unit']} | "
                    f"{_fmt_num(r['median'], r['unit'])} | {_fmt_num(r.get('retained_mib'))} | "
                    f"{_fmt_num(r.get('evictions'), 'count')} | {_fmt_num(r.get('hit_rate'))} | "
                    f"{_fmt_num(r.get('redecode_count'), 'count')} | {_fmt_num(r.get('redecode_ms'))} | "
                    f"{_fmt_num(r.get('visible_flicker_evictions'), 'count')} |"
                )
            out.append("")
        for note in cb.get("notes", []):
            out.append(f"- {note}")
        if cb.get("notes"):
            out.append("")

    if "virtual_window_overscan" in tradeoffs:
        vw = tradeoffs["virtual_window_overscan"]
        out.append("### Virtual-Window Overscan & Sentinel Repaints")
        out.append("")
        for grp, rows in vw.get("groups", {}).items():
            out.append(f"**Group: `{grp}`**")
            out.append("")
            out.append(
                "| Variant | Median (us) | Avg Rendered | Max Rendered | Cull Ratio | Sentinel Repaints | Blank Frames |"
            )
            out.append("|---|---:|---:|---:|---:|---:|---:|")
            for r in rows:
                out.append(
                    f"| `{r['variant']}` | {_fmt_num(r['median'], r['unit'])} | "
                    f"{_fmt_num(r.get('avg_rendered_cards'))} | {_fmt_num(r.get('max_rendered_cards'), 'count')} | "
                    f"{_fmt_num(r.get('cull_ratio'))} | {_fmt_num(r.get('sentinel_repaints'), 'count')} | "
                    f"{_fmt_num(r.get('blank_frames'), 'count')} |"
                )
            out.append("")
        for note in vw.get("notes", []):
            out.append(f"- **Warning**: {note}")
        if vw.get("notes"):
            out.append("")

    if "decode_concurrency" in tradeoffs:
        dc = tradeoffs["decode_concurrency"]
        out.append("### Decode Concurrency Scaling vs Production Clamp (`2..=4`)")
        out.append("")
        for grp, rows in dc.get("groups", {}).items():
            out.append(f"**Group: `{grp}`**")
            out.append("")
            out.append("| Variant | Workers | Unit | Median | Covers/sec | Prod Clamp |")
            out.append("|---|---:|---|---:|---:|---:|")
            bar_rows: list[tuple[str, float, str]] = []
            for r in rows:
                cps = r.get("covers_per_sec")
                out.append(
                    f"| `{r['variant']}` | {r.get('workers') if r.get('workers') is not None else '-'} | "
                    f"{r['unit']} | {_fmt_num(r['median'], r['unit'])} | {_fmt_num(cps)} | "
                    f"{r.get('prod_concurrency') if r.get('prod_concurrency') is not None else '-'} |"
                )
                if isinstance(cps, (int, float)):
                    bar_rows.append((r["variant"], float(cps), f"{cps:.1f} covers/s"))
            out.append("")
            if bar_rows:
                out.append(render_ascii_bars(bar_rows))
                out.append("")
        for note in dc.get("notes", []):
            out.append(f"- {note}")
        if dc.get("notes"):
            out.append("")

    if "single_entry_memo_thrash" in tradeoffs:
        mt = tradeoffs["single_entry_memo_thrash"]
        out.append("### Single-Entry Memoisation Thrash (`ViewCache`)")
        out.append("")
        for grp, entries in mt.get("groups", {}).items():
            out.append(f"**Group: `{grp}`**")
            out.append("")
            out.append("| Variant | Baseline Median | Variant Median | Speedup | 95% CI | p-value |")
            out.append("|---|---:|---:|---:|---|---:|")
            for e in entries:
                out.append(
                    f"| `{e['variant']}` | {_fmt_num(e['baseline_median'], e['unit'])} {e['unit']} | "
                    f"{_fmt_num(e['variant_median'], e['unit'])} {e['unit']} | {_fmt_speedup(e)} | "
                    f"{_fmt_ci(e.get('speedup_ci_low'), e.get('speedup_ci_high'))} | {_fmt_p(e.get('p_value'))} |"
                )
            out.append("")
        for note in mt.get("notes", []):
            out.append(f"- {note}")
        if mt.get("notes"):
            out.append("")

    return out


def render_comparison_report(comparison: dict[str, Any]) -> str:
    """Render a CI-friendly Markdown diff report from `ablation.compare_runs()`."""
    s = comparison["summary"]
    gate = "FAIL (regressions detected)" if comparison["has_regression"] else "PASS"
    lines: list[str] = [
        "# Maltoria Performance Comparison Report",
        "",
        f"- **Gate Status**: **{gate}**",
        f"- **Baseline Run**: `{comparison['baseline_run_id']}` (`{comparison['baseline_git_commit'][:12]}`)",
        f"- **Candidate Run**: `{comparison['candidate_run_id']}` (`{comparison['candidate_git_commit'][:12]}`)",
        f"- **Threshold**: `>= {comparison['threshold_pct']:.1f}%` degradation AND `p < {comparison['alpha']}` AND 95% CI excludes `1.0` (`min_n >= 5`)",
        f"- **Summary**: matched={s['matched']}, regressions={s['regressions']}, improvements={s['improvements']}, low_n_warnings={s['low_n_warnings']}, unchanged={s['unchanged']}, skipped={s['skipped']}, added={s['added']}, removed={s['removed']}",
        "",
    ]

    if comparison["regressions"]:
        lines.append("## Regressions")
        lines.append("")
        lines.append("| Case | Suite | Unit | Baseline | Candidate | Delta | Ratio 95% CI | p-value | Cliff's δ | Note |")
        lines.append("|---|---|---|---:|---:|---:|---|---:|---:|---|")
        for r in comparison["regressions"]:
            lines.append(
                f"| `{r['case']}` | {r['suite']} | {r['unit']} | {_fmt_num(r['baseline_median'], r['unit'])} | "
                f"{_fmt_num(r['candidate_median'], r['unit'])} | {_fmt_pct(r['pct_delta'])} | "
                f"{_fmt_ci(r['ci_low'], r['ci_high'], suffix='')} | {_fmt_p(r['p_value'])} | "
                f"{_fmt_cliffs(r['cliffs_delta'], r['effect_magnitude'])} | {r.get('note') or '-'} |"
            )
        lines.append("")

    if comparison["low_n_warnings"]:
        lines.append("## Low-Sample Warnings (`min_n < 5`)")
        lines.append("")
        lines.append("| Case | Suite | Baseline | Candidate | Delta | Samples (B/C) | Note |")
        lines.append("|---|---|---:|---:|---:|---|---|")
        for r in comparison["low_n_warnings"]:
            lines.append(
                f"| `{r['case']}` | {r['suite']} | {_fmt_num(r['baseline_median'], r['unit'])} | "
                f"{_fmt_num(r['candidate_median'], r['unit'])} | {_fmt_pct(r['pct_delta'])} | "
                f"{r['baseline_n']}/{r['candidate_n']} | {r.get('note') or '-'} |"
            )
        lines.append("")

    if comparison["improvements"]:
        lines.append("## Statistically Significant Improvements")
        lines.append("")
        lines.append("| Case | Suite | Unit | Baseline | Candidate | Delta | Ratio 95% CI | p-value | Cliff's δ |")
        lines.append("|---|---|---|---:|---:|---:|---|---:|---:|")
        for r in comparison["improvements"]:
            lines.append(
                f"| `{r['case']}` | {r['suite']} | {r['unit']} | {_fmt_num(r['baseline_median'], r['unit'])} | "
                f"{_fmt_num(r['candidate_median'], r['unit'])} | {_fmt_pct(r['pct_delta'])} | "
                f"{_fmt_ci(r['ci_low'], r['ci_high'], suffix='')} | {_fmt_p(r['p_value'])} | "
                f"{_fmt_cliffs(r['cliffs_delta'], r['effect_magnitude'])} |"
            )
        lines.append("")

    lines.append("## All Matched Cases")
    lines.append("")
    lines.append("| Status | Case | Unit | Baseline | Candidate | Delta | p-value | Cliff's δ |")
    lines.append("|---|---|---|---:|---:|---:|---:|---:|")
    for r in comparison["comparisons"]:
        lines.append(
            f"| `{r['status']}` | `{r['case']}` | {r['unit']} | {_fmt_num(r['baseline_median'], r['unit'])} | "
            f"{_fmt_num(r['candidate_median'], r['unit'])} | {_fmt_pct(r['pct_delta'])} | "
            f"{_fmt_p(r['p_value'])} | {_fmt_cliffs(r['cliffs_delta'], r['effect_magnitude'])} |"
        )
    lines.append("")

    if comparison["added_cases"] or comparison["removed_cases"]:
        lines.append("## Case Inventory Changes")
        lines.append("")
        if comparison["added_cases"]:
            lines.append(f"- **Added ({len(comparison['added_cases'])})**: " + ", ".join(f"`{c}`" for c in comparison["added_cases"]))
        if comparison["removed_cases"]:
            lines.append(f"- **Removed ({len(comparison['removed_cases'])})**: " + ", ".join(f"`{c}`" for c in comparison["removed_cases"]))
        lines.append("")

    return "\n".join(lines)


def render_full_report(
    artifact: RunArtifact,
    ablation_summary: dict[str, Any],
    *,
    comparison: dict[str, Any] | None = None,
) -> str:
    """Render the complete performance & ablation Markdown report."""
    s = ablation_summary["summary"]
    host = artifact.host
    lines: list[str] = [
        f"# Maltoria Performance & Ablation Report (`{artifact.run_id}`)",
        "",
        "## Executive Scorecard",
        "",
        "| Metric | Value |",
        "|---|---|",
        f"| Run ID | `{artifact.run_id}` |",
        f"| Profile / Trials | `{artifact.profile}` / `{artifact.trials}` (quick=`{artifact.quick}`) |",
        f"| Git Commit | `{host.git_commit[:12]}` (`{host.git_branch}`{', dirty' if host.git_dirty else ''}) |",
        f"| Total Benchmark Records | {s['total_records']} |",
        f"| Paired Ablations | {s['paired_ablation_count']} ({s['faster_count']} faster, {s['slower_count']} slower/trade-off, {s['skipped_count']} skipped) |",
        f"| Scaling Curves | {s['scaling_curve_count']} ({s['superlinear_alert_count']} super-linear alert(s) `> 1.25`) |",
        f"| E2E Binary RSS Measurements | {s['e2e_rss_count']} |",
        "",
    ]

    if ablation_summary["impact_ranking"]:
        lines.append("### Top Optimization Wins (Ranked by Speedup)")
        lines.append("")
        lines.append("| Rank | Suite | Ablation Group | Baseline -> Variant | Speedup | 95% CI | p-value | Cliff's δ |")
        lines.append("|---:|---|---|---|---:|---|---:|---:|")
        for idx, e in enumerate(ablation_summary["impact_ranking"][:12], start=1):
            lines.append(
                f"| {idx} | `{e['suite']}` | `{e['ablation_group']}` | "
                f"`{e['baseline_variant']}` -> `{e['variant']}` | **{_fmt_speedup(e)}** | "
                f"{_fmt_ci(e.get('speedup_ci_low'), e.get('speedup_ci_high'))} | "
                f"{_fmt_p(e.get('p_value'))} | {_fmt_cliffs(e.get('cliffs_delta'), e.get('effect_magnitude'))} |"
            )
        lines.append("")

    if ablation_summary["superlinear_alerts"]:
        lines.append("### Super-linear Scaling Alerts (`exponent > 1.25`)")
        lines.append("")
        for alert in ablation_summary["superlinear_alerts"]:
            lines.append(
                f"- `{alert['suite']}` / `{alert['ablation_group']}`: "
                f"OLS exponent={_fmt_num(alert['ols_exponent'])}, tail exponent={_fmt_num(alert['tail_exponent'])}"
            )
        lines.append("")

    # Subsystem paired ablation tables
    paired_by_suite: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for entry in ablation_summary["paired_ablations"]:
        paired_by_suite[entry["suite"]].append(entry)

    if paired_by_suite:
        lines.append("## Ablation Attribution by Subsystem")
        lines.append("")
        ordered_suites = [st for st in SUITE_DISPLAY_ORDER if st in paired_by_suite]
        ordered_suites.extend(sorted(st for st in paired_by_suite if st not in ordered_suites))
        for suite in ordered_suites:
            title = SUITE_TITLES.get(suite, suite)
            lines.append(f"### {title} (`{suite}`)")
            lines.append("")
            lines.append(
                "| Group | Baseline -> Variant | Unit | Baseline Med | Variant Med | Speedup | 95% CI | p-value | Cliff's δ | Key Extras |"
            )
            lines.append("|---|---|---|---:|---:|---:|---|---:|---:|---|")
            for e in paired_by_suite[suite]:
                lines.append(
                    f"| `{e['ablation_group']}` | `{e['baseline_variant']}` -> `{e['variant']}` | {e['unit']} | "
                    f"{_fmt_num(e['baseline_median'], e['unit'])} | {_fmt_num(e['variant_median'], e['unit'])} | "
                    f"{_fmt_speedup(e)} | {_fmt_ci(e.get('speedup_ci_low'), e.get('speedup_ci_high'))} | "
                    f"{_fmt_p(e.get('p_value'))} | {_fmt_cliffs(e.get('cliffs_delta'), e.get('effect_magnitude'))} | "
                    f"{_fmt_key_extras(e)} |"
                )
            lines.append("")

    # Trade-off analyses
    lines.extend(_render_tradeoffs_section(ablation_summary.get("tradeoffs", {})))

    # Scaling curves + ASCII bar charts
    if ablation_summary["scaling_curves"]:
        lines.append("## Scaling Curves & Empirical Exponents")
        lines.append("")
        for curve in ablation_summary["scaling_curves"]:
            flag = " [SUPER-LINEAR > 1.25]" if curve["superlinear"] else ""
            ols = _fmt_num(curve.get("ols_exponent"))
            tail = _fmt_num(curve.get("tail_exponent"))
            lines.append(
                f"### `{curve['ablation_group']}` (`{curve['suite']}`){flag} — OLS k={ols}, tail k={tail}"
            )
            lines.append("")
            lines.append("| Variant | N | Median | P95 | Unit | ns/item |")
            lines.append("|---|---:|---:|---:|---|---:|")
            bar_rows: list[tuple[str, float, str]] = []
            for pt in curve["points"]:
                n_str = f"{int(pt['n']):,}" if pt["n"] is not None else "-"
                lines.append(
                    f"| `{pt['variant']}` | {n_str} | {_fmt_num(pt['median'], pt['unit'])} | "
                    f"{_fmt_num(pt['p95'], pt['unit'])} | {pt['unit']} | {_fmt_num(pt['ns_per_item'])} |"
                )
                label = f"n={int(pt['n'])}" if pt["n"] is not None else pt["variant"]
                bar_rows.append((label, float(pt["median"]), f"{_fmt_num(pt['median'], pt['unit'])} {pt['unit']}"))
            lines.append("")
            if bar_rows:
                lines.append(render_ascii_bars(bar_rows))
                out_note = (
                    f"> Super-linear scaling detected (`k={ols}` / tail `k={tail}` > `{curve['threshold']}`)."
                    if curve["superlinear"]
                    else None
                )
                if out_note:
                    lines.append("")
                    lines.append(out_note)
                lines.append("")

    # E2E Binary RSS
    if ablation_summary["e2e_rss"]:
        lines.append("## End-to-End Binary Peak RSS & Wall Clock")
        lines.append("")
        lines.append("| Workload | Profile | Peak RSS (MiB) | Peak Footprint (MiB) | Wall Time (ms) | Samples |")
        lines.append("|---|---|---:|---:|---:|---:|")
        for rec in ablation_summary["e2e_rss"]:
            ex = rec.get("extra") or {}
            lines.append(
                f"| `{rec['case']}` | `{rec['variant']}` | {_fmt_num(rec['median'])} | "
                f"{_fmt_num(ex.get('peak_footprint_mib'))} | {_fmt_num(ex.get('wall_ms'))} | "
                f"{len(rec.get('samples') or [])} |"
            )
        lines.append("")

    # Optional Baseline Comparison Diff
    if comparison is not None:
        lines.append("---")
        lines.append("")
        lines.append(render_comparison_report(comparison))

    # Methodology & Host Environment Metadata
    cfg = ablation_summary.get("config", {})
    lines.extend(
        [
            "## Methodology & Host Environment",
            "",
            "- **Execution isolation**: Rust `#[ignore]`d performance suites execute serially with `--test-threads=1` to eliminate CPU contention and stdout interleaving.",
            "- **Dead-code prevention**: Benchmark inputs and outputs are wrapped in `std::hint::black_box` after warmup iterations.",
            f"- **Statistical testing**: Seeded percentile bootstrap (`B={cfg.get('n_boot', 2000)}`, `seed={cfg.get('seed', 42)}`) for 95% CIs on median ratios, seeded two-sided rank-sum permutation test (`n_perm={cfg.get('n_perm', 2000)}`) + tie-corrected Mann-Whitney U (`alpha={cfg.get('alpha', 0.05)}`), and Cliff's delta effect size.",
            "- **E2E RSS isolation**: When `--include-e2e` is enabled, the compiled test binary is executed directly under `/usr/bin/time -l` (macOS) or `/usr/bin/time -v` (Linux) so peak RSS excludes `cargo`/`rustc`.",
            "",
            "| Host Field | Value |",
            "|---|---|",
            f"| Timestamp (UTC) | `{host.timestamp_utc}` |",
            f"| Hostname | `{host.hostname}` |",
            f"| OS / Arch | `{host.os_name} {host.os_release}` (`{host.arch}`) |",
            f"| CPU | `{host.cpu_model}` ({host.cpu_count_physical or '?'} physical / {host.cpu_count_logical} logical cores) |",
            f"| Memory | {f'{host.ram_mib:,.0f} MiB' if host.ram_mib is not None else 'unknown'} |",
            f"| Git | `{host.git_commit}` (`{host.git_branch}`, dirty=`{host.git_dirty}`) |",
            f"| rustc | `{host.rustc_version}` |",
            f"| cargo | `{host.cargo_version}` |",
            f"| swiftc | `{host.swiftc_version or 'unavailable'}` |",
            f"| python | `{host.python_version}` |",
            "",
        ]
    )

    all_warnings = list(artifact.warnings) + list(ablation_summary.get("warnings", []))
    if all_warnings:
        lines.append("### Warnings")
        lines.append("")
        for w in all_warnings:
            lines.append(f"- {w}")
        lines.append("")

    return "\n".join(lines)
