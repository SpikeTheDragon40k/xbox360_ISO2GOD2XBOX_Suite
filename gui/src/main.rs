//! Xbox 360 Suite: convert Xbox 360 ISOs to Games on Demand and manage them
//! on a modded console over FTP.

mod app;
mod aurora;
mod config;
mod console;
mod convert;
mod covers;
mod discovery;
mod jobs;
mod library;
mod packages;
mod progress;
mod saves;
mod storage;
mod updates;
mod xbox;

use eframe::egui;

fn main() -> eframe::Result {
    let icon = image::load_from_memory(include_bytes!("../assets/icon-256.png"))
        .ok()
        .map(|i| {
            let i = i.to_rgba8();
            egui::IconData {
                width: i.width(),
                height: i.height(),
                rgba: i.into_raw(),
            }
        });
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Xbox 360 Suite")
        .with_app_id("xbox360-suite")
        .with_inner_size([1100.0, 720.0])
        .with_min_inner_size([900.0, 600.0])
        .with_drag_and_drop(true);
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    eframe::run_native(
        "xbox360-suite",
        eframe::NativeOptions {
            viewport,
            ..Default::default()
        },
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
