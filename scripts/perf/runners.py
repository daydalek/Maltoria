"""Benchmark execution runners and host/toolchain metadata capture.

Runs:
- Rust GPUI performance & ablation tests (serially with `--test-threads=1`)
- End-to-end compiled test binary / app binary RSS & wall-clock benchmarks
  via `/usr/bin/time -l` (macOS) or `/usr/bin/time -v` (Linux) without Cargo overhead
- Optional Swift console log classification benchmark (`scripts/bench-console-classification.swift`)
"""

from __future__ import annotations

import datetime as _dt
import json
import os
import platform
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any, Callable, Sequence

from .schema import (
    HostMetadata,
    PerfRecord,
    merge_trial_records,
    parse_perf_output,
)

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
APP_MANIFEST = REPO_ROOT / "apps" / "whisky-gpui" / "Cargo.toml"
SWIFT_BENCH_SCRIPT = REPO_ROOT / "scripts" / "bench-console-classification.swift"

# Maps logical `--suite` names to Rust libtest substring filters.
SUITE_FILTER_MAP: dict[str, list[str]] = {
    "artwork": ["perf_artwork_"],
    "layout": ["perf_layout_"],
    "library_view": ["perf_library_"],
    "state_cache": ["perf_state_"],
    "virtualization": [
        "perf_virtual_",
        "perf_ambient_",
        "perf_lazy_",
    ],
    "upscale": ["perf_upscale_"],
}

RUST_SUITES = tuple(SUITE_FILTER_MAP.keys())

DEFAULT_E2E_WORKLOADS = (
    ("decode_backend", "perf_artwork_decode_backend"),
    ("layout_scaling", "perf_layout_scaling"),
    ("library_aggregations", "perf_library_aggregations"),
)

_MACOS_RSS_RE = re.compile(r"^\s*(\d+)\s+maximum resident set size\s*$", re.MULTILINE)
_MACOS_FOOTPRINT_RE = re.compile(r"^\s*(\d+)\s+peak memory footprint\s*$", re.MULTILINE)
_MACOS_REAL_RE = re.compile(r"^\s*([0-9]+(?:\.[0-9]+)?)\s+real\b", re.MULTILINE)

_LINUX_RSS_RE = re.compile(r"Maximum resident set size \(kbytes\):\s*(\d+)")
_LINUX_ELAPSED_RE = re.compile(r"Elapsed \(wall clock\) time.*?:\s*([0-9:.]+)")

_SWIFT_LINE_RE = re.compile(
    r"lines=(\d+)\s+bytes=(\d+)\s+mode=([A-Za-z0-9_.-]+)\s+median_ms=([0-9]+(?:\.[0-9]+)?)"
)


def _cmd_output(cmd: Sequence[str], *, cwd: Path | None = None) -> str | None:
    try:
        proc = subprocess.run(
            list(cmd),
            cwd=str(cwd) if cwd else None,
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if proc.returncode != 0:
        return None
    out = proc.stdout.strip()
    return out if out else None


def _detect_cpu_and_ram() -> tuple[str, int, int | None, float | None]:
    logical = os.cpu_count() or 1
    physical: int | None = None
    cpu_model = platform.processor() or platform.machine()
    ram_mib: float | None = None

    sys_name = platform.system().lower()
    if sys_name == "darwin":
        brand = _cmd_output(["sysctl", "-n", "machdep.cpu.brand_string"])
        if brand:
            cpu_model = brand
        phys = _cmd_output(["sysctl", "-n", "hw.physicalcpu"])
        if phys and phys.isdigit():
            physical = int(phys)
        mem = _cmd_output(["sysctl", "-n", "hw.memsize"])
        if mem and mem.isdigit():
            ram_mib = round(int(mem) / (1024 * 1024), 2)
    elif sys_name == "linux":
        try:
            cpuinfo = Path("/proc/cpuinfo").read_text(encoding="utf-8", errors="replace")
            for line in cpuinfo.splitlines():
                if line.lower().startswith("model name"):
                    _, val = line.split(":", 1)
                    cpu_model = val.strip()
                    break
        except OSError:
            pass
        try:
            meminfo = Path("/proc/meminfo").read_text(encoding="utf-8", errors="replace")
            for line in meminfo.splitlines():
                if line.startswith("MemTotal:"):
                    parts = line.split()
                    if len(parts) >= 2 and parts[1].isdigit():
                        ram_mib = round(int(parts[1]) / 1024.0, 2)
                    break
        except OSError:
            pass

    return cpu_model, logical, physical, ram_mib


def collect_host_metadata(repo_root: Path = REPO_ROOT) -> HostMetadata:
    """Capture host hardware, OS, git state, and toolchain versions."""
    cpu_model, logical, physical, ram_mib = _detect_cpu_and_ram()
    git_commit = _cmd_output(["git", "rev-parse", "HEAD"], cwd=repo_root) or "unknown"
    git_branch = _cmd_output(["git", "rev-parse", "--abbrev-ref", "HEAD"], cwd=repo_root) or "unknown"
    git_status = _cmd_output(["git", "status", "--porcelain"], cwd=repo_root)
    git_dirty = bool(git_status)

    rustc_ver = _cmd_output(["rustc", "--version"]) or "unavailable"
    cargo_ver = _cmd_output(["cargo", "--version"]) or "unavailable"
    swiftc_ver_raw = _cmd_output(["swiftc", "--version"])
    swiftc_ver = swiftc_ver_raw.splitlines()[0].strip() if swiftc_ver_raw else None

    return HostMetadata(
        timestamp_utc=_dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        hostname=socket.gethostname(),
        os_name=platform.system(),
        os_release=platform.release(),
        os_version=platform.version(),
        arch=platform.machine(),
        cpu_model=cpu_model,
        cpu_count_logical=logical,
        cpu_count_physical=physical,
        ram_mib=ram_mib,
        git_commit=git_commit,
        git_branch=git_branch,
        git_dirty=git_dirty,
        rustc_version=rustc_ver,
        cargo_version=cargo_ver,
        swiftc_version=swiftc_ver,
        python_version=platform.python_version(),
    )


def resolve_cargo_filters(suites: Sequence[str] | None, filter_substr: str | None) -> list[str]:
    """Build libtest positional filter arguments from `--suite` and `--filter`."""
    if filter_substr:
        return [filter_substr]
    if not suites:
        return ["perf_"]
    filters: list[str] = []
    for suite in suites:
        if suite in SUITE_FILTER_MAP:
            for flt in SUITE_FILTER_MAP[suite]:
                if flt not in filters:
                    filters.append(flt)
    return filters or ["perf_"]


def build_cargo_perf_command(
    *,
    manifest_path: Path = APP_MANIFEST,
    release: bool = True,
    suites: Sequence[str] | None = None,
    filter_substr: str | None = None,
) -> list[str]:
    """Construct the `cargo test` command for `#[ignore]`d perf benchmarks.

    Always enforces `--test-threads=1` so parallel test threads never contend
    on CPU or interleave `PERF_JSON|` stdout lines.
    """
    cmd = ["cargo", "test", "--locked", "--manifest-path", str(manifest_path)]
    if release:
        cmd.append("--release")
    cmd.append("--")
    cmd.extend(resolve_cargo_filters(suites, filter_substr))
    cmd.extend(["--ignored", "--nocapture", "--test-threads=1"])
    return cmd


def run_rust_perf(
    *,
    manifest_path: Path = APP_MANIFEST,
    release: bool = True,
    suites: Sequence[str] | None = None,
    filter_substr: str | None = None,
    trials: int = 1,
    quick: bool = False,
    runner: Callable[..., subprocess.CompletedProcess[str]] = subprocess.run,
) -> tuple[list[PerfRecord], str, list[str]]:
    """Run Rust perf tests for `trials` rounds and return `(records, raw_log, warnings)`."""
    rust_suites = [s for s in (suites or []) if s in SUITE_FILTER_MAP]
    if suites and not rust_suites and not filter_substr:
        # User only requested non-Rust suites (e.g. e2e_rss or swift_console).
        return [], "", []

    cmd = build_cargo_perf_command(
        manifest_path=manifest_path,
        release=release,
        suites=rust_suites or None,
        filter_substr=filter_substr,
    )
    env = dict(os.environ)
    if quick:
        env["MALTORIA_PERF_QUICK"] = "1"
    else:
        env.pop("MALTORIA_PERF_QUICK", None)

    trial_record_lists: list[list[PerfRecord]] = []
    log_chunks: list[str] = []
    warnings: list[str] = []

    num_trials = max(1, int(trials))
    for trial_idx in range(1, num_trials + 1):
        proc = runner(
            cmd,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        combined = f"=== rust trial {trial_idx}/{num_trials}: {' '.join(cmd)} ===\n"
        combined += proc.stdout or ""
        if proc.stderr:
            combined += "\n--- stderr ---\n" + proc.stderr
        log_chunks.append(combined)

        if proc.returncode != 0:
            raise RuntimeError(
                f"Rust perf command failed on trial {trial_idx}/{num_trials} (exit {proc.returncode}): "
                f"{' '.join(cmd)}\n{(proc.stderr or proc.stdout or '')[-2000:]}"
            )

        recs, parse_warnings = parse_perf_output(proc.stdout or "")
        warnings.extend(parse_warnings)
        if rust_suites:
            allowed = set(rust_suites)
            recs = [r for r in recs if r.suite in allowed]
        trial_record_lists.append(recs)

    merged = merge_trial_records(trial_record_lists)
    return merged, "\n".join(log_chunks), warnings


def extract_test_executable_from_cargo_json(stdout: str, package_name: str = "whisky-gpui") -> Path | None:
    """Parse `cargo test --no-run --message-format=json` output for the compiled test binary."""
    fallback_exe: Path | None = None
    for line in stdout.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        if msg.get("reason") != "compiler-artifact":
            continue
        exe = msg.get("executable")
        if not exe:
            continue
        profile = msg.get("profile") or {}
        if not profile.get("test"):
            continue
        target = msg.get("target") or {}
        name = str(target.get("name", ""))
        kind = target.get("kind") or []
        exe_path = Path(str(exe))
        if name == package_name and ("bin" in kind or "lib" in kind):
            return exe_path
        if fallback_exe is None:
            fallback_exe = exe_path
    return fallback_exe


def _parse_elapsed_hms(raw: str) -> float | None:
    """Parse `/usr/bin/time -v` elapsed string (`m:ss.ss` or `h:mm:ss`) into milliseconds."""
    parts = raw.strip().split(":")
    try:
        if len(parts) == 2:
            secs = int(parts[0]) * 60.0 + float(parts[1])
            return secs * 1000.0
        if len(parts) == 3:
            secs = int(parts[0]) * 3600.0 + int(parts[1]) * 60.0 + float(parts[2])
            return secs * 1000.0
        return float(raw) * 1000.0
    except ValueError:
        return None


def parse_time_output(stderr_text: str, *, os_name: str | None = None) -> dict[str, float | int | None]:
    """Parse `/usr/bin/time -l` (macOS) or `/usr/bin/time -v` (Linux) stderr output."""
    system = (os_name or platform.system()).lower()
    max_rss_bytes: int | None = None
    max_rss_mib: float | None = None
    peak_footprint_mib: float | None = None
    wall_ms: float | None = None

    if system == "darwin":
        m_rss = _MACOS_RSS_RE.search(stderr_text)
        if m_rss:
            max_rss_bytes = int(m_rss.group(1))
            max_rss_mib = max_rss_bytes / (1024.0 * 1024.0)
        m_fp = _MACOS_FOOTPRINT_RE.search(stderr_text)
        if m_fp:
            peak_footprint_mib = int(m_fp.group(1)) / (1024.0 * 1024.0)
        m_real = _MACOS_REAL_RE.search(stderr_text)
        if m_real:
            wall_ms = float(m_real.group(1)) * 1000.0
    else:
        m_rss = _LINUX_RSS_RE.search(stderr_text)
        if m_rss:
            kb = int(m_rss.group(1))
            max_rss_bytes = kb * 1024
            max_rss_mib = kb / 1024.0
        m_el = _LINUX_ELAPSED_RE.search(stderr_text)
        if m_el:
            wall_ms = _parse_elapsed_hms(m_el.group(1))

    return {
        "max_rss_bytes": max_rss_bytes,
        "max_rss_mib": max_rss_mib,
        "peak_footprint_mib": peak_footprint_mib,
        "wall_ms": wall_ms,
    }


def build_time_wrapper_command(target_cmd: Sequence[str], *, os_name: str | None = None) -> list[str]:
    """Wrap `target_cmd` with `/usr/bin/time -l` (macOS) or `/usr/bin/time -v` (Linux)."""
    system = (os_name or platform.system()).lower()
    flag = "-l" if system == "darwin" else "-v"
    return ["/usr/bin/time", flag, *target_cmd]


def run_e2e_rss(
    *,
    manifest_path: Path = APP_MANIFEST,
    release: bool = True,
    trials: int = 1,
    quick: bool = False,
    workloads: Sequence[tuple[str, str]] = DEFAULT_E2E_WORKLOADS,
    app_binary: Path | None = None,
    app_args: Sequence[str] | None = None,
    runner: Callable[..., subprocess.CompletedProcess[str]] = subprocess.run,
    os_name: str | None = None,
) -> tuple[list[PerfRecord], str, list[str]]:
    """Measure peak RSS & wall clock of the compiled test binary (and optional app binary)."""
    system = os_name or platform.system()
    time_bin = Path("/usr/bin/time")
    warnings: list[str] = []
    log_chunks: list[str] = []
    records: list[PerfRecord] = []

    if runner is subprocess.run and not time_bin.exists():
        warnings.append("/usr/bin/time not available; skipping e2e_rss suite.")
        return [], "", warnings

    # Step 1: compile test binary without running it so Cargo/rustc RSS is excluded.
    compile_cmd = [
        "cargo",
        "test",
        "--locked",
        "--manifest-path",
        str(manifest_path),
        "--no-run",
        "--message-format=json",
    ]
    if release:
        compile_cmd.insert(3, "--release")

    compile_proc = runner(compile_cmd, capture_output=True, text=True, check=False)
    log_chunks.append(f"=== e2e_rss compile: {' '.join(compile_cmd)} ===\n{compile_proc.stderr or ''}")
    if compile_proc.returncode != 0:
        raise RuntimeError(
            f"e2e_rss compile failed (exit {compile_proc.returncode}): {(compile_proc.stderr or '')[-1500:]}"
        )

    test_exe = extract_test_executable_from_cargo_json(compile_proc.stdout or "")
    if test_exe is None:
        warnings.append("Could not locate compiled whisky-gpui test executable from cargo JSON output.")
        return [], "\n".join(log_chunks), warnings

    env = dict(os.environ)
    if quick:
        env["MALTORIA_PERF_QUICK"] = "1"
    else:
        env.pop("MALTORIA_PERF_QUICK", None)

    num_trials = max(1, int(trials))
    profile_label = "release" if release else "dev"

    for label, test_filter in workloads:
        rss_samples: list[float] = []
        wall_samples: list[float] = []
        footprint_samples: list[float] = []
        max_bytes_samples: list[int] = []

        target_cmd = [
            str(test_exe),
            test_filter,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        wrapped = build_time_wrapper_command(target_cmd, os_name=system)

        for t_idx in range(1, num_trials + 1):
            t0 = time.perf_counter()
            proc = runner(wrapped, env=env, capture_output=True, text=True, check=False)
            elapsed_ms = (time.perf_counter() - t0) * 1000.0
            log_chunks.append(
                f"=== e2e_rss[{label}] trial {t_idx}/{num_trials}: {' '.join(wrapped)} ===\n"
                f"{proc.stderr or ''}"
            )
            if proc.returncode != 0:
                warnings.append(f"e2e_rss workload `{label}` exited {proc.returncode}; skipping trial {t_idx}.")
                continue
            parsed = parse_time_output(proc.stderr or "", os_name=system)
            if parsed["max_rss_mib"] is not None:
                rss_samples.append(float(parsed["max_rss_mib"]))
            if parsed["max_rss_bytes"] is not None:
                max_bytes_samples.append(int(parsed["max_rss_bytes"]))
            if parsed["peak_footprint_mib"] is not None:
                footprint_samples.append(float(parsed["peak_footprint_mib"]))
            wall_samples.append(float(parsed["wall_ms"]) if parsed["wall_ms"] is not None else elapsed_ms)

        if rss_samples:
            extra: dict[str, Any] = {
                "wall_ms": round(sum(wall_samples) / len(wall_samples), 3) if wall_samples else 0.0,
                "wall_ms_samples": wall_samples,
                "profile": profile_label,
                "workload_filter": test_filter,
                "rss_mib": round(sorted(rss_samples)[len(rss_samples) // 2], 3),
            }
            if max_bytes_samples:
                extra["max_rss_bytes"] = max(max_bytes_samples)
            if footprint_samples:
                extra["peak_footprint_mib"] = round(sum(footprint_samples) / len(footprint_samples), 3)
            records.append(
                PerfRecord.from_samples(
                    suite="e2e_rss",
                    case=f"e2e_rss_{label}",
                    ablation_group=f"e2e_rss_{label}",
                    variant=profile_label,
                    is_baseline=False,
                    params={"workload": label, "profile": profile_label},
                    unit="mib",
                    samples=rss_samples,
                    extra=extra,
                )
            )
        else:
            warnings.append(f"e2e_rss workload `{label}` produced no parsable RSS measurement.")

    # Optional isolated app binary hook (e.g., `--app-binary path/to/whisky-gpui --app-args "--print-library"`).
    if app_binary is not None:
        rss_samples = []
        wall_samples = []
        footprint_samples = []
        extra_args = list(app_args or ["--print-library"])
        with tempfile.TemporaryDirectory(prefix="maltoria-perf-app-") as tmpdir:
            iso_env = dict(env)
            iso_env["HOME"] = tmpdir
            iso_env["XDG_CONFIG_HOME"] = str(Path(tmpdir) / "config")
            iso_env["XDG_DATA_HOME"] = str(Path(tmpdir) / "data")
            iso_env["WHISKY_GPUI_STATE"] = str(Path(tmpdir) / "state.json")
            wrapped = build_time_wrapper_command([str(app_binary), *extra_args], os_name=system)
            for t_idx in range(1, num_trials + 1):
                t0 = time.perf_counter()
                proc = runner(wrapped, env=iso_env, capture_output=True, text=True, check=False)
                elapsed_ms = (time.perf_counter() - t0) * 1000.0
                log_chunks.append(
                    f"=== e2e_rss[app_binary] trial {t_idx}/{num_trials}: {' '.join(wrapped)} ===\n"
                    f"{proc.stderr or ''}"
                )
                parsed = parse_time_output(proc.stderr or "", os_name=system)
                if parsed["max_rss_mib"] is not None:
                    rss_samples.append(float(parsed["max_rss_mib"]))
                if parsed["peak_footprint_mib"] is not None:
                    footprint_samples.append(float(parsed["peak_footprint_mib"]))
                wall_samples.append(float(parsed["wall_ms"]) if parsed["wall_ms"] is not None else elapsed_ms)

        if rss_samples:
            extra = {
                "wall_ms": round(sum(wall_samples) / len(wall_samples), 3) if wall_samples else 0.0,
                "binary": str(app_binary),
                "args": extra_args,
                "rss_mib": round(sorted(rss_samples)[len(rss_samples) // 2], 3),
            }
            if footprint_samples:
                extra["peak_footprint_mib"] = round(sum(footprint_samples) / len(footprint_samples), 3)
            records.append(
                PerfRecord.from_samples(
                    suite="e2e_rss",
                    case="e2e_rss_app_binary",
                    ablation_group="e2e_rss_app_binary",
                    variant=Path(app_binary).name,
                    is_baseline=False,
                    params={"binary": Path(app_binary).name, "args": " ".join(extra_args)},
                    unit="mib",
                    samples=rss_samples,
                    extra=extra,
                )
            )
        else:
            warnings.append(f"app_binary `{app_binary}` produced no parsable RSS measurement.")

    return records, "\n".join(log_chunks), warnings


def parse_swift_console_output(text: str) -> list[dict[str, Any]]:
    """Parse stdout from `bench-console-classification.swift` into raw structured rows."""
    rows: list[dict[str, Any]] = []
    for line in text.splitlines():
        m = _SWIFT_LINE_RE.search(line)
        if not m:
            continue
        rows.append(
            {
                "lines": int(m.group(1)),
                "bytes": int(m.group(2)),
                "mode": m.group(3),
                "median_ms": float(m.group(4)),
            }
        )
    return rows


def run_swift_console_bench(
    *,
    script_path: Path = SWIFT_BENCH_SCRIPT,
    trials: int = 1,
    runner: Callable[..., subprocess.CompletedProcess[str]] = subprocess.run,
) -> tuple[list[PerfRecord], str, list[str]]:
    """Compile and run `scripts/bench-console-classification.swift` into `swift_console` records."""
    warnings: list[str] = []
    log_chunks: list[str] = []

    if runner is subprocess.run:
        if not script_path.exists():
            warnings.append(f"Swift benchmark script not found: {script_path}")
            return [], "", warnings
        if shutil.which("swiftc") is None:
            warnings.append("swiftc not found on PATH; skipping swift_console suite.")
            return [], "", warnings

    num_trials = max(1, int(trials))
    grouped: dict[tuple[int, int, str], list[float]] = {}
    order: list[tuple[int, int, str]] = []

    with tempfile.TemporaryDirectory(prefix="maltoria-swift-bench-") as tmpdir:
        exe_path = Path(tmpdir) / "bench-console-classification"
        compile_cmd = ["swiftc", "-O", str(script_path), "-o", str(exe_path)]
        comp = runner(compile_cmd, capture_output=True, text=True, check=False)
        log_chunks.append(f"=== swift_console compile: {' '.join(compile_cmd)} ===\n{comp.stderr or ''}")
        if comp.returncode != 0:
            warnings.append(f"swiftc compile failed (exit {comp.returncode}); skipping swift_console.")
            return [], "\n".join(log_chunks), warnings

        for t_idx in range(1, num_trials + 1):
            proc = runner([str(exe_path)], capture_output=True, text=True, check=False)
            log_chunks.append(f"=== swift_console trial {t_idx}/{num_trials} ===\n{proc.stdout or ''}{proc.stderr or ''}")
            if proc.returncode != 0:
                warnings.append(f"swift_console trial {t_idx} failed (exit {proc.returncode}).")
                continue
            for row in parse_swift_console_output(proc.stdout or ""):
                key = (row["lines"], row["bytes"], row["mode"])
                if key not in grouped:
                    grouped[key] = []
                    order.append(key)
                grouped[key].append(row["median_ms"])

    records: list[PerfRecord] = []
    for lines_count, byte_count, mode in order:
        samples = grouped[(lines_count, byte_count, mode)]
        records.append(
            PerfRecord.from_samples(
                suite="swift_console",
                case=f"console_classify_n{lines_count}__{mode}",
                ablation_group=f"console_classify_n{lines_count}",
                variant=mode,
                is_baseline=(mode == "current"),
                params={"lines": lines_count, "bytes": byte_count},
                unit="ms",
                samples=samples,
                extra={"trials": len(samples)},
            )
        )
    return records, "\n".join(log_chunks), warnings
