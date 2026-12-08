#!/usr/bin/env python3
"""Unified CLI for the Maltoria performance evaluation and ablation framework.

Subcommands:
  run       Execute Rust perf suites (and optional E2E RSS / Swift console benches)
            and persist structured JSON + raw logs under `build/perf-results/<run-id>/`.
  ablate    Aggregate paired ablations, scaling curves, and trade-offs from a saved
            `results.json` (or run benchmarks first with `--run`).
  compare   Compare candidate vs baseline `results.json` with statistical significance
            gating (exits 2 on confirmed regression unless `--warn-only`).
  report    Generate a comprehensive Markdown report from `results.json` (with optional
            `--baseline` diff section).
  baseline  Manage named baselines (`save`, `list`, `show`).
"""

from __future__ import annotations

import argparse
import datetime as _dt
import json
import shlex
import sys
from pathlib import Path
from typing import Any, Sequence

if __package__ in (None, ""):
    # Allow running directly as `python3 scripts/perf/perf_eval.py ...`
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    from perf import ablation, report, runners  # type: ignore[no-redef]
    from perf.schema import (  # type: ignore[no-redef]
        CURRENT_SCHEMA_VERSION,
        RunArtifact,
        SchemaError,
    )
else:
    from . import ablation, report, runners
    from .schema import CURRENT_SCHEMA_VERSION, RunArtifact, SchemaError

DEFAULT_OUT_DIR = Path("build/perf-results")
DEFAULT_BASELINES_DIR = Path("build/perf-results/baselines")


def _default_run_id(profile: str) -> str:
    ts = _dt.datetime.now(_dt.timezone.utc).strftime("%Y%m%d-%H%M%S")
    return f"{ts}-{profile}"


def _parse_suite_args(raw_suites: Sequence[str] | None) -> list[str]:
    if not raw_suites:
        return []
    out: list[str] = []
    for item in raw_suites:
        for part in item.split(","):
            s = part.strip()
            if s and s not in out:
                out.append(s)
    return out


def _resolve_baseline_path(ref: str, baselines_dir: Path = DEFAULT_BASELINES_DIR) -> Path:
    p = Path(ref)
    if p.exists():
        return p
    named = baselines_dir / f"{ref}.json"
    if named.exists():
        return named
    return p


def _execute_run(args: argparse.Namespace) -> tuple[RunArtifact, Path]:
    release = not getattr(args, "dev", False)
    profile = "release" if release else "dev"
    suites = _parse_suite_args(getattr(args, "suite", None))
    filter_substr = getattr(args, "filter", None)
    trials = max(1, int(getattr(args, "trials", 1)))
    quick = bool(getattr(args, "quick", False))
    include_e2e = bool(getattr(args, "include_e2e", False)) or ("e2e_rss" in suites)
    include_swift = bool(getattr(args, "include_swift", False)) or ("swift_console" in suites)
    out_dir = Path(getattr(args, "out_dir", DEFAULT_OUT_DIR))
    run_id = getattr(args, "run_id", None) or _default_run_id(profile)

    host = runners.collect_host_metadata()
    all_records = []
    log_sections: list[str] = []
    all_warnings: list[str] = []

    rust_records, rust_log, rust_warnings = runners.run_rust_perf(
        release=release,
        suites=suites or None,
        filter_substr=filter_substr,
        trials=trials,
        quick=quick,
    )
    all_records.extend(rust_records)
    if rust_log:
        log_sections.append(rust_log)
    all_warnings.extend(rust_warnings)

    if include_e2e:
        app_binary = Path(args.app_binary) if getattr(args, "app_binary", None) else None
        raw_app_args = getattr(args, "app_args", None)
        app_args = shlex.split(raw_app_args) if raw_app_args else None
        e2e_records, e2e_log, e2e_warnings = runners.run_e2e_rss(
            release=release,
            trials=trials,
            quick=quick,
            app_binary=app_binary,
            app_args=app_args,
        )
        all_records.extend(e2e_records)
        if e2e_log:
            log_sections.append(e2e_log)
        all_warnings.extend(e2e_warnings)

    if include_swift:
        swift_records, swift_log, swift_warnings = runners.run_swift_console_bench(trials=trials)
        all_records.extend(swift_records)
        if swift_log:
            log_sections.append(swift_log)
        all_warnings.extend(swift_warnings)

    effective_suites = sorted({r.suite for r in all_records}) or suites
    artifact = RunArtifact(
        schema_version=CURRENT_SCHEMA_VERSION,
        run_id=run_id,
        profile=profile,
        trials=trials,
        quick=quick,
        suites=effective_suites,
        filter=filter_substr,
        host=host,
        records=all_records,
        warnings=all_warnings,
        command_info={
            "include_e2e": include_e2e,
            "include_swift": include_swift,
            "requested_suites": suites,
            "filter": filter_substr,
        },
    )

    run_dir = out_dir / run_id
    run_dir.mkdir(parents=True, exist_ok=True)
    results_path = run_dir / "results.json"
    raw_log_path = run_dir / "raw.log"
    artifact.save(results_path)
    raw_log_path.write_text("\n\n".join(log_sections) + ("\n" if log_sections else ""), encoding="utf-8")
    return artifact, results_path


def cmd_run(args: argparse.Namespace) -> int:
    artifact, results_path = _execute_run(args)
    run_dir = results_path.parent
    print(f"Saved {len(artifact.records)} record(s) to {results_path}")
    print(f"Raw log: {run_dir / 'raw.log'}")
    if artifact.warnings:
        for w in artifact.warnings:
            print(f"warning: {w}", file=sys.stderr)
    if getattr(args, "report", False):
        summary = ablation.analyze_ablation(artifact.records)
        md = report.render_full_report(artifact, summary)
        report_path = run_dir / "report.md"
        report_path.write_text(md, encoding="utf-8")
        print(f"Markdown report: {report_path}")
    return 0


def cmd_ablate(args: argparse.Namespace) -> int:
    if args.run:
        artifact, results_path = _execute_run(args)
        print(f"Run artifact: {results_path}", file=sys.stderr)
    elif args.results:
        artifact = RunArtifact.load(Path(args.results))
    else:
        print("error: provide <results.json> or pass --run", file=sys.stderr)
        return 2

    summary = ablation.analyze_ablation(
        artifact.records,
        seed=args.seed,
        n_boot=args.n_boot,
        n_perm=args.n_perm,
        alpha=args.alpha,
    )

    if args.json_out:
        out_json = Path(args.json_out)
        out_json.parent.mkdir(parents=True, exist_ok=True)
        out_json.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
        print(f"Ablation JSON: {out_json}")

    md = report.render_full_report(artifact, summary)
    if args.out:
        out_md = Path(args.out)
        out_md.parent.mkdir(parents=True, exist_ok=True)
        out_md.write_text(md, encoding="utf-8")
        print(f"Ablation report: {out_md}")
    elif not args.json_out:
        print(md)

    return 0


def cmd_compare(args: argparse.Namespace) -> int:
    base_path = _resolve_baseline_path(args.baseline, Path(args.baselines_dir))
    cand_path = Path(args.candidate)
    baseline = RunArtifact.load(base_path)
    candidate = RunArtifact.load(cand_path)

    diff = ablation.compare_runs(
        baseline,
        candidate,
        threshold_pct=args.threshold_pct,
        alpha=args.alpha,
        seed=args.seed,
        n_boot=args.n_boot,
        n_perm=args.n_perm,
    )

    if args.json_out:
        out_json = Path(args.json_out)
        out_json.parent.mkdir(parents=True, exist_ok=True)
        out_json.write_text(json.dumps(diff, indent=2) + "\n", encoding="utf-8")
        print(f"Comparison JSON: {out_json}")

    md = report.render_comparison_report(diff)
    if args.out:
        out_md = Path(args.out)
        out_md.parent.mkdir(parents=True, exist_ok=True)
        out_md.write_text(md, encoding="utf-8")
        print(f"Comparison report: {out_md}")
    elif not args.json_out:
        print(md)

    if diff["has_regression"] and not args.warn_only:
        return 2
    return 0


def cmd_report(args: argparse.Namespace) -> int:
    artifact = RunArtifact.load(Path(args.results))
    summary = ablation.analyze_ablation(
        artifact.records,
        seed=args.seed,
        n_boot=args.n_boot,
        n_perm=args.n_perm,
        alpha=args.alpha,
    )
    comparison: dict[str, Any] | None = None
    if args.baseline:
        base_path = _resolve_baseline_path(args.baseline, Path(args.baselines_dir))
        base_artifact = RunArtifact.load(base_path)
        comparison = ablation.compare_runs(
            base_artifact,
            artifact,
            threshold_pct=args.threshold_pct,
            alpha=args.alpha,
            seed=args.seed,
            n_boot=args.n_boot,
            n_perm=args.n_perm,
        )

    md = report.render_full_report(artifact, summary, comparison=comparison)
    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(md, encoding="utf-8")
        print(f"Report written to {out_path}")
    else:
        print(md)
    return 0


def cmd_baseline(args: argparse.Namespace) -> int:
    baselines_dir = Path(args.baselines_dir)
    if args.baseline_action == "save":
        src = RunArtifact.load(Path(args.results))
        baselines_dir.mkdir(parents=True, exist_ok=True)
        dest = baselines_dir / f"{args.name}.json"
        src.save(dest)
        print(f"Saved baseline `{args.name}` ({len(src.records)} records) -> {dest}")
        return 0

    if args.baseline_action == "list":
        if not baselines_dir.exists():
            print("(no saved baselines)")
            return 0
        files = sorted(baselines_dir.glob("*.json"))
        if not files:
            print("(no saved baselines)")
            return 0
        for f in files:
            try:
                art = RunArtifact.load(f)
                print(
                    f"{f.stem}\trun_id={art.run_id}\tprofile={art.profile}\t"
                    f"records={len(art.records)}\tcommit={art.host.git_commit[:12]}\t"
                    f"timestamp={art.host.timestamp_utc}"
                )
            except (OSError, json.JSONDecodeError, SchemaError) as exc:
                print(f"{f.stem}\tERROR: {exc}")
        return 0

    if args.baseline_action == "show":
        target = baselines_dir / f"{args.name}.json"
        if not target.exists():
            print(f"error: baseline `{args.name}` not found at {target}", file=sys.stderr)
            return 1
        art = RunArtifact.load(target)
        print(
            json.dumps(
                {
                    "name": args.name,
                    "path": str(target),
                    "run_id": art.run_id,
                    "profile": art.profile,
                    "trials": art.trials,
                    "quick": art.quick,
                    "suites": art.suites,
                    "record_count": len(art.records),
                    "host": art.host.to_dict(),
                },
                indent=2,
            )
        )
        return 0

    return 2


def _add_run_flags(parser: argparse.ArgumentParser) -> None:
    prof = parser.add_mutually_exclusive_group()
    prof.add_argument("--release", action="store_true", default=True, help="Build and run in --release profile (default)")
    prof.add_argument("--dev", action="store_true", default=False, help="Build and run in dev profile (smoke run)")
    parser.add_argument(
        "--suite",
        action="append",
        help="Suite(s) to run (repeatable or comma-separated): artwork, layout, library_view, state_cache, virtualization, upscale, e2e_rss, swift_console",
    )
    parser.add_argument("--filter", help="Substring filter passed directly to cargo test")
    parser.add_argument("--trials", type=int, default=1, help="Number of full benchmark trials to pool (default: 1)")
    parser.add_argument("--quick", action="store_true", help="Set MALTORIA_PERF_QUICK=1 for fast low-rep smoke runs")
    parser.add_argument("--include-e2e", action="store_true", help="Measure compiled test binary peak RSS via /usr/bin/time")
    parser.add_argument("--app-binary", help="Optional Maltoria binary path to measure under /usr/bin/time with isolated HOME")
    parser.add_argument("--app-args", help="Optional quoted argument string passed to --app-binary (default: '--print-library')")
    parser.add_argument("--include-swift", action="store_true", help="Compile and run scripts/bench-console-classification.swift")
    parser.add_argument("--out-dir", default=str(DEFAULT_OUT_DIR), help=f"Output root directory (default: {DEFAULT_OUT_DIR})")
    parser.add_argument("--run-id", help="Explicit run identifier (default: UTC timestamp + profile)")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="perf_eval.py",
        description="Maltoria performance evaluation, ablation, and regression gating CLI.",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    # run
    p_run = sub.add_parser("run", help="Run benchmarks and save structured results.json + raw.log")
    _add_run_flags(p_run)
    p_run.add_argument("--report", action="store_true", help="Also write report.md alongside results.json")
    p_run.set_defaults(func=cmd_run)

    # ablate
    p_ablate = sub.add_parser("ablate", help="Run ablation attribution, scaling, and trade-off analysis")
    p_ablate.add_argument("results", nargs="?", help="Path to results.json (omit if passing --run)")
    p_ablate.add_argument("--run", action="store_true", help="Execute benchmarks before running ablation analysis")
    _add_run_flags(p_ablate)
    p_ablate.add_argument("--out", help="Write Markdown report to this path")
    p_ablate.add_argument("--json-out", help="Write structured ablation analysis JSON to this path")
    p_ablate.add_argument("--seed", type=int, default=42, help="Deterministic RNG seed (default: 42)")
    p_ablate.add_argument("--n-boot", type=int, default=2000, help="Bootstrap resamples (default: 2000)")
    p_ablate.add_argument("--n-perm", type=int, default=2000, help="Permutation resamples (default: 2000)")
    p_ablate.add_argument("--alpha", type=float, default=0.05, help="Significance threshold alpha (default: 0.05)")
    p_ablate.set_defaults(func=cmd_ablate)

    # compare
    p_cmp = sub.add_parser("compare", help="Compare candidate results.json against a baseline (CI regression gate)")
    p_cmp.add_argument("baseline", help="Path to baseline results.json or saved baseline name")
    p_cmp.add_argument("candidate", help="Path to candidate results.json")
    p_cmp.add_argument("--threshold-pct", type=float, default=10.0, help="Practical regression threshold %% (default: 10.0)")
    p_cmp.add_argument("--alpha", type=float, default=0.05, help="Statistical significance alpha (default: 0.05)")
    p_cmp.add_argument("--seed", type=int, default=42, help="Deterministic RNG seed (default: 42)")
    p_cmp.add_argument("--n-boot", type=int, default=2000, help="Bootstrap resamples (default: 2000)")
    p_cmp.add_argument("--n-perm", type=int, default=2000, help="Permutation resamples (default: 2000)")
    p_cmp.add_argument("--out", help="Write Markdown comparison diff to this path")
    p_cmp.add_argument("--json-out", help="Write JSON comparison diff to this path")
    p_cmp.add_argument("--warn-only", action="store_true", help="Exit 0 even when regressions are detected")
    p_cmp.add_argument("--baselines-dir", default=str(DEFAULT_BASELINES_DIR), help="Directory for named baselines")
    p_cmp.set_defaults(func=cmd_compare)

    # report
    p_rep = sub.add_parser("report", help="Generate a Markdown performance report from results.json")
    p_rep.add_argument("results", help="Path to results.json")
    p_rep.add_argument("--baseline", help="Optional baseline results.json or saved baseline name for diff section")
    p_rep.add_argument("--out", help="Write Markdown report to this path (default: stdout)")
    p_rep.add_argument("--threshold-pct", type=float, default=10.0, help="Regression threshold %% when --baseline is set")
    p_rep.add_argument("--alpha", type=float, default=0.05, help="Significance alpha (default: 0.05)")
    p_rep.add_argument("--seed", type=int, default=42, help="Deterministic RNG seed (default: 42)")
    p_rep.add_argument("--n-boot", type=int, default=2000, help="Bootstrap resamples (default: 2000)")
    p_rep.add_argument("--n-perm", type=int, default=2000, help="Permutation resamples (default: 2000)")
    p_rep.add_argument("--baselines-dir", default=str(DEFAULT_BASELINES_DIR), help="Directory for named baselines")
    p_rep.set_defaults(func=cmd_report)

    # baseline
    p_base = sub.add_parser("baseline", help="Save, list, or inspect named performance baselines")
    p_base.add_argument("--baselines-dir", default=str(DEFAULT_BASELINES_DIR), help="Directory for named baselines")
    bsub = p_base.add_subparsers(dest="baseline_action", required=True)

    p_bsave = bsub.add_parser("save", help="Save a results.json as a named baseline")
    p_bsave.add_argument("results", help="Path to results.json")
    p_bsave.add_argument("--name", required=True, help="Baseline name (e.g. main-release)")
    p_bsave.add_argument("--baselines-dir", default=argparse.SUPPRESS, help="Directory for named baselines")
    p_bsave.set_defaults(func=cmd_baseline)

    p_blist = bsub.add_parser("list", help="List saved baselines")
    p_blist.add_argument("--baselines-dir", default=argparse.SUPPRESS, help="Directory for named baselines")
    p_blist.set_defaults(func=cmd_baseline)

    p_bshow = bsub.add_parser("show", help="Show metadata for a named baseline")
    p_bshow.add_argument("name", help="Baseline name")
    p_bshow.add_argument("--baselines-dir", default=argparse.SUPPRESS, help="Directory for named baselines")
    p_bshow.set_defaults(func=cmd_baseline)

    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(list(argv) if argv is not None else None)
    try:
        return int(args.func(args))
    except (SchemaError, FileNotFoundError, RuntimeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
