use crate::platform::windows_util::find_system_cjk_font_bytes;
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Shadow, Stroke, Style, TextStyle,
    Visuals,
};
use std::sync::Arc;

// ───────────────────────── 统一设计令牌（暗色） ─────────────────────────

/// 面板 / 卡片底色
pub const BG_PANEL: Color32 = Color32::from_rgb(24, 26, 33);
/// 设置中心等大窗的侧边栏底色
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(20, 22, 29);
/// 内容卡片底色（比面板略亮，形成层级）
pub const BG_SURFACE: Color32 = Color32::from_rgb(28, 31, 40);
/// 卡片内整行悬停底色
pub const BG_SURFACE_HOVER: Color32 = Color32::from_rgb(34, 38, 50);
/// 输入框 / 分段控件等内嵌控件底色
pub const BG_INSET: Color32 = Color32::from_rgb(19, 21, 28);
/// 次级控件底色（按钮默认）
pub const BG_CARD: Color32 = Color32::from_rgb(36, 40, 51);
/// 悬停底色
pub const BG_HOVER: Color32 = Color32::from_rgb(51, 57, 73);
/// 按下底色
pub const BG_PRESSED: Color32 = Color32::from_rgb(62, 69, 88);

/// 边框
pub const BORDER: Color32 = Color32::from_rgb(60, 66, 84);
/// 弱边框
pub const BORDER_SOFT: Color32 = Color32::from_rgb(45, 49, 62);

/// 主文字
pub const TEXT: Color32 = Color32::from_rgb(235, 238, 245);
/// 次级文字
pub const TEXT_DIM: Color32 = Color32::from_rgb(158, 166, 184);
/// 辅助说明 / 分组标题（对比度高于 TEXT_FAINT，低于 TEXT_DIM）
pub const TEXT_MUTED: Color32 = Color32::from_rgb(128, 136, 156);
/// 禁用文字
pub const TEXT_FAINT: Color32 = Color32::from_rgb(100, 107, 124);

/// 品牌强调色
pub const ACCENT: Color32 = Color32::from_rgb(59, 130, 246);
/// 强调色悬停
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(96, 165, 250);
/// 强调色淡底（选中态）
pub const ACCENT_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(59, 130, 246, 46);
/// 强调色描边
pub const ACCENT_BORDER: Color32 = Color32::from_rgb(72, 118, 210);

/// 危险 / 录制
pub const DANGER: Color32 = Color32::from_rgb(239, 68, 68);
/// 成功
pub const SUCCESS: Color32 = Color32::from_rgb(52, 211, 153);
/// 警告
pub const WARNING: Color32 = Color32::from_rgb(251, 191, 36);

/// 浮层（工具栏 / 悬浮坞）半透明底色
pub fn surface_alpha(alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(24, 26, 33, alpha)
}

pub fn setup_fonts_and_style(ctx: &egui::Context) {
    // 加载 Windows 系统中文黑体，保证中文 UI 与文字标注无乱码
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

    visuals.dark_mode = true;
    visuals.window_fill = BG_PANEL;
    visuals.panel_fill = BG_PANEL;
    visuals.faint_bg_color = Color32::from_rgb(28, 31, 40);
    visuals.extreme_bg_color = Color32::from_rgb(14, 16, 21);
    visuals.code.bg_color = Color32::from_rgb(28, 31, 40);
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.window_shadow = Shadow::NONE;
    visuals.popup_shadow = Shadow::NONE;

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SOFT);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(7);

    visuals.widgets.inactive.bg_fill = BG_CARD;
    visuals.widgets.inactive.weak_bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SOFT);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);

    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.active.weak_bg_fill = ACCENT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_BORDER);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(7);

    visuals.widgets.open.bg_fill = BG_HOVER;
    visuals.widgets.open.weak_bg_fill = BG_HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, ACCENT_BORDER);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.open.corner_radius = CornerRadius::same(7);

    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.hyperlink_color = ACCENT_HOVER;
    visuals.warn_fg_color = WARNING;
    visuals.error_fg_color = DANGER;

    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.interact_size = egui::vec2(32.0, 28.0);
    style.spacing.combo_width = 140.0;
    style.spacing.menu_margin = egui::Margin::same(6);
    style.spacing.window_margin = egui::Margin::same(10);
    style.interaction.selectable_labels = true;

    style.text_styles.insert(TextStyle::Heading, egui::FontId::proportional(19.0));
    style.text_styles.insert(TextStyle::Body, egui::FontId::proportional(13.5));
    style.text_styles.insert(TextStyle::Button, egui::FontId::proportional(13.0));
    style.text_styles.insert(TextStyle::Small, egui::FontId::proportional(11.5));
    style.text_styles.insert(TextStyle::Monospace, egui::FontId::monospace(12.0));

    ctx.set_style_of(egui::Theme::Dark, style);
    ctx.set_theme(egui::Theme::Dark);
}

/// 浮层卡片（工具栏 / 悬浮坞）通用边框样式
pub fn overlay_frame(alpha: u8, border_color: Color32) -> egui::Frame {
    egui::Frame::NONE
        .fill(surface_alpha(alpha))
        .stroke(Stroke::new(1.0, border_color))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(10, 6))
}
