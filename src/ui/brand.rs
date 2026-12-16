//! Shared FlashCap brand assets used by the app window and system tray.

const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/flashcap-icon.png");

fn decoded_icon() -> image::RgbaImage {
    image::load_from_memory(APP_ICON_PNG)
        .expect("embedded FlashCap icon PNG is invalid")
        .into_rgba8()
}

pub fn app_icon_data() -> egui::IconData {
    let image = decoded_icon();
    egui::IconData {
        rgba: image.as_raw().clone(),
        width: image.width(),
        height: image.height(),
    }
}

pub fn tray_icon() -> Result<tray_icon::Icon, String> {
    let image = image::imageops::resize(
        &decoded_icon(),
        32,
        32,
        image::imageops::FilterType::Lanczos3,
    );
    tray_icon::Icon::from_rgba(image.into_raw(), 32, 32)
        .map_err(|error| format!("构造托盘图标失败: {error}"))
}
