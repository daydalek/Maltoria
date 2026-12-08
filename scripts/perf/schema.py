"""Schema, validation, parsing, and artifact serialization for Maltoria perf records.

Supports the primary `PERF_JSON|{...}` wire protocol (schema_version = 1) emitted by
Rust benchmarks as well as fallback parsing for legacy `PERF|<case>|<median>|<detail>` lines.
"""

from __future__ import annotations

import json
import math
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Iterable

from . import stats

CURRENT_SCHEMA_VERSION = 1

PERF_JSON_PREFIX = "PERF_JSON|"
LEGACY_PERF_PREFIX = "PERF|"

VALID_SUITES = frozenset(
    {
        "artwork",
        "layout",
        "library_view",
        "state_cache",
        "virtualization",
        "upscale",
        "e2e_rss",
        "swift_console",
    }
)

VALID_UNITS = frozenset(
    {
        "us",
        "ns",
        "ms",
        "bytes",
        "mib",
        "ratio",
        "covers_per_sec",
        "hit_rate",
        "count",
    }
)

HIGHER_IS_BETTER_UNITS = frozenset({"covers_per_sec", "hit_rate"})

REQUIRED_FIELDS = (
    "schema_version",
    "suite",
    "case",
    "ablation_group",
    "variant",
    "is_baseline",
    "params",
    "unit",
    "samples",
    "median",
    "mean",
    "stddev",
    "p95",
    "p99",
    "min",
    "max",
    "extra",
)

_KV_TOKEN_RE = re.compile(r"([A-Za-z0-9_.-]+)=([^\s]+)")


class SchemaError(ValueError):
    """Raised when a PERF_JSON record or run artifact violates schema_version = 1."""


def _require_finite_number(value: Any, field_name: str, case_hint: str = "") -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise SchemaError(f"{case_hint}field `{field_name}` must be a finite number, got {type(value).__name__}")
    val = float(value)
    if not math.isfinite(val):
        raise SchemaError(f"{case_hint}field `{field_name}` must be finite, got {value!r}")
    return val


@dataclass
class PerfRecord:
    """Single benchmark measurement record matching schema_version = 1 (17 top-level fields)."""

    schema_version: int
    suite: str
    case: str
    ablation_group: str
    variant: str
    is_baseline: bool
    params: dict[str, Any]
    unit: str
    samples: list[float]
    median: float
    mean: float
    stddev: float
    p95: float
    p99: float
    min: float
    max: float
    extra: dict[str, Any] = field(default_factory=dict)

    @property
    def higher_is_better(self) -> bool:
        override = self.extra.get("higher_is_better")
        if isinstance(override, bool):
            return override
        return self.unit in HIGHER_IS_BETTER_UNITS

    @property
    def skipped(self) -> bool:
        return bool(self.extra.get("skipped", False))

    @property
    def skip_reason(self) -> str:
        reason = self.extra.get("skip_reason")
        return str(reason) if reason is not None else ""

    def to_dict(self) -> dict[str, Any]:
        return {
            "schema_version": self.schema_version,
            "suite": self.suite,
            "case": self.case,
            "ablation_group": self.ablation_group,
            "variant": self.variant,
            "is_baseline": self.is_baseline,
            "params": self.params,
            "unit": self.unit,
            "samples": self.samples,
            "median": self.median,
            "mean": self.mean,
            "stddev": self.stddev,
            "p95": self.p95,
            "p99": self.p99,
            "min": self.min,
            "max": self.max,
            "extra": self.extra,
        }

    @classmethod
    def from_samples(
        cls,
        *,
        suite: str,
        case: str,
        ablation_group: str,
        variant: str,
        is_baseline: bool,
        params: dict[str, Any],
        unit: str,
        samples: Iterable[float],
        extra: dict[str, Any] | None = None,
        schema_version: int = CURRENT_SCHEMA_VERSION,
    ) -> "PerfRecord":
        sample_list = [float(x) for x in samples]
        summary = stats.summary_stats(sample_list)
        rec = cls(
            schema_version=schema_version,
            suite=suite,
            case=case,
            ablation_group=ablation_group,
            variant=variant,
            is_baseline=bool(is_baseline),
            params=dict(params),
            unit=unit,
            samples=sample_list,
            median=summary["median"],
            mean=summary["mean"],
            stddev=summary["stddev"],
            p95=summary["p95"],
            p99=summary["p99"],
            min=summary["min"],
            max=summary["max"],
            extra=dict(extra or {}),
        )
        rec.validate()
        return rec

    @classmethod
    def from_dict(cls, data: dict[str, Any], *, strict_suite: bool = False) -> "PerfRecord":
        if not isinstance(data, dict):
            raise SchemaError(f"record must be a JSON object, got {type(data).__name__}")
        missing = [f for f in REQUIRED_FIELDS if f not in data]
        if missing:
            raise SchemaError(f"missing required fields: {', '.join(missing)}")

        case_val = data["case"]
        case_hint = f"[{case_val}] " if isinstance(case_val, str) and case_val else ""

        schema_version = data["schema_version"]
        if isinstance(schema_version, bool) or not isinstance(schema_version, int):
            raise SchemaError(f"{case_hint}schema_version must be an integer")
        if schema_version != CURRENT_SCHEMA_VERSION:
            raise SchemaError(
                f"{case_hint}unsupported schema_version={schema_version} (expected {CURRENT_SCHEMA_VERSION})"
            )

        for str_field in ("suite", "case", "ablation_group", "variant", "unit"):
            if not isinstance(data[str_field], str) or not data[str_field].strip():
                raise SchemaError(f"{case_hint}field `{str_field}` must be a non-empty string")

        if strict_suite and data["suite"] not in VALID_SUITES:
            raise SchemaError(f"{case_hint}unknown suite `{data['suite']}`")
        if data["unit"] not in VALID_UNITS:
            raise SchemaError(f"{case_hint}unknown unit `{data['unit']}` (valid: {sorted(VALID_UNITS)})")

        if not isinstance(data["is_baseline"], bool):
            raise SchemaError(f"{case_hint}field `is_baseline` must be a bool")
        if not isinstance(data["params"], dict):
            raise SchemaError(f"{case_hint}field `params` must be a JSON object")
        if not isinstance(data["extra"], dict):
            raise SchemaError(f"{case_hint}field `extra` must be a JSON object")
        if not isinstance(data["samples"], list):
            raise SchemaError(f"{case_hint}field `samples` must be a list of numbers")

        samples = [_require_finite_number(x, "samples[]", case_hint) for x in data["samples"]]
        skipped = bool(data["extra"].get("skipped", False))
        if not skipped and not samples:
            raise SchemaError(f"{case_hint}non-skipped record must contain at least one sample")

        rec = cls(
            schema_version=schema_version,
            suite=data["suite"],
            case=data["case"],
            ablation_group=data["ablation_group"],
            variant=data["variant"],
            is_baseline=data["is_baseline"],
            params=dict(data["params"]),
            unit=data["unit"],
            samples=samples,
            median=_require_finite_number(data["median"], "median", case_hint),
            mean=_require_finite_number(data["mean"], "mean", case_hint),
            stddev=_require_finite_number(data["stddev"], "stddev", case_hint),
            p95=_require_finite_number(data["p95"], "p95", case_hint),
            p99=_require_finite_number(data["p99"], "p99", case_hint),
            min=_require_finite_number(data["min"], "min", case_hint),
            max=_require_finite_number(data["max"], "max", case_hint),
            extra=dict(data["extra"]),
        )
        return rec

    def validate(self, *, strict_suite: bool = False) -> None:
        """Validate this record's fields against schema_version = 1."""
        PerfRecord.from_dict(self.to_dict(), strict_suite=strict_suite)


@dataclass
class HostMetadata:
    """Host, git, and toolchain environment metadata captured at run time."""

    timestamp_utc: str
    hostname: str
    os_name: str
    os_release: str
    os_version: str
    arch: str
    cpu_model: str
    cpu_count_logical: int
    cpu_count_physical: int | None
    ram_mib: float | None
    git_commit: str
    git_branch: str
    git_dirty: bool
    rustc_version: str
    cargo_version: str
    swiftc_version: str | None
    python_version: str

    def to_dict(self) -> dict[str, Any]:
        return {
            "timestamp_utc": self.timestamp_utc,
            "hostname": self.hostname,
            "os_name": self.os_name,
            "os_release": self.os_release,
            "os_version": self.os_version,
            "arch": self.arch,
            "cpu_model": self.cpu_model,
            "cpu_count_logical": self.cpu_count_logical,
            "cpu_count_physical": self.cpu_count_physical,
            "ram_mib": self.ram_mib,
            "git_commit": self.git_commit,
            "git_branch": self.git_branch,
            "git_dirty": self.git_dirty,
            "rustc_version": self.rustc_version,
            "cargo_version": self.cargo_version,
            "swiftc_version": self.swiftc_version,
            "python_version": self.python_version,
        }

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "HostMetadata":
        return cls(
            timestamp_utc=str(data.get("timestamp_utc", "")),
            hostname=str(data.get("hostname", "")),
            os_name=str(data.get("os_name", "")),
            os_release=str(data.get("os_release", "")),
            os_version=str(data.get("os_version", "")),
            arch=str(data.get("arch", "")),
            cpu_model=str(data.get("cpu_model", "")),
            cpu_count_logical=int(data.get("cpu_count_logical", 0) or 0),
            cpu_count_physical=(
                int(data["cpu_count_physical"]) if data.get("cpu_count_physical") is not None else None
            ),
            ram_mib=float(data["ram_mib"]) if data.get("ram_mib") is not None else None,
            git_commit=str(data.get("git_commit", "")),
            git_branch=str(data.get("git_branch", "")),
            git_dirty=bool(data.get("git_dirty", False)),
            rustc_version=str(data.get("rustc_version", "")),
            cargo_version=str(data.get("cargo_version", "")),
            swiftc_version=str(data["swiftc_version"]) if data.get("swiftc_version") is not None else None,
            python_version=str(data.get("python_version", "")),
        )


@dataclass
class RunArtifact:
    """Persisted benchmark run artifact (`results.json`)."""

    schema_version: int
    run_id: str
    profile: str
    trials: int
    quick: bool
    suites: list[str]
    filter: str | None
    host: HostMetadata
    records: list[PerfRecord]
    warnings: list[str] = field(default_factory=list)
    command_info: dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> dict[str, Any]:
        return {
            "schema_version": self.schema_version,
            "run_id": self.run_id,
            "profile": self.profile,
            "trials": self.trials,
            "quick": self.quick,
            "suites": list(self.suites),
            "filter": self.filter,
            "host": self.host.to_dict(),
            "records": [r.to_dict() for r in self.records],
            "warnings": list(self.warnings),
            "command_info": dict(self.command_info),
        }

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "RunArtifact":
        if not isinstance(data, dict):
            raise SchemaError("run artifact must be a JSON object")
        version = data.get("schema_version")
        if version != CURRENT_SCHEMA_VERSION:
            raise SchemaError(f"unsupported artifact schema_version={version} (expected {CURRENT_SCHEMA_VERSION})")
        records_raw = data.get("records")
        if not isinstance(records_raw, list):
            raise SchemaError("run artifact `records` must be a list")
        return cls(
            schema_version=int(version),
            run_id=str(data.get("run_id", "")),
            profile=str(data.get("profile", "release")),
            trials=int(data.get("trials", 1)),
            quick=bool(data.get("quick", False)),
            suites=[str(s) for s in data.get("suites", [])],
            filter=str(data["filter"]) if data.get("filter") is not None else None,
            host=HostMetadata.from_dict(data.get("host", {})),
            records=[PerfRecord.from_dict(item) for item in records_raw],
            warnings=[str(w) for w in data.get("warnings", [])],
            command_info=dict(data.get("command_info", {})),
        )

    def save(self, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(self.to_dict(), indent=2, sort_keys=False) + "\n", encoding="utf-8")

    @classmethod
    def load(cls, path: Path) -> "RunArtifact":
        raw = json.loads(path.read_text(encoding="utf-8"))
        return cls.from_dict(raw)


def _infer_legacy_suite(case: str) -> str:
    lower = case.lower()
    if any(k in lower for k in ("decode", "edge", "evict", "slot", "prefetch", "parallel", "notify", "fingerprint")):
        return "artwork"
    if any(k in lower for k in ("pack", "layout", "shelf", "classic", "timeline", "stagger")):
        return "layout"
    if any(k in lower for k in ("view_cache", "memo", "cached_")):
        return "state_cache"
    if any(k in lower for k in ("virtual", "ambient", "lazy_menu")):
        return "virtualization"
    if any(k in lower for k in ("upscale", "valid_cached_png", "cover_queue")):
        return "upscale"
    return "library_view"


def _parse_scalar(raw: str) -> Any:
    if raw.lower() == "true":
        return True
    if raw.lower() == "false":
        return False
    try:
        return int(raw)
    except ValueError:
        pass
    try:
        val = float(raw)
        if math.isfinite(val):
            return val
    except ValueError:
        pass
    return raw


def parse_legacy_perf_line(line: str) -> PerfRecord | None:
    """Parse a legacy `PERF|<case>|<median_micros>|<detail>` line into a PerfRecord."""
    stripped = line.strip()
    if not stripped.startswith(LEGACY_PERF_PREFIX):
        return None
    parts = stripped.split("|", 3)
    if len(parts) < 3:
        return None
    case = parts[1].strip()
    if not case:
        return None
    try:
        median = float(parts[2].strip())
    except ValueError:
        return None
    detail = parts[3].strip() if len(parts) > 3 else ""
    extra: dict[str, Any] = {"legacy_format": True}
    if detail:
        extra["detail"] = detail
        for match in _KV_TOKEN_RE.finditer(detail):
            key, val = match.group(1), match.group(2)
            extra[key] = _parse_scalar(val)
    if detail.startswith("skipped") or extra.get("skipped") is True:
        extra["skipped"] = True
        extra.setdefault("skip_reason", detail)
    suite = _infer_legacy_suite(case)
    samples = [] if extra.get("skipped") else [median]
    return PerfRecord.from_samples(
        suite=suite,
        case=case,
        ablation_group=f"legacy_{case}",
        variant="legacy",
        is_baseline=False,
        params={},
        unit="us",
        samples=samples,
        extra=extra,
    )


def parse_perf_output(
    text: str,
    *,
    strict_suite: bool = False,
) -> tuple[list[PerfRecord], list[str]]:
    """Parse stdout/stderr text for `PERF_JSON|` records, falling back to `PERF|` if none exist.

    Returns `(records, warnings)`. When any `PERF_JSON|` record is present in the output,
    legacy `PERF|` lines emitted alongside them are ignored to prevent double-counting.
    """
    json_records: list[PerfRecord] = []
    legacy_records: list[PerfRecord] = []
    warnings: list[str] = []

    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.strip()
        if not line:
            continue
        if line.startswith(PERF_JSON_PREFIX):
            payload = line[len(PERF_JSON_PREFIX) :].strip()
            try:
                obj = json.loads(payload)
            except json.JSONDecodeError as exc:
                raise SchemaError(f"line {line_no}: invalid JSON after {PERF_JSON_PREFIX}: {exc}") from exc
            rec = PerfRecord.from_dict(obj, strict_suite=strict_suite)
            json_records.append(rec)
        elif line.startswith(LEGACY_PERF_PREFIX):
            rec = parse_legacy_perf_line(line)
            if rec is not None:
                legacy_records.append(rec)
            else:
                warnings.append(f"line {line_no}: ignored malformed legacy PERF line: {line[:120]}")

    if json_records:
        return json_records, warnings
    if legacy_records:
        warnings.append(
            f"No {PERF_JSON_PREFIX} lines found; fell back to {len(legacy_records)} legacy {LEGACY_PERF_PREFIX} records."
        )
        return legacy_records, warnings
    return [], warnings


def merge_trial_records(trial_record_lists: list[list[PerfRecord]]) -> list[PerfRecord]:
    """Merge records across multiple trials by joining on `case` and pooling raw samples.

    Preserves first-seen case ordering. Skipped records stay skipped if all trials skipped.
    """
    ordered_cases: list[str] = []
    grouped: dict[str, list[PerfRecord]] = {}
    for trial_records in trial_record_lists:
        for rec in trial_records:
            if rec.case not in grouped:
                ordered_cases.append(rec.case)
                grouped[rec.case] = []
            grouped[rec.case].append(rec)

    merged: list[PerfRecord] = []
    for case in ordered_cases:
        recs = grouped[case]
        if len(recs) == 1:
            merged.append(recs[0])
            continue
        first = recs[0]
        all_samples: list[float] = []
        trial_medians: list[float] = []
        merged_extra = dict(first.extra)
        non_skipped = [r for r in recs if not r.skipped]
        for r in non_skipped:
            all_samples.extend(r.samples)
            trial_medians.append(r.median)
        if not non_skipped:
            merged_extra["skipped"] = True
            merged_extra["trials"] = len(recs)
            merged.append(
                PerfRecord(
                    schema_version=first.schema_version,
                    suite=first.suite,
                    case=first.case,
                    ablation_group=first.ablation_group,
                    variant=first.variant,
                    is_baseline=first.is_baseline,
                    params=dict(first.params),
                    unit=first.unit,
                    samples=[],
                    median=0.0,
                    mean=0.0,
                    stddev=0.0,
                    p95=0.0,
                    p99=0.0,
                    min=0.0,
                    max=0.0,
                    extra=merged_extra,
                )
            )
            continue

        # Average numeric scalar extras across trials where sensible while preserving metadata.
        numeric_extra_keys = [
            k
            for k, v in first.extra.items()
            if isinstance(v, (int, float)) and not isinstance(v, bool)
        ]
        for key in numeric_extra_keys:
            vals = [
                float(r.extra[key])
                for r in non_skipped
                if key in r.extra and isinstance(r.extra[key], (int, float)) and not isinstance(r.extra[key], bool)
            ]
            if vals:
                merged_extra[key] = stats.median(vals)
        merged_extra["trials"] = len(recs)
        merged_extra["trial_medians"] = trial_medians

        merged.append(
            PerfRecord.from_samples(
                schema_version=first.schema_version,
                suite=first.suite,
                case=first.case,
                ablation_group=first.ablation_group,
                variant=first.variant,
                is_baseline=first.is_baseline,
                params=dict(first.params),
                unit=first.unit,
                samples=all_samples,
                extra=merged_extra,
            )
        )
    return merged
