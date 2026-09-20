#!/usr/bin/env bash
# The UI, core and platform-trait crates must stay OS-agnostic: they may not list an
# OS-specific crate as a direct dependency (eframe pulls some in transitively; that's fine).
set -euo pipefail
cd "$(dirname "$0")/.."

banned='^(objc2|objc2-[a-z-]+|cocoa|core-foundation|core-graphics|windows|windows-[a-z]+|winapi|gtk|gdk|gdkx11|libc)[[:space:]]*(=|\.)'
status=0
for crate in explore-core explore-platform explore-ui; do
    if hits=$(grep -nE "$banned" "crates/$crate/Cargo.toml"); then
        echo "✘ $crate depends directly on an OS-specific crate:" >&2
        echo "$hits" >&2
        status=1
    fi
done
[ "$status" -eq 0 ] && echo "ok: explore-core, explore-platform, explore-ui have no direct OS-specific deps"
exit "$status"
