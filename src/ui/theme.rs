use crate::core::config::ThemeMode;
use crate::platform::windows_util::find_system_cjk_font_bytes;
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Shadow, Stroke, Style, TextStyle,
    Visuals,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

// ───────────────────────── 运行时主题调色板 ─────────────────────────

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg_panel: Color32,
    pub bg_sidebar: Color32,
    pub bg_surface: Color32,
    pub bg_surface_hover: Color32,
    pub bg_inset: Color32,
    pub bg_card: Color32,
    pub bg_hover: Color32,
    pub bg_pressed: Color32,
    pub border: Color32,
    pub border_soft: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_muted: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_action_hover: Color32,
    pub accent_soft: Color32,
    pub accent_border: Color32,
    pub accent_focus: Color32,
    pub accent_press: Color32,
    pub danger: Color32,
    pub danger_action: Color32,
    pub danger_action_hover: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub ink_on_warning: Color32,
    pub segment_selected_bg: Color32,
    pub segment_selected_text: Color32,
    pub dock_border: Color32,
    pub toolbar_background: Color32,
}

const DARK: Palette = Palette {
    bg_panel: Color32::from_rgb(20, 21, 28),
    bg_sidebar: Color32::from_rgb(24, 25, 33),
    bg_surface: Color32::from_rgb(30, 31, 41),
    bg_surface_hover: Color32::from_rgb(39, 40, 52),
    bg_inset: Color32::from_rgb(17, 18, 24),
    bg_card: Color32::from_rgb(34, 35, 45),
    bg_hover: Color32::from_rgb(47, 49, 64),
    bg_pressed: Color32::from_rgb(57, 59, 76),
    border: Color32::from_rgb(66, 68, 84),
    border_soft: Color32::from_rgb(45, 46, 59),
    text: Color32::from_rgb(244, 244, 248),
    text_dim: Color32::from_rgb(174, 175, 188),
    text_muted: Color32::from_rgb(139, 140, 154),
    text_faint: Color32::from_rgb(101, 102, 116),
    accent: Color32::from_rgb(91, 90, 216),
    accent_hover: Color32::from_rgb(174, 178, 255),
    accent_action_hover: Color32::from_rgb(100, 98, 221),
    accent_soft: Color32::from_rgba_unmultiplied_const(91, 90, 216, 42),
    accent_border: Color32::from_rgb(112, 112, 235),
    accent_focus: Color32::from_rgb(196, 198, 255),
    accent_press: Color32::from_rgba_unmultiplied_const(91, 90, 216, 68),
    danger: Color32::from_rgb(255, 69, 58),
    danger_action: Color32::from_rgb(201, 54, 48),
    danger_action_hover: Color32::from_rgb(211, 61, 54),
    success: Color32::from_rgb(48, 209, 88),
    warning: Color32::from_rgb(255, 214, 10),
    ink_on_warning: Color32::from_rgb(39, 32, 12),
    segment_selected_bg: Color32::from_rgb(91, 90, 216),
    segment_selected_text: Color32::WHITE,
    dock_border: Color32::from_rgb(79, 82, 102),
    toolbar_background: Color32::from_rgba_unmultiplied_const(27, 28, 37, 246),
};

const LIGHT: Palette = Palette {
    bg_panel: Color32::from_rgb(247, 248, 252),
    bg_sidebar: Color32::from_rgb(238, 240, 247),
    bg_surface: Color32::from_rgb(255, 255, 255),
    bg_surface_hover: Color32::from_rgb(245, 246, 251),
    bg_inset: Color32::from_rgb(239, 241, 247),
    bg_card: Color32::from_rgb(255, 255, 255),
    bg_hover: Color32::from_rgb(232, 234, 243),
    bg_pressed: Color32::from_rgb(220, 222, 237),
    border: Color32::from_rgb(199, 203, 218),
    border_soft: Color32::from_rgb(221, 224, 234),
    text: Color32::from_rgb(31, 35, 51),
    text_dim: Color32::from_rgb(75, 81, 100),
    text_muted: Color32::from_rgb(102, 109, 127),
    text_faint: Color32::from_rgb(132, 139, 157),
    accent: Color32::from_rgb(87, 79, 202),
    accent_hover: Color32::from_rgb(81, 72, 190),
    accent_action_hover: Color32::from_rgb(76, 69, 184),
    accent_soft: Color32::from_rgba_unmultiplied_const(101, 91, 219, 35),
    accent_border: Color32::from_rgb(126, 117, 220),
    accent_focus: Color32::from_rgb(112, 102, 208),
    accent_press: Color32::from_rgba_unmultiplied_const(101, 91, 219, 55),
    danger: Color32::from_rgb(214, 51, 63),
    danger_action: Color32::from_rgb(191, 42, 53),
    danger_action_hover: Color32::from_rgb(175, 35, 46),
    success: Color32::from_rgb(27, 139, 74),
    warning: Color32::from_rgb(171, 117, 0),
    ink_on_warning: Color32::from_rgb(42, 34, 12),
    segment_selected_bg: Color32::from_rgb(226, 223, 255),
    segment_selected_text: Color32::from_rgb(46, 41, 91),
    dock_border: Color32::from_rgb(190, 195, 211),
    toolbar_background: Color32::from_rgba_unmultiplied_const(250, 251, 255, 248),
};

static ACTIVE_MODE: AtomicU8 = AtomicU8::new(0);

pub fn set_mode(mode: ThemeMode) {
    ACTIVE_MODE.store(
        match mode {
            ThemeMode::Dark => 0,
            ThemeMode::Light => 1,
        },
        Ordering::Relaxed,
    );
}

pub fn palette() -> &'static Palette {
    if ACTIVE_MODE.load(Ordering::Relaxed) == 1 {
        &LIGHT
    } else {
        &DARK
    }
}

/// 共用几何与图标尺寸，控件按 4 px 节奏取值。
pub const RADIUS_CONTROL: u8 = 8;
pub const RADIUS_CARD: u8 = 12;
pub const RADIUS_PANEL: u8 = 16;
pub const RADIUS_PILL: u8 = 24;
pub const ICON_16: f32 = 16.0;
pub const ICON_20: f32 = 20.0;
pub const ICON_24: f32 = 24.0;
pub const SPACE_4: f32 = 4.0;
pub const SPACE_8: f32 = 8.0;
pub const SPACE_12: f32 = 12.0;
pub const SPACE_16: f32 = 16.0;

/// 浮层（工具栏 / 悬浮坞）半透明底色。
pub fn surface_alpha(alpha: u8) -> Color32 {
    let color = palette().bg_panel;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

pub fn setup_fonts_and_style(ctx: &egui::Context) {
    // 加载 Windows 系统中文黑体，保证中文 UI 与文字标注无乱码。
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

    apply_visual_style(ctx);
}

/// 主题切换时即时更新 egui 控件与窗口背景。
pub fn apply_visual_style(ctx: &egui::Context) {
    let colors = palette();
    let mut style = Style::default();
    let theme = if ACTIVE_MODE.load(Ordering::Relaxed) == 1 {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    };
    let mut visuals = match theme {
        egui::Theme::Light => Visuals::light(),
        _ => Visuals::dark(),
    };

    visuals.dark_mode = matches!(theme, egui::Theme::Dark);
    visuals.override_text_color = Some(colors.text);
    visuals.window_fill = colors.bg_panel;
    visuals.panel_fill = colors.bg_panel;
    visuals.faint_bg_color = colors.bg_surface;
    visuals.extreme_bg_color = colors.bg_inset;
    visuals.code.bg_color = colors.bg_surface;
    visuals.window_stroke = Stroke::new(1.0, colors.border);
    visuals.window_corner_radius = CornerRadius::same(RADIUS_PANEL);
    visuals.menu_corner_radius = CornerRadius::same(RADIUS_CONTROL);
    visuals.window_shadow = Shadow::NONE;
    visuals.popup_shadow = Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(if visuals.dark_mode { 52 } else { 28 }),
    };

    visuals.widgets.noninteractive.bg_fill = colors.bg_panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, colors.border_soft);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, colors.text);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(RADIUS_CONTROL);

    visuals.widgets.inactive.bg_fill = colors.bg_card;
    visuals.widgets.inactive.weak_bg_fill = colors.bg_card;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, colors.border_soft);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, colors.text);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(RADIUS_CONTROL);

    visuals.widgets.hovered.bg_fill = colors.bg_hover;
    visuals.widgets.hovered.weak_bg_fill = colors.bg_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, colors.border);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, colors.text);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(RADIUS_CONTROL);

    visuals.widgets.active.bg_fill = colors.accent;
    visuals.widgets.active.weak_bg_fill = colors.accent;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, colors.accent_border);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(RADIUS_CONTROL);

    visuals.widgets.open.bg_fill = colors.bg_hover;
    visuals.widgets.open.weak_bg_fill = colors.bg_hover;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, colors.accent_border);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, colors.text);
    visuals.widgets.open.corner_radius = CornerRadius::same(RADIUS_CONTROL);

    visuals.selection.bg_fill = colors.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0, colors.accent_focus);
    visuals.hyperlink_color = colors.accent_hover;
    visuals.warn_fg_color = colors.warning;
    visuals.error_fg_color = colors.danger;

    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(SPACE_8, 8.0);
    style.spacing.button_padding = egui::vec2(SPACE_12, SPACE_8);
    style.spacing.interact_size = egui::vec2(36.0, 32.0);
    style.spacing.combo_width = 152.0;
    style.spacing.menu_margin = egui::Margin::same(SPACE_8 as i8);
    style.spacing.window_margin = egui::Margin::same(SPACE_12 as i8);
    style.interaction.selectable_labels = true;

    style
        .text_styles
        .insert(TextStyle::Heading, egui::FontId::proportional(20.0));
    style
        .text_styles
        .insert(TextStyle::Body, egui::FontId::proportional(14.0));
    style
        .text_styles
        .insert(TextStyle::Button, egui::FontId::proportional(13.5));
    style
        .text_styles
        .insert(TextStyle::Small, egui::FontId::proportional(12.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, egui::FontId::monospace(12.0));

    ctx.set_style_of(theme, style);
    ctx.set_theme(theme);
}

/// 浮层卡片（工具栏 / 悬浮坞）通用边框样式。
pub fn overlay_frame(alpha: u8, border_color: Color32) -> egui::Frame {
    egui::Frame::NONE
        .fill(surface_alpha(alpha))
        .stroke(Stroke::new(1.0, border_color))
        .shadow(Shadow {
            offset: [0, 5],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(if palette().bg_panel.r() > 128 { 32 } else { 56 }),
        })
        .corner_radius(CornerRadius::same(RADIUS_PANEL))
        .inner_margin(egui::Margin::symmetric(10, 6))
}
