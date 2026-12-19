#!/usr/bin/env bash
# Verify a Swift 6 release archive and its detached signature before extracting.
set -euo pipefail
if [[ $# != 2 ]]; then
    echo "usage: verify-swift-archive.sh HTTPS_SWIFT_ARCHIVE_URL ARCHIVE_PATH" >&2
    exit 2
fi
url="$1"
archive="$2"
if [[ "$url" != https://download.swift.org/swift-6.*-release/*/*.tar.gz ]]; then
    echo "Expected a Swift 6 release archive from download.swift.org" >&2
    exit 2
fi
key="52BB7E3DE28A71BE22EC05FFEF80A866B47A981F"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
download=(curl --fail --silent --show-error --location --max-redirs 5 --proto "=https" --proto-redir "=https" --tlsv1.2 --connect-timeout 15 --max-time 900)
# Swift.org can return this ASCII key with HTTP Content-Encoding: gzip.
# Decode the transfer before checking the same pinned fingerprint.
"${download[@]}" --compressed https://www.swift.org/keys/release-key-swift-6.x.asc -o "$work/release.asc"
actual="$(gpg --batch --no-options --homedir "$work" --with-colons --show-keys "$work/release.asc" | awk -F: '$1=="pub"{count++; pending=1} $1=="fpr"&&pending{fpr=$10; pending=0} END{if(count==1)print fpr}')"
if [[ "$actual" != "$key" ]]; then
    echo "Swift public key did not match the pinned release fingerprint" >&2
    exit 1
fi
gpg --batch --no-options --homedir "$work" --dearmor --output "$work/trusted.gpg" "$work/release.asc"
"${download[@]}" "$url" -o "$work/swift.tar.gz"
"${download[@]}" "$url.sig" -o "$work/swift.tar.gz.sig"
gpgv --homedir "$work" --keyring "$work/trusted.gpg" "$work/swift.tar.gz.sig" "$work/swift.tar.gz"
mv -- "$work/swift.tar.gz" "$archive"
