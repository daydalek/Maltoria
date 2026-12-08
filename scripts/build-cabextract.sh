#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail
project="$(cd "$(dirname "$0")/.." && pwd -P)"
work="${1:?Usage: build-cabextract.sh FRESH_WORK_DIRECTORY}"
test ! -e "$work" || { echo 'Build directory must be fresh' >&2; exit 1; }
python3 "$project/scripts/check-third-party.py"
mkdir -p "$work"
build_slice() {
  local arch="$1"
  local slice_dir="$work/build-$arch"
  mkdir -p "$slice_dir"
  tar -xzf "$project/ThirdParty/sources/cabextract-1.11.tar.gz" -C "$slice_dir"
  (
    cd "$slice_dir/cabextract-1.11"
    env -u CC -u CXX /bin/sh ./configure --disable-dependency-tracking \
      CC=/usr/bin/clang CFLAGS="-O2 -arch $arch -mmacosx-version-min=15.0" \
      LDFLAGS="-arch $arch -mmacosx-version-min=15.0"
    make -j4
    if [ "$arch" = "$(uname -m)" ]; then
      make check
    fi
  )
}

build_slice arm64
build_slice x86_64

lipo -create \
  "$work/build-arm64/cabextract-1.11/cabextract" \
  "$work/build-x86_64/cabextract-1.11/cabextract" \
  -output "$work/cabextract"
chmod +x "$work/cabextract"
"$work/cabextract" --version
archs="$(lipo -archs "$work/cabextract")"
echo "Built cabextract architectures: $archs"
case " $archs " in
  *" arm64 "*) ;;
  *) echo "Missing arm64 slice in cabextract" >&2; exit 1 ;;
esac
case " $archs " in
  *" x86_64 "*) ;;
  *) echo "Missing x86_64 slice in cabextract" >&2; exit 1 ;;
esac
