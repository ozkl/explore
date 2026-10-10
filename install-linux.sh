#!/usr/bin/env bash
# Build and install Explore and its desktop icon for the current Linux user.
set -euo pipefail

if [[ "$(uname)" != "Linux" ]]; then
    echo "install-linux.sh only runs on Linux" >&2
    exit 1
fi

cd "$(dirname "$0")"
cargo build --release -p explore-app

data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
bin_dir="$HOME/.local/bin"
binary="${CARGO_TARGET_DIR:-target}/release/explore"
install -Dm755 "$binary" "$bin_dir/explore"
install -Dm644 crates/explore-app/assets/icon.png "$data_dir/icons/hicolor/512x512/apps/explore.png"
install -Dm644 crates/explore-app/assets/explore.desktop "$data_dir/applications/explore.desktop"

# Use an absolute, quoted path so launching does not depend on the desktop's PATH.
# Desktop Entry values escape backslashes twice (value parsing, then Exec parsing).
exec_path="${bin_dir//\\/\\\\\\\\}/explore"
exec_path="${exec_path//\"/\\\\\"}"
exec_path="${exec_path//\$/\\\\\$}"
exec_path="${exec_path//\`/\\\\\`}"
exec_path="${exec_path//%/%%}"
# An absolute icon path also works when the desktop has a stale theme cache.
icon_path="$data_dir/icons/hicolor/512x512/apps/explore.png"
icon_path="${icon_path//\\/\\\\}"
icon_path="${icon_path//$'\n'/\\n}"
icon_path="${icon_path//$'\r'/\\r}"
icon_path="${icon_path//$'\t'/\\t}"
while IFS= read -r line; do
    if [[ "$line" == Exec=* ]]; then
        printf 'Exec="%s"\n' "$exec_path"
    elif [[ "$line" == Icon=* ]]; then
        printf 'Icon=%s\n' "$icon_path"
    else
        printf '%s\n' "$line"
    fi
done < crates/explore-app/assets/explore.desktop > "$data_dir/applications/explore.desktop.tmp"
mv "$data_dir/applications/explore.desktop.tmp" "$data_dir/applications/explore.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$data_dir/applications"
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache --ignore-theme-index "$data_dir/icons/hicolor"
fi
# KDE keeps its own application menu cache, separate from GTK's icon cache.
if command -v kbuildsycoca6 >/dev/null 2>&1; then
    kbuildsycoca6 --noincremental
elif command -v kbuildsycoca5 >/dev/null 2>&1; then
    kbuildsycoca5 --noincremental
fi
echo "Installed Explore. Launch it from your application menu, or run $bin_dir/explore."
