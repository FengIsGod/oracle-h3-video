#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../vendor/ejs"
version=0.9.0
if sha256sum --check --status SHA256SUMS; then
    exit 0
fi
if [[ ${1:-} != --github ]]; then
    echo "EJS $version missing or modified. Use --github to restore pinned assets." >&2
    exit 1
fi
tmp=$(mktemp -d)
trap 'rm -f "$tmp/core.min.js" "$tmp/lib.min.js"; rmdir "$tmp"' EXIT
for file in core.min.js lib.min.js; do
    curl --fail --silent --show-error --location --proto '=https' --retry 2 --max-time 45 \
        "https://github.com/yt-dlp/ejs/releases/download/$version/yt.solver.$file" -o "$tmp/$file"
done
checksums=$PWD/SHA256SUMS
(cd "$tmp" && sha256sum --check "$checksums")
install -m644 "$tmp/core.min.js" "$tmp/lib.min.js" .
