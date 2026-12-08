#!/usr/bin/env bash
# Clean regeneratable build artifacts and caches in the Maltoria repository.
# Safe by default: preserves tracked files (including dist/pages/) and prompts
# before deleting unless --yes/-y is passed.

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

DRY_RUN=0
ASSUME_YES=0
CLEAN_RUST=0
CLEAN_SWIFT=0
CLEAN_BUILD=0
CLEAN_MISC=0
CLEAN_SCREENSHOTS=0
ANY_SCOPE=0

usage() {
    cat <<'EOF'
Usage: scripts/clean.sh [OPTIONS]

Clean regeneratable build outputs and local caches in Maltoria.
With no scope flags, cleans --rust, --swift, --build, and --misc.

Scope options:
  --rust          Clean Rust Cargo target/ directories
  --swift         Clean SwiftPM .build/ and .swiftpm/ directories
  --build         Clean build/, DerivedData/, and dist/* (preserving dist/pages/)
  --misc          Clean __pycache__, xcuserdata, and generated helper .exe files
  --screenshots   Clean apps/whisky-gpui/screenshots/
  --all           Clean all of the above (including --screenshots)

Behavior options:
  -n, --dry-run   Show what would be removed and disk space without deleting
  -y, --yes       Skip interactive confirmation prompt
  -h, --help      Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --rust)        CLEAN_RUST=1; ANY_SCOPE=1 ;;
        --swift)       CLEAN_SWIFT=1; ANY_SCOPE=1 ;;
        --build)       CLEAN_BUILD=1; ANY_SCOPE=1 ;;
        --misc)        CLEAN_MISC=1; ANY_SCOPE=1 ;;
        --screenshots) CLEAN_SCREENSHOTS=1; ANY_SCOPE=1 ;;
        --all)
            CLEAN_RUST=1
            CLEAN_SWIFT=1
            CLEAN_BUILD=1
            CLEAN_MISC=1
            CLEAN_SCREENSHOTS=1
            ANY_SCOPE=1
            ;;
        -n|--dry-run)  DRY_RUN=1 ;;
        -y|--yes)      ASSUME_YES=1 ;;
        -h|--help)     usage; exit 0 ;;
        *)
            echo "Error: unknown option '$1'" >&2
            usage >&2
            exit 2
            ;;
    esac
    shift
done

if [[ $ANY_SCOPE -eq 0 ]]; then
    CLEAN_RUST=1
    CLEAN_SWIFT=1
    CLEAN_BUILD=1
    CLEAN_MISC=1
fi

# Verify we are at the Maltoria repo root before touching anything.
if [[ ! -f "$ROOT/apps/whisky-gpui/Cargo.toml" || ! -d "$ROOT/WhiskyBridge" ]]; then
    echo "Error: expected Maltoria repository root at '$ROOT'" >&2
    exit 1
fi

TARGETS=()

add_if_exists() {
    local path="$1"
    if [[ -e "$path" || -L "$path" ]]; then
        TARGETS+=("$path")
    fi
}

shopt -s nullglob

if [[ $CLEAN_RUST -eq 1 ]]; then
    add_if_exists "$ROOT/target"
    for dir in "$ROOT"/apps/*/target "$ROOT"/crates/*/target; do
        add_if_exists "$dir"
    done
fi

if [[ $CLEAN_SWIFT -eq 1 ]]; then
    add_if_exists "$ROOT/.build"
    add_if_exists "$ROOT/.swiftpm"
    for dir in "$ROOT"/*/.build "$ROOT"/*/.swiftpm; do
        add_if_exists "$dir"
    done
fi

if [[ $CLEAN_BUILD -eq 1 ]]; then
    add_if_exists "$ROOT/build"
    add_if_exists "$ROOT/DerivedData"
    if [[ -d "$ROOT/dist" ]]; then
        for entry in "$ROOT"/dist/*; do
            # dist/pages/ is tracked in git (published website/appcast/Wine manifest).
            if [[ "$(basename -- "$entry")" == "pages" ]]; then
                continue
            fi
            add_if_exists "$entry"
        done
    fi
fi

if [[ $CLEAN_MISC -eq 1 ]]; then
    add_if_exists "$ROOT/scripts/WhiskyAudioTest.exe"
    add_if_exists "$ROOT/scripts/wine-process-helper/WhiskyProcessHelper.exe"
    for dir in "$ROOT"/scripts/__pycache__ "$ROOT"/*.xcodeproj/xcuserdata "$ROOT"/*.xcodeproj/project.xcworkspace/xcuserdata "$ROOT"/*.xcworkspace/xcuserdata; do
        add_if_exists "$dir"
    done
    while IFS= read -r pycache; do
        [[ -n "$pycache" ]] && add_if_exists "$pycache"
    done < <(find "$ROOT/scripts" -mindepth 2 -maxdepth 4 -type d -name "__pycache__" 2>/dev/null || true)
fi

if [[ $CLEAN_SCREENSHOTS -eq 1 ]]; then
    add_if_exists "$ROOT/apps/whisky-gpui/screenshots"
fi

shopt -u nullglob

if [[ ${#TARGETS[@]} -eq 0 ]]; then
    echo "Nothing to clean."
    exit 0
fi

# Deduplicate while preserving order.
DEDUPED=()
for item in "${TARGETS[@]}"; do
    seen=0
    for existing in "${DEDUPED[@]+"${DEDUPED[@]}"}"; do
        if [[ "$existing" == "$item" ]]; then
            seen=1
            break
        fi
    done
    if [[ $seen -eq 0 ]]; then
        DEDUPED+=("$item")
    fi
done
TARGETS=("${DEDUPED[@]}")

format_kb() {
    awk -v kb="$1" 'BEGIN {
        if (kb >= 1048576) printf "%.2f GB", kb / 1048576.0;
        else if (kb >= 1024) printf "%.1f MB", kb / 1024.0;
        else printf "%d KB", kb;
    }'
}

TOTAL_KB=0
echo "Targets to clean under $ROOT:"
for path in "${TARGETS[@]}"; do
    kb="$(du -sk "$path" 2>/dev/null | awk '{print $1}')"
    kb="${kb:-0}"
    TOTAL_KB=$((TOTAL_KB + kb))
    rel="${path#"$ROOT/"}"
    printf "  %-10s  %s\n" "$(format_kb "$kb")" "$rel"
done
echo "Total reclaimable: $(format_kb "$TOTAL_KB")"

if [[ $DRY_RUN -eq 1 ]]; then
    echo "(dry-run: no files were deleted)"
    exit 0
fi

if [[ $ASSUME_YES -ne 1 ]]; then
    printf "Proceed with deletion? [y/N] "
    read -r reply
    case "$reply" in
        y|Y|yes|YES) ;;
        *)
            echo "Aborted."
            exit 0
            ;;
    esac
fi

for path in "${TARGETS[@]}"; do
    rm -rf -- "$path"
done

echo "Cleaned $(format_kb "$TOTAL_KB")."
