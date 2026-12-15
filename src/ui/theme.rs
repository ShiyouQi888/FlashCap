use crate::platform::windows_util::find_system_cjk_font_bytes;
use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Style, Visuals};
use std::sync::Arc;

pub fn setup_fonts_and_style(ctx: &egui::Context) {
    // 加载 Windows 系统微软雅黑/黑体以保证中文 UI 与文字标注无乱码
    if let Some(font_bytes) = find_system_cjk_font_bytes() {
        let mut fonts = FontDefinitions::default();
        fonts.font_data.insert(
            "cjk_system".to_owned(),
            Arc::new(FontData::from_owned(font_bytes)),
        );
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "cjk_system".to_owned());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push("cjk_system".to_owned());
        ctx.set_fonts(fonts);
    }

    let mut style = Style::default();
    let mut visuals = Visuals::dark();
    visuals.window_fill = Color32::from_rgba_unmultiplied(24, 24, 28, 242);
    visuals.panel_fill = Color32::from_rgba_unmultiplied(24, 24, 28, 242);
    visuals.window_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(72, 74, 84, 220));
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(42, 44, 52);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(58, 62, 76);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.bg_fill = Color32::from_rgb(59, 130, 246);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);
    visuals.selection.bg_fill = Color32::from_rgb(59, 130, 246);
    style.visuals = visuals;
    ctx.set_style_of(egui::Theme::Dark, style);
    ctx.set_theme(egui::Theme::Dark);
}
