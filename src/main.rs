#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod kit;
mod modules;

fn main() -> eframe::Result {
    // A second launch just brings the running Harmony to the front.
    if !kit::win::claim_single_instance() {
        return Ok(());
    }
    let args = app::LaunchArgs::parse();
    let icon = eframe::egui::IconData { rgba: kit::logo::render_rgba(64), width: 64, height: 64 };
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Harmony")
            .with_app_id("Harmony")
            .with_inner_size([1220.0, 800.0])
            .with_min_inner_size([940.0, 620.0])
            .with_icon(icon),
        persist_window: true,
        ..Default::default()
    };
    eframe::run_native("Harmony", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, args)))))
}
