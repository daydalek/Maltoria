#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Install the macOS host dependencies for building Maltoria's GPUI app.
# Idempotent: installed tools and caches are skipped on later runs.

set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="whisky-macos-gpui-arm64"
BIN_DIR="${MALTORIA_BIN_DIR:-$HOME/.local/bin}"
SWIFTFORMAT_VERSION="0.58.7"
XWIN_DIR="${XWIN_DIR:-$HOME/.cache/maltoria-xwin}"
NEEDS_PATH_FIX=0
TMP_DIR=""

log() { printf '==> %s\n' "$*"; }
ok() { printf '  ✓ %s\n' "$*"; }
warn() { printf '  ! %s\n' "$*" >&2; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }
cleanup() {
    if [[ -n "${TMP_DIR:-}" ]]; then
        rm -rf "$TMP_DIR"
    fi
}
trap cleanup EXIT

formula_installed() {
    brew list --formula "$1" >/dev/null 2>&1
}

python_supports_tomllib() {
    "$1" -c 'import tomllib' >/dev/null 2>&1
}

if [[ "$(uname -s)" != "Darwin" ]]; then
    die "this script is for macOS hosts; on Linux use apps/whisky-gpui/tools/install-linux-deps.sh"
fi
if [[ "$(uname -m)" != "arm64" ]]; then
    warn "the $TARGET target is intended for Apple Silicon (arm64) hosts"
fi

command -v brew >/dev/null 2>&1 || die "Homebrew is required: https://brew.sh"
command -v rustup >/dev/null 2>&1 || die "rustup is required: https://rustup.rs"
command -v cargo >/dev/null 2>&1 || die "no Rust toolchain found; run 'rustup default stable'"
command -v swift >/dev/null 2>&1 || die "Swift is required; install Xcode or the Command Line Tools"

log "Checking Homebrew build tools"
formulae=(cmake llvm lld ninja xwin mono swiftlint)
missing=()
for formula in "${formulae[@]}"; do
    if formula_installed "$formula"; then
        ok "$formula"
    else
        missing+=("$formula")
    fi
done
if [[ ${#missing[@]} -gt 0 ]]; then
    log "Installing missing Homebrew formulae: ${missing[*]}"
    HOMEBREW_NO_INSTALL_CLEANUP=1 brew install "${missing[@]}"
fi

log "Checking Python (needs tomllib, i.e. 3.11+)"
if command -v python3 >/dev/null 2>&1 && python_supports_tomllib python3; then
    PYTHON="$(command -v python3)"
    ok "python3 $("$PYTHON" -c 'import platform; print(platform.python_version())')"
else
    if ! formula_installed python@3.13; then
        log "Installing Homebrew python@3.13"
        HOMEBREW_NO_INSTALL_CLEANUP=1 brew install python@3.13
    fi
    PYTHON="$(brew --prefix python@3.13)/bin/python3.13"
    [[ -x "$PYTHON" ]] || die "python3.13 not found at $PYTHON"
    mkdir -p "$BIN_DIR"
    ln -sfn "$PYTHON" "$BIN_DIR/python3"
    hash -r 2>/dev/null || true
    if python_supports_tomllib python3; then
        ok "python3 -> $PYTHON"
    else
        warn "$BIN_DIR/python3 does not take precedence in PATH"
        NEEDS_PATH_FIX=1
    fi
fi

log "Checking SwiftFormat $SWIFTFORMAT_VERSION"
if command -v swiftformat >/dev/null 2>&1 &&
    [[ "$(swiftformat --version 2>/dev/null || true)" == "$SWIFTFORMAT_VERSION" ]]; then
    ok "SwiftFormat $SWIFTFORMAT_VERSION"
else
    mkdir -p "$BIN_DIR"
    TMP_DIR="$(mktemp -d)"
    log "Installing SwiftFormat $SWIFTFORMAT_VERSION to $BIN_DIR/swiftformat"
    curl -fsSL -o "$TMP_DIR/swiftformat.zip" \
        "https://github.com/nicklockwood/SwiftFormat/releases/download/$SWIFTFORMAT_VERSION/swiftformat.zip"
    unzip -q "$TMP_DIR/swiftformat.zip" -d "$TMP_DIR"
    install -m 755 "$TMP_DIR/swiftformat" "$BIN_DIR/swiftformat"
    rm -rf "$TMP_DIR"
    TMP_DIR=""
    hash -r 2>/dev/null || true
    if [[ "$(swiftformat --version 2>/dev/null || true)" == "$SWIFTFORMAT_VERSION" ]]; then
        ok "SwiftFormat $SWIFTFORMAT_VERSION"
    else
        warn "swiftformat in PATH is $(swiftformat --version 2>/dev/null || echo missing); expected $SWIFTFORMAT_VERSION"
        warn "put $BIN_DIR before the other swiftformat installs in PATH"
        NEEDS_PATH_FIX=1
    fi
fi

log "Checking Rust target and Cargo dependencies"
installed_targets="$(rustup target list --installed)"
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    if printf '%s\n' "$installed_targets" | grep -qx "$target"; then
        ok "$target"
    else
        rustup target add "$target"
        ok "$target"
    fi
done
env RUSTC_WRAPPER= cargo fetch --locked --manifest-path "$ROOT/apps/whisky-gpui/Cargo.toml"
ok "Cargo registry cache"

log "Checking Windows SDK/CRT cache for xwin"
"$PYTHON" - "$ROOT" "$XWIN_DIR" <<'PY'
import importlib.util
import sys
from pathlib import Path

root = Path(sys.argv[1])
xwin_dir = Path(sys.argv[2])
spec = importlib.util.spec_from_file_location(
    "maltoria_install_build_lunahook", root / "scripts/build-lunahook.py"
)
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)
builder.ensure_xwin(xwin_dir, ("x86", "x64"), accept_license=True)
PY
ok "xwin sysroot: $XWIN_DIR"

log "Verifying with build.sh doctor"
if ! "$PYTHON" "$ROOT/scripts/distribution/build.py" doctor "$TARGET"; then
    die "some build dependencies are still missing (see the checks above)"
fi

if [[ "$NEEDS_PATH_FIX" -ne 0 ]]; then
    printf '\nPATH needs updating: put %s before other tool directories, then restart the shell.\n' "$BIN_DIR" >&2
    exit 1
fi

printf '\nAll macOS build dependencies are ready. Build with:\n  ./build.sh run %s\n' "$TARGET"
