#!/usr/bin/env bash
# Build Explore.app: a double-clickable macOS bundle with its own icon and Dock name.
#
#   scripts/bundle.sh            build in release mode and create target/bundle/Explore.app
#   scripts/bundle.sh --debug    use the debug build (faster to produce)
#
# The app is ad-hoc signed, which is enough to run on the machine that built it. Sharing it
# with others needs a Developer ID signature and notarization.
set -euo pipefail
cd "$(dirname "$0")/.."

profile=release
cargo_flag=--release
if [ "${1:-}" = "--debug" ]; then profile=debug; cargo_flag=; fi

# The window/Dock icon is embedded in the binary, so refresh it before compiling. The output is
# deterministic, so this changes the tracked file only when make_icon.py itself changed.
python3 scripts/make_icon.py --png crates/explore-app/assets/icon.png

cargo build $cargo_flag -p explore-app

app=target/bundle/Explore.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "target/$profile/explore" "$app/Contents/MacOS/Explore"
cp LICENSE "$app/Contents/Resources/LICENSE"

# The bundle icon (what macOS shows for the app when it isn't running): draw the PNGs, then
# let macOS assemble the .icns.
iconset="$(mktemp -d)/Explore.iconset"
python3 scripts/make_icon.py "$iconset"
iconutil -c icns "$iconset" -o "$app/Contents/Resources/Explore.icns"

version=$(cargo pkgid -p explore-app | sed 's/.*#//; s/.*@//')
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Explore</string>
    <key>CFBundleDisplayName</key><string>Explore</string>
    <key>CFBundleIdentifier</key><string>dev.alp.explore</string>
    <key>CFBundleExecutable</key><string>Explore</string>
    <key>CFBundleIconFile</key><string>Explore</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${version}</string>
    <key>CFBundleVersion</key><string>${version}</string>
    <key>LSMinimumSystemVersion</key><string>12.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
    <key>NSHumanReadableCopyright</key><string>Copyright © 2026 ozkl. Released under the MIT License.</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
PLIST

codesign --force --sign - --deep "$app" >/dev/null
codesign --verify --deep --strict "$app"
echo "Built $app"
