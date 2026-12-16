#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod core;
mod platform;
mod ui;

use crate::app::FlashCapApp;
use crate::core::config::AppConfig;
use crate::platform::windows_util::{SingleInstanceGuard, enable_per_monitor_dpi_awareness};
use crate::ui::floating_dock::{DOCK_COLLAPSED_SIZE, DOCK_EXPANDED_SIZE};

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    enable_per_monitor_dpi_awareness();

    let open_settings_on_start = std::env::args().any(|a| a == "--open-settings");
    let single_instance = match SingleInstanceGuard::try_acquire() {
        Ok(g) => g,
        Err(msg) => {
            tracing::warn!("{msg}");
            return Ok(());
        }
    };

    let config = AppConfig::load();
    let initial_size = if config.ui.dock_collapsed {
        DOCK_COLLAPSED_SIZE
    } else {
        DOCK_EXPANDED_SIZE
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("FlashCap")
        .with_icon(crate::ui::brand::app_icon_data())
        .with_inner_size(initial_size)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_visible(config.ui.show_dock_on_startup);

    if let Some(pos) = config.ui.dock_pos {
        viewport = viewport.with_position(pos);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "FlashCap",
        options,
        Box::new(move |cc| {
            Ok(Box::new(FlashCapApp::new(
                cc,
                single_instance,
                config,
                open_settings_on_start,
            )))
        }),
    )
}
