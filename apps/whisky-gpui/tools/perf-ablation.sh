#!/usr/bin/env bash
# Backwards-compatible wrapper for the Maltoria Performance Evaluation Framework.
#
# Delegates execution to `scripts/perf/perf_eval.py` (which enforces serial
# `--test-threads=1` execution for #[ignore]d perf benchmarks, captures full
# host/git/toolchain metadata, parses `PERF_JSON|` + legacy `PERF|`, and writes
# structured JSON + Markdown reports under gitignored `build/perf-results/`).
#
# Usage:
#   apps/whisky-gpui/tools/perf-ablation.sh                   # release, all perf_ suites
#   apps/whisky-gpui/tools/perf-ablation.sh --dev             # dev profile smoke run
#   apps/whisky-gpui/tools/perf-ablation.sh --dev --quick     # fast dev smoke (MALTORIA_PERF_QUICK=1)
#   apps/whisky-gpui/tools/perf-ablation.sh perf_decode       # substring filter (positional)
#   apps/whisky-gpui/tools/perf-ablation.sh --suite artwork   # run one logical suite
#   apps/whisky-gpui/tools/perf-ablation.sh --include-e2e --include-swift
#
# Full framework CLI (ablate / compare / report / baseline):
#   python3 scripts/perf/perf_eval.py --help
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$APP_DIR/../.." && pwd)"
PERF_CLI="$REPO_ROOT/scripts/perf/perf_eval.py"

PROFILE_FLAG="--release"
PROFILE_LABEL="release"
FILTER=""
OUT_DIR="$REPO_ROOT/build/perf-results"
RUN_ID=""
EXTRA_ARGS=()

while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help)
      exec python3 "$PERF_CLI" run --help
      ;;
    --dev)
      PROFILE_FLAG="--dev"
      PROFILE_LABEL="dev"
      shift
      ;;
    --release)
      PROFILE_FLAG="--release"
      PROFILE_LABEL="release"
      shift
      ;;
    --quick|--include-e2e|--include-swift)
      EXTRA_ARGS+=("$1")
      shift
      ;;
    --suite|--trials|--app-binary|--app-args)
      if [[ $# -lt 2 ]]; then
        echo "error: $1 requires an argument" >&2
        exit 2
      fi
      EXTRA_ARGS+=("$1" "$2")
      shift 2
      ;;
    --filter)
      if [[ $# -lt 2 ]]; then
        echo "error: --filter requires an argument" >&2
        exit 2
      fi
      FILTER="$2"
      shift 2
      ;;
    --out-dir)
      if [[ $# -lt 2 ]]; then
        echo "error: --out-dir requires an argument" >&2
        exit 2
      fi
      OUT_DIR="$2"
      shift 2
      ;;
    --run-id)
      if [[ $# -lt 2 ]]; then
        echo "error: --run-id requires an argument" >&2
        exit 2
      fi
      RUN_ID="$2"
      shift 2
      ;;
    --*)
      echo "error: unknown option '$1' (use 'python3 scripts/perf/perf_eval.py --help')" >&2
      exit 2
      ;;
    *)
      FILTER="$1"
      shift
      ;;
  esac
done

if [[ -z "$RUN_ID" ]]; then
  RUN_ID="$(date -u +%Y%m%d-%H%M%S)-${PROFILE_LABEL}"
fi

CMD=(python3 "$PERF_CLI" run "$PROFILE_FLAG" --out-dir "$OUT_DIR" --run-id "$RUN_ID" --report)
if [[ -n "$FILTER" ]]; then
  CMD+=(--filter "$FILTER")
fi
if [[ ${#EXTRA_ARGS[@]} -gt 0 ]]; then
  CMD+=("${EXTRA_ARGS[@]}")
fi

echo "== maltoria perf ablation =="
echo "profile: $PROFILE_LABEL  filter: ${FILTER:-<all perf_>}  run-id: $RUN_ID"

status=0
"${CMD[@]}" || status=$?

RUN_DIR="$OUT_DIR/$RUN_ID"
if [[ -f "$RUN_DIR/raw.log" ]]; then
  echo "--- PERF lines (legacy summary) ---"
  if command -v rg >/dev/null 2>&1; then
    rg '^PERF\|' "$RUN_DIR/raw.log" || echo "(no legacy PERF| lines captured)"
  else
    grep '^PERF|' "$RUN_DIR/raw.log" || echo "(no legacy PERF| lines captured)"
  fi
fi

echo "results: $RUN_DIR/results.json"
echo "report:  $RUN_DIR/report.md"
echo "raw log: $RUN_DIR/raw.log"
exit "$status"
