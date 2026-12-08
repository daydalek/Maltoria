#!/usr/bin/env bash
# Perf ablation runner for the GPUI library optimizations.
#
# Runs the #[ignore]d perf_ablation suites in artwork.rs / library_layout.rs /
# library_view.rs (plus the two regular analytic tests) and prints every
# `PERF|<case>|<median_micros>|<detail>` line for tabulation.
#
# Usage:
#   apps/whisky-gpui/tools/perf-ablation.sh              # release, all cases
#   apps/whisky-gpui/tools/perf-ablation.sh --dev        # dev profile smoke run
#   apps/whisky-gpui/tools/perf-ablation.sh perf_decode  # substring filter
#
# Release is the default because dev-profile timings are not representative;
# the first release build (thin LTO) takes several minutes. Full logs land in
# $TMPDIR/maltoria-perf-ablation-<timestamp>.log (also printed at the end).
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
PROFILE_ARG="--release"
FILTER="perf_"
for arg in "$@"; do
  case "$arg" in
    --dev) PROFILE_ARG="" ;;
    --release) PROFILE_ARG="--release" ;;
    *) FILTER="$arg" ;;
  esac
done

LOG="${TMPDIR:-/tmp}/maltoria-perf-ablation-$(date +%Y%m%d-%H%M%S).log"
echo "== maltoria perf ablation =="
echo "profile: ${PROFILE_ARG:-dev}  filter: $FILTER  log: $LOG"

run_case() {
  local label="$1"; shift
  echo "-- $label"
  cargo test --locked --manifest-path "$APP_DIR/Cargo.toml" $PROFILE_ARG "$@" 2>&1 | tee -a "$LOG"
  return ${PIPESTATUS[0]}
}

status=0
run_case "analytic: edge buckets" \
  edge_buckets_never_exceed_pow2_bytes -- --nocapture || status=$?
run_case "analytic: pack equivalence" \
  pack_fast_matches_reference_pack -- --nocapture || status=$?
run_case "perf matrices" \
  "$FILTER" -- --ignored --nocapture || status=$?

echo "--- PERF lines (median micros) ---"
grep '^PERF|' "$LOG" || echo "(no PERF lines captured)"
echo "full log: $LOG"
exit "$status"