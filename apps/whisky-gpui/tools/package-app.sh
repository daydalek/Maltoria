#!/usr/bin/env bash
# Package dist/Maltoria.app from the release builds of whisky-gpui and whisky-bridge.
#
# Layout:
#   dist/Maltoria.app/Contents/MacOS/whisky-gpui
#   dist/Maltoria.app/Contents/Resources/whisky-bridge
#   dist/Maltoria.app/Contents/Resources/AppIcon.icns
#   dist/Maltoria.app/Contents/Info.plist
#   (product branding: Maltoria; binary names keep the whisky-* namespace)
#
# The helper lives at Contents/Resources/whisky-bridge because that is where
# locate_helper() (apps/whisky-gpui/src/bridge/supervisor.rs) looks first,
# relative to the executable.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../../.." && pwd)"

APP_DIR="${WHISKY_GPUI_APP_DIR:-${REPO_ROOT}/dist/Maltoria.app}"
CONTENTS="${APP_DIR}/Contents"
ICONSET_SRC="${REPO_ROOT}/apps/whisky-gpui/resources/AppIcon.appiconset"

# Preserve previous artifacts before starting an expensive compilation.
if [[ -e "${APP_DIR}" || -L "${APP_DIR}" ]]; then
    echo "Choose a fresh WHISKY_GPUI_APP_DIR: ${APP_DIR}" >&2
    exit 1
fi

# Architecture mode: universal (arm64 + x86_64, default), arm64, or x86_64.
MACOS_ARCH="${WHISKY_MACOS_ARCH:-universal}"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-15.0}"

# Prefer rustup's cargo when cross-compiling so Homebrew's single-arch rust formula
# does not shadow rustup's multi-target sysroot.
CARGO_BIN="cargo"
if command -v rustup >/dev/null 2>&1; then
    RUSTUP_CARGO="$(rustup which cargo 2>/dev/null || true)"
    if [[ -n "${RUSTUP_CARGO}" && -x "${RUSTUP_CARGO}" ]]; then
        CARGO_BIN="${RUSTUP_CARGO}"
        export PATH="$(dirname "${RUSTUP_CARGO}"):${PATH}"
    fi
fi

# Release builds: Swift helper first, then the GPUI binary.
cargo_options=(--locked --release --jobs "${WHISKY_BUILD_JOBS:-4}")
if [[ "${WHISKY_BUILD_OFFLINE:-0}" == 1 ]]; then cargo_options+=(--offline); fi

resolve_swift_helper_dir() {
    local arch_args=("$@")
    local bin_path
    bin_path="$(swift build --package-path "${REPO_ROOT}/WhiskyBridge" -c release "${arch_args[@]}" --show-bin-path 2>/dev/null || true)"
    if [[ -n "${bin_path}" && -x "${bin_path}/whisky-bridge" ]]; then
        echo "${bin_path}"
        return 0
    fi
    for candidate in \
        "${REPO_ROOT}/WhiskyBridge/.build/out/Products/Release" \
        "${REPO_ROOT}/WhiskyBridge/.build/apple/Products/Release" \
        "${REPO_ROOT}/WhiskyBridge/.build/release" \
        "${REPO_ROOT}/WhiskyBridge/.build/${MACOS_ARCH}-apple-macosx/release"
    do
        if [[ -x "${candidate}/whisky-bridge" ]]; then
            echo "${candidate}"
            return 0
        fi
    done
    echo "Could not locate built whisky-bridge binary under ${REPO_ROOT}/WhiskyBridge/.build" >&2
    return 1
}

if [[ "${MACOS_ARCH}" == "universal" ]]; then
    swift build --package-path "${REPO_ROOT}/WhiskyBridge" -c release \
        --arch arm64 --arch x86_64 --jobs "${WHISKY_BUILD_JOBS:-4}"
    HELPER_DIR="$(resolve_swift_helper_dir --arch arm64 --arch x86_64)"
    HELPER_BIN="${HELPER_DIR}/whisky-bridge"

    env RUSTC_WRAPPER= "${CARGO_BIN}" build "${cargo_options[@]}" \
        --target aarch64-apple-darwin \
        --manifest-path "${REPO_ROOT}/apps/whisky-gpui/Cargo.toml"
    env RUSTC_WRAPPER= "${CARGO_BIN}" build "${cargo_options[@]}" \
        --target x86_64-apple-darwin \
        --manifest-path "${REPO_ROOT}/apps/whisky-gpui/Cargo.toml"
    GPUI_ARM64="${REPO_ROOT}/apps/whisky-gpui/target/aarch64-apple-darwin/release/whisky-gpui"
    GPUI_X86_64="${REPO_ROOT}/apps/whisky-gpui/target/x86_64-apple-darwin/release/whisky-gpui"
    test -x "${GPUI_ARM64}"
    test -x "${GPUI_X86_64}"
else
    swift build --package-path "${REPO_ROOT}/WhiskyBridge" -c release \
        --arch "${MACOS_ARCH}" --jobs "${WHISKY_BUILD_JOBS:-4}"
    HELPER_DIR="$(resolve_swift_helper_dir --arch "${MACOS_ARCH}")"
    HELPER_BIN="${HELPER_DIR}/whisky-bridge"

    RUST_TARGET="aarch64-apple-darwin"
    if [[ "${MACOS_ARCH}" == "x86_64" ]]; then
        RUST_TARGET="x86_64-apple-darwin"
    fi
    env RUSTC_WRAPPER= "${CARGO_BIN}" build "${cargo_options[@]}" \
        --target "${RUST_TARGET}" \
        --manifest-path "${REPO_ROOT}/apps/whisky-gpui/Cargo.toml"
    GPUI_BIN="${REPO_ROOT}/apps/whisky-gpui/target/${RUST_TARGET}/release/whisky-gpui"
    test -x "${GPUI_BIN}"
fi
test -x "${HELPER_BIN}"

# Assemble into the fresh destination.
mkdir -p "${CONTENTS}/MacOS" "${CONTENTS}/Resources"
if [[ "${MACOS_ARCH}" == "universal" ]]; then
    lipo -create "${GPUI_ARM64}" "${GPUI_X86_64}" -output "${CONTENTS}/MacOS/whisky-gpui"
else
    cp "${GPUI_BIN}" "${CONTENTS}/MacOS/whisky-gpui"
fi
cp "${HELPER_BIN}" "${CONTENTS}/Resources/whisky-bridge"
# Winetricks resolves these beside its executable. They are runtime tools, not
# SwiftPM resources, so the helper build does not carry them.
for resource in cabextract winetricks verbs.txt; do
    cp "${REPO_ROOT}/Libraries/${resource}" "${CONTENTS}/Resources/${resource}"
done
cp "${REPO_ROOT}/Libraries/WhiskyAudioTest.exe" "${CONTENTS}/Resources/WhiskyAudioTest.exe"
cp -R "${HELPER_DIR}/WhiskyKit_WhiskyKit.bundle" \
    "${CONTENTS}/Resources/WhiskyKit_WhiskyKit.bundle"
chmod +x "${CONTENTS}/MacOS/whisky-gpui" "${CONTENTS}/Resources/whisky-bridge" \
    "${CONTENTS}/Resources/cabextract" "${CONTENTS}/Resources/winetricks"

cp -R "${HELPER_DIR}/WhiskyCore_WhiskyCore.bundle" \
    "${CONTENTS}/Resources/WhiskyCore_WhiskyCore.bundle"

# Cover upscaling: a small Core ML helper plus the fixed-size tile model it
# loads. Both live beside the bridge so the app can find them relative to its
# own executable. The .mlpackage is the source; coremlcompiler turns it into the
# .mlmodelc Core ML actually opens.
UPSCALE_SRC="${REPO_ROOT}/apps/whisky-gpui/tools/realcugan-helper"
if [[ -d "${UPSCALE_SRC}" ]]; then
    if [[ "${MACOS_ARCH}" == "universal" ]]; then
        UPSCALE_TMP="$(mktemp -d)"
        xcrun swiftc -O -target "arm64-apple-macos${MACOSX_DEPLOYMENT_TARGET}" \
            "${UPSCALE_SRC}/main.swift" -o "${UPSCALE_TMP}/realcugan-helper-arm64"
        xcrun swiftc -O -target "x86_64-apple-macos${MACOSX_DEPLOYMENT_TARGET}" \
            "${UPSCALE_SRC}/main.swift" -o "${UPSCALE_TMP}/realcugan-helper-x86_64"
        lipo -create \
            "${UPSCALE_TMP}/realcugan-helper-arm64" \
            "${UPSCALE_TMP}/realcugan-helper-x86_64" \
            -output "${CONTENTS}/Resources/realcugan-helper"
        rm -rf "${UPSCALE_TMP}"
    else
        xcrun swiftc -O -target "${MACOS_ARCH}-apple-macos${MACOSX_DEPLOYMENT_TARGET}" \
            "${UPSCALE_SRC}/main.swift" -o "${CONTENTS}/Resources/realcugan-helper"
    fi
    mkdir -p "${CONTENTS}/Resources/coreml"
    xcrun coremlcompiler compile "${UPSCALE_SRC}/realcugan-384x384.mlpackage" \
        "${CONTENTS}/Resources/coreml" > /dev/null
    chmod +x "${CONTENTS}/Resources/realcugan-helper"
fi

cp "${REPO_ROOT}/LICENSE" "${CONTENTS}/Resources/LICENSE"
cp "${REPO_ROOT}/THIRD-PARTY-NOTICES.md" "${CONTENTS}/Resources/THIRD-PARTY-NOTICES.md"
if [[ -d "${REPO_ROOT}/ThirdParty" ]]; then
    mkdir -p "${CONTENTS}/Resources/ThirdParty"
    cp -R "${REPO_ROOT}/ThirdParty/"* "${CONTENTS}/Resources/ThirdParty/"
fi

# LunaHook capture payload: the bridge resolves LunaHook/<arch> beside its own
# executable (Contents/Resources/LunaHook). Release builds must provide the
# NativeLunaHook CI artifacts; local builds may omit them and capture reports
# capture_payload_unavailable.
if [[ -n "${MALTORIA_LUNAHOOK_ARTIFACTS:-}" ]]; then
    python3 "${REPO_ROOT}/scripts/stage-lunahook-payload.py" \
        --artifacts "${MALTORIA_LUNAHOOK_ARTIFACTS}" --output "${CONTENTS}/Resources/LunaHook"
elif [[ "${MALTORIA_REQUIRE_LUNAHOOK:-0}" == 1 ]]; then
    echo "MALTORIA_LUNAHOOK_ARTIFACTS is required for this build" >&2
    exit 1
else
    echo "warning: packaging without the LunaHook capture payload" >&2
fi

# Defaults for local builds; release workflows supply their own version and build number.
source "${REPO_ROOT}/apps/whisky-gpui/version.env"
VERSION="${WHISKY_VERSION:-${WHISKY_DEFAULT_VERSION}}"
BUILD="${BUILD_NUMBER:-${WHISKY_DEFAULT_BUILD}}"
: "${VERSION:?Missing default Whisky version}"
: "${BUILD:?Missing default Whisky build number}"
BUNDLE_ID="${WHISKY_BUNDLE_ID:-com.daydalek.Maltoria}"

cat > "${CONTENTS}/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleIdentifier</key>
	<string>${BUNDLE_ID}</string>
	<key>CFBundleName</key>
	<string>Maltoria</string>
	<key>CFBundleDisplayName</key>
	<string>Maltoria</string>
	<key>CFBundleExecutable</key>
	<string>whisky-gpui</string>
	<key>CFBundleIconFile</key>
	<string>AppIcon</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>${VERSION}</string>
	<key>CFBundleVersion</key>
	<string>${BUILD}</string>
	<key>LSMinimumSystemVersion</key>
	<string>15.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSHumanReadableCopyright</key>
	<string>Copyright © 2023–2026 Whisky &amp; Maltoria Contributors (GNU GPL v3.0 or later)</string>
</dict>
</plist>
PLIST

# Build AppIcon.icns from the SwiftUI appiconset PNGs.
ICONSET_BUILD="$(mktemp -d)/AppIcon.iconset"
mkdir -p "${ICONSET_BUILD}"
cp "${ICONSET_SRC}/16R64x1.png"   "${ICONSET_BUILD}/icon_16x16.png"
cp "${ICONSET_SRC}/16@2x.png"     "${ICONSET_BUILD}/icon_16x16@2x.png"
cp "${ICONSET_SRC}/32R64x1.png"   "${ICONSET_BUILD}/icon_32x32.png"
cp "${ICONSET_SRC}/32@2x.png"     "${ICONSET_BUILD}/icon_32x32@2x.png"
cp "${ICONSET_SRC}/128R128x1.png" "${ICONSET_BUILD}/icon_128x128.png"
cp "${ICONSET_SRC}/128@2x.png"    "${ICONSET_BUILD}/icon_128x128@2x.png"
cp "${ICONSET_SRC}/256R256x1.png" "${ICONSET_BUILD}/icon_256x256.png"
cp "${ICONSET_SRC}/256@2x.png"    "${ICONSET_BUILD}/icon_256x256@2x.png"
cp "${ICONSET_SRC}/512R512x1.png" "${ICONSET_BUILD}/icon_512x512.png"
cp "${ICONSET_SRC}/512@2x.png"    "${ICONSET_BUILD}/icon_512x512@2x.png"
iconutil -c icns "${ICONSET_BUILD}" -o "${CONTENTS}/Resources/AppIcon.icns"
rm -rf "$(dirname "${ICONSET_BUILD}")"

# Sign embedded executables, then the main app with entitlements.
for file in "${CONTENTS}/MacOS/whisky-gpui" "${CONTENTS}/Resources/whisky-bridge" "${CONTENTS}/Resources/cabextract" "${CONTENTS}/Resources/realcugan-helper"; do
    if [[ -f "$file" ]]; then
        codesign --force --sign - "$file"
    fi
done
ENTITLEMENTS="${REPO_ROOT}/apps/whisky-gpui/Maltoria.entitlements"
if [[ -f "${ENTITLEMENTS}" ]]; then
    codesign --force --sign - --entitlements "${ENTITLEMENTS}" "${APP_DIR}"
else
    codesign --force --sign - "${APP_DIR}"
fi
codesign --verify --deep --strict "${APP_DIR}"

# Strip a quarantine flag if one is present.
xattr -dr com.apple.quarantine "${APP_DIR}" 2>/dev/null || true

# Smoke check: helper discovery must find the bundled helper (read-only probe).
if [[ "${WHISKY_MANUAL_VERIFICATION:-0}" != 1 ]]; then
    "${CONTENTS}/MacOS/whisky-gpui" --print-bridge-status
fi

echo "Packaged ${APP_DIR}"
