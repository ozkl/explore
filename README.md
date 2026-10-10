# Explore

An Explorer-style file manager built with Rust and egui.

## Linux desktop installation

```bash
./install-linux.sh
```

Builds the release binary and installs it to `~/.local/bin`, with a desktop
launcher and icon under `${XDG_DATA_HOME:-~/.local/share}`. The `explore.desktop`
entry matches the window app ID so Wayland can display Explore's icon.
Restart Explore after installing, then launch it from your application menu.

## Windows executable

Build with the Rust MSVC toolchain and Visual Studio Build Tools, including
the Windows SDK:

```powershell
cargo build --release -p explore-app
```

`target/release/explore.exe` embeds the icon for Explorer and shortcuts.
The build script compiles `crates/explore-app/assets/explore.ico` using the
Windows resource compiler. Windows GNU cross-builds need MinGW's resource compiler.
App windows use the existing embedded PNG icon.

After changing the PNG artwork, regenerate the Windows icon with ImageMagick:

```bash
magick crates/explore-app/assets/icon.png -define icon:auto-resize=256,128,64,48,32,16 crates/explore-app/assets/explore.ico
```

## macOS app bundle

```bash
scripts/bundle.sh
```

Creates `target/bundle/Explore.app` with its existing macOS icon.
