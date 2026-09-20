use std::sync::Arc;

use explore_core::settings::Settings;
use explore_platform::Platform;

#[cfg(target_os = "macos")]
fn platform() -> Arc<dyn Platform> {
    Arc::new(explore_platform_macos::MacPlatform::new())
}

#[cfg(not(target_os = "macos"))]
compile_error!("Explore only has a macOS platform implementation so far");

fn main() -> eframe::Result {
    let platform = platform();
    let settings = Settings::load(&platform.config_dir().join("settings.json"));
    let start = std::env::args_os().nth(1).map(std::path::PathBuf::from);

    let [width, height] = settings.window_size.unwrap_or([1100.0, 700.0]);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Explore")
            .with_inner_size([width.max(600.0), height.max(400.0)])
            .with_min_inner_size([600.0, 400.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Explore",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            Ok(Box::new(explore_ui::ExploreApp::open(
                platform, ctx, start, settings,
            )))
        }),
    )
}
