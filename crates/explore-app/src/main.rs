// Without this, the binary is a Windows *console* subsystem app by default: launching it
// pops up a console window alongside (briefly in front of) the actual GUI window. A no-op
// on every other target, so it's not `cfg`-gated.
#![windows_subsystem = "windows"]

use std::sync::Arc;

use explore_core::settings::Settings;
use explore_platform::{Platform, WindowArgs};

#[cfg(target_os = "macos")]
fn platform() -> Arc<dyn Platform> {
    Arc::new(explore_platform_macos::MacPlatform::new())
}

#[cfg(target_os = "windows")]
fn platform() -> Arc<dyn Platform> {
    Arc::new(explore_platform_windows::WindowsPlatform::new())
}

#[cfg(target_os = "linux")]
fn platform() -> Arc<dyn Platform> {
    Arc::new(explore_platform_linux::LinuxPlatform::new())
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
compile_error!("Explore has no Platform implementation for this OS");

/// The window/Dock icon: the same folder as the app bundle's icon. Without one, eframe
/// puts its own logo in the Dock. `scripts/make_icon.py --png` writes the file.
fn window_icon() -> Option<eframe::egui::IconData> {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).ok()
}

/// The window: last session's size, the minimum size, the icon, and `position` if given (the
/// top-left corner, for a window opened from another one).
fn viewport(settings: &Settings, position: Option<[f32; 2]>) -> eframe::egui::ViewportBuilder {
    let [width, height] = settings.window_size.unwrap_or([1100.0, 700.0]);
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_app_id("explore")
        .with_title("Explore")
        .with_inner_size([width.max(600.0), height.max(400.0)])
        .with_min_inner_size([600.0, 400.0]);
    if let Some(position) = position {
        viewport = viewport.with_position(position);
    }
    match window_icon() {
        Some(icon) => viewport.with_icon(icon),
        None => viewport,
    }
}

fn main() -> eframe::Result {
    let platform = platform();
    let settings = Settings::load(&platform.config_dir().join("settings.json"));
    // `explore [--secondary] [--position=X,Y] [-- FOLDER]`; see `WindowArgs`.
    let args = WindowArgs::parse(std::env::args_os().skip(1));

    let options = eframe::NativeOptions {
        viewport: viewport(&settings, args.position),
        ..Default::default()
    };
    eframe::run_native(
        "Explore",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            Ok(Box::new(explore_ui::ExploreApp::open(
                platform,
                ctx,
                args.start,
                settings,
                !args.secondary,
            )))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_window_icon_decodes_and_is_not_blank() {
        let icon = window_icon().expect("assets/icon.png is a valid PNG");
        assert_eq!((icon.width, icon.height), (512, 512));
        assert_eq!(icon.rgba.len(), 512 * 512 * 4);
        let alpha = |x: usize, y: usize| icon.rgba[(y * 512 + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0, "the canvas corner is empty");
        assert_eq!(alpha(256, 256), 255, "the folder is opaque");
        // The tile is padded like Apple's icon grid (about 80% of the canvas), so the Dock
        // draws it the same size as other apps' icons; inside the padding it is opaque.
        assert_eq!(alpha(256, 20), 0, "padding above the tile");
        assert_eq!(
            alpha(256, 70),
            255,
            "the tile itself is opaque out to its edge"
        );
        assert_eq!(alpha(20, 256), 0, "padding to the left of the tile");
    }

    #[test]
    fn the_main_window_is_given_the_icon_so_eframe_does_not_use_its_own_logo() {
        let icon = viewport(&Settings::default(), None)
            .icon
            .expect("without one eframe shows its own logo in the Dock");
        assert_eq!((icon.width, icon.height), (512, 512));
    }

    #[test]
    fn the_window_size_is_restored_but_never_smaller_than_the_minimum() {
        let settings = Settings {
            window_size: Some([300.0, 200.0]),
            ..Settings::default()
        };
        assert_eq!(
            viewport(&settings, None).inner_size,
            Some([600.0, 400.0].into())
        );
    }

    #[test]
    fn a_window_opened_from_another_is_placed_where_it_was_told() {
        let settings = Settings::default();
        assert_eq!(
            viewport(&settings, None).position,
            None,
            "otherwise the system decides"
        );
        assert_eq!(
            viewport(&settings, Some([130.0, 110.0])).position,
            Some([130.0, 110.0].into())
        );
    }
}
