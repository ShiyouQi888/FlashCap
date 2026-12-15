//! 统一矢量图标库（v1.2 界面优化）
//!
//! 用 egui Painter 在 24×24 归一化网格上绘制线性图标，不依赖系统 emoji 字体，
//! 保证在任意 Windows 版本 / DPI 下风格一致、清晰无锯齿、颜色可随主题变化。
//! 同时提供 `icon_button` / `icon_text_button` / `icon_heading` 等配套控件。

use crate::ui::theme;
use egui::{
    Color32, CornerRadius, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    // 主功能
    Capture,
    Fullscreen,
    Pin,
    Paste,
    Record,
    History,
    Settings,
    Collapse,
    Expand,
    Close,
    Grip,
    // 编辑 / 输出
    Undo,
    Redo,
    Trash,
    MoveUp,
    MoveDown,
    Watermark,
    Ocr,
    Scroll,
    Save,
    QuickSave,
    Copy,
    Check,
    Warning,
    Edit,
    // 录制控制
    Pause,
    Play,
    Stop,
    Monitor,
    Monitors,
    Region,
    // 标注工具
    ToolSelect,
    ToolRect,
    ToolEllipse,
    ToolArrow,
    ToolBrush,
    ToolHighlighter,
    ToolText,
    ToolMosaic,
}

struct Pen<'a> {
    p: &'a Painter,
    origin: Pos2,
    scale: f32,
    w: f32,
    color: Color32,
}

impl<'a> Pen<'a> {
    fn pt(&self, x: f32, y: f32) -> Pos2 {
        Pos2::new(self.origin.x + x * self.scale, self.origin.y + y * self.scale)
    }
    fn st(&self) -> Stroke {
        Stroke::new(self.w, self.color)
    }
    fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.p.line_segment([self.pt(x0, y0), self.pt(x1, y1)], self.st());
    }
    fn poly(&self, pts: &[(f32, f32)]) {
        if pts.len() < 2 {
            return;
        }
        self.p.add(Shape::line(
            pts.iter().map(|&(x, y)| self.pt(x, y)).collect(),
            self.st(),
        ));
    }
    fn closed(&self, pts: &[(f32, f32)]) {
        self.p.add(Shape::closed_line(
            pts.iter().map(|&(x, y)| self.pt(x, y)).collect(),
            self.st(),
        ));
    }
    fn fill_poly(&self, pts: &[(f32, f32)]) {
        self.p.add(Shape::convex_polygon(
            pts.iter().map(|&(x, y)| self.pt(x, y)).collect(),
            self.color,
            Stroke::NONE,
        ));
    }
    fn circle(&self, x: f32, y: f32, r: f32, fill: bool) {
        let c = self.pt(x, y);
        let rr = r * self.scale;
        if fill {
            self.p.circle_filled(c, rr, self.color);
        } else {
            self.p.circle_stroke(c, rr, self.st());
        }
    }
    fn rect_outline(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let rect = Rect::from_min_max(self.pt(x0, y0), self.pt(x1, y1));
        self.p.rect_stroke(
            rect,
            CornerRadius::same(r as u8),
            self.st(),
            egui::StrokeKind::Inside,
        );
    }
    fn rect_fill(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let rect = Rect::from_min_max(self.pt(x0, y0), self.pt(x1, y1));
        self.p.rect_filled(rect, CornerRadius::same(r as u8), self.color);
    }
}

/// 在 `rect` 内绘制指定图标（自动居中，按短边等比缩放）。
pub fn draw_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32, stroke_w: f32) {
    let side = rect.width().min(rect.height());
    if side <= 1.0 {
        return;
    }
    let origin = Pos2::new(
        rect.center().x - side * 0.5,
        rect.center().y - side * 0.5,
    );
    let pen = Pen {
        p: painter,
        origin,
        scale: side / 24.0,
        w: stroke_w.max(1.0),
        color,
    };

    match icon {
        Icon::Capture => {
            pen.poly(&[(9.0, 4.0), (4.0, 4.0), (4.0, 9.0)]);
            pen.poly(&[(15.0, 4.0), (20.0, 4.0), (20.0, 9.0)]);
            pen.poly(&[(20.0, 15.0), (20.0, 20.0), (15.0, 20.0)]);
            pen.poly(&[(9.0, 20.0), (4.0, 20.0), (4.0, 15.0)]);
            pen.circle(12.0, 12.0, 3.0, false);
        }
        Icon::Fullscreen => {
            pen.line(12.0, 12.0, 5.0, 5.0);
            pen.poly(&[(10.0, 5.0), (5.0, 5.0), (5.0, 10.0)]);
            pen.line(12.0, 12.0, 19.0, 5.0);
            pen.poly(&[(14.0, 5.0), (19.0, 5.0), (19.0, 10.0)]);
            pen.line(12.0, 12.0, 5.0, 19.0);
            pen.poly(&[(5.0, 14.0), (5.0, 19.0), (10.0, 19.0)]);
            pen.line(12.0, 12.0, 19.0, 19.0);
            pen.poly(&[(19.0, 14.0), (19.0, 19.0), (14.0, 19.0)]);
        }
        Icon::Pin => {
            pen.circle(12.0, 9.0, 4.8, false);
            pen.line(12.0, 13.8, 12.0, 21.0);
            pen.circle(12.0, 9.0, 1.8, true);
        }
        Icon::Paste => {
            pen.rect_outline(5.0, 5.0, 19.0, 21.0, 2.0);
            pen.rect_outline(9.0, 3.0, 15.0, 7.0, 1.0);
            pen.line(9.0, 12.0, 15.0, 12.0);
            pen.line(9.0, 16.0, 13.0, 16.0);
        }
        Icon::Record => {
            pen.circle(12.0, 12.0, 5.0, true);
            pen.circle(12.0, 12.0, 8.6, false);
        }
        Icon::History => {
            pen.circle(12.0, 12.0, 8.4, false);
            pen.poly(&[(12.0, 7.0), (12.0, 12.0), (16.0, 14.0)]);
        }
        Icon::Settings => {
            pen.circle(12.0, 12.0, 3.0, false);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::TAU / 8.0;
                let (s, c) = a.sin_cos();
                pen.line(12.0 + 5.6 * c, 12.0 + 5.6 * s, 12.0 + 8.8 * c, 12.0 + 8.8 * s);
            }
        }
        Icon::Collapse => {
            pen.poly(&[(10.0, 6.0), (5.0, 12.0), (10.0, 18.0)]);
            pen.poly(&[(17.0, 6.0), (12.0, 12.0), (17.0, 18.0)]);
        }
        Icon::Expand => {
            pen.poly(&[(14.0, 6.0), (19.0, 12.0), (14.0, 18.0)]);
            pen.poly(&[(7.0, 6.0), (12.0, 12.0), (7.0, 18.0)]);
        }
        Icon::Close => {
            pen.line(6.0, 6.0, 18.0, 18.0);
            pen.line(18.0, 6.0, 6.0, 18.0);
        }
        Icon::Grip => {
            for (x, y) in [(8.0, 6.0), (16.0, 6.0), (8.0, 12.0), (16.0, 12.0), (8.0, 18.0), (16.0, 18.0)] {
                pen.circle(x, y, 1.4, true);
            }
        }
        Icon::Undo => {
            pen.poly(&[(9.0, 5.0), (5.0, 9.0), (9.0, 13.0)]);
            pen.poly(&[(5.0, 9.0), (11.0, 9.0), (14.5, 10.0), (17.0, 12.7), (17.6, 16.0)]);
        }
        Icon::Redo => {
            pen.poly(&[(15.0, 5.0), (19.0, 9.0), (15.0, 13.0)]);
            pen.poly(&[(19.0, 9.0), (13.0, 9.0), (9.5, 10.0), (7.0, 12.7), (6.4, 16.0)]);
        }
        Icon::Trash => {
            pen.line(4.0, 7.0, 20.0, 7.0);
            pen.poly(&[(9.0, 7.0), (9.0, 4.0), (15.0, 4.0), (15.0, 7.0)]);
            pen.poly(&[(6.5, 7.0), (7.5, 20.0), (16.5, 20.0), (17.5, 7.0)]);
            pen.line(10.0, 11.0, 10.0, 17.0);
            pen.line(14.0, 11.0, 14.0, 17.0);
        }
        Icon::MoveUp => {
            pen.line(12.0, 20.0, 12.0, 5.0);
            pen.poly(&[(6.0, 11.0), (12.0, 5.0), (18.0, 11.0)]);
        }
        Icon::MoveDown => {
            pen.line(12.0, 4.0, 12.0, 19.0);
            pen.poly(&[(6.0, 13.0), (12.0, 19.0), (18.0, 13.0)]);
        }
        Icon::Watermark => {
            pen.closed(&[
                (12.0, 3.0),
                (16.5, 9.5),
                (18.3, 14.5),
                (16.8, 18.5),
                (12.0, 21.0),
                (7.2, 18.5),
                (5.7, 14.5),
                (7.5, 9.5),
            ]);
        }
        Icon::Ocr => {
            pen.poly(&[(8.0, 4.0), (4.0, 4.0), (4.0, 8.0)]);
            pen.poly(&[(16.0, 4.0), (20.0, 4.0), (20.0, 8.0)]);
            pen.poly(&[(20.0, 16.0), (20.0, 20.0), (16.0, 20.0)]);
            pen.poly(&[(8.0, 20.0), (4.0, 20.0), (4.0, 16.0)]);
            pen.line(8.5, 10.5, 15.5, 10.5);
            pen.line(12.0, 10.5, 12.0, 17.5);
        }
        Icon::Scroll => {
            pen.rect_outline(7.0, 3.0, 17.0, 17.0, 1.5);
            pen.line(12.0, 7.5, 12.0, 14.5);
            pen.poly(&[(9.5, 12.2), (12.0, 14.7), (14.5, 12.2)]);
        }
        Icon::Save => {
            pen.closed(&[(5.0, 4.0), (15.5, 4.0), (19.0, 7.5), (19.0, 20.0), (5.0, 20.0)]);
            pen.poly(&[(8.0, 4.0), (8.0, 9.0), (15.0, 9.0), (15.0, 4.0)]);
            pen.line(8.0, 15.0, 16.0, 15.0);
        }
        Icon::QuickSave => {
            pen.fill_poly(&[
                (13.5, 3.0),
                (6.5, 12.8),
                (11.3, 12.8),
                (10.5, 21.0),
                (17.8, 10.6),
                (12.9, 10.6),
            ]);
        }
        Icon::Copy => {
            pen.rect_outline(9.0, 4.0, 20.0, 16.0, 2.0);
            pen.rect_outline(4.0, 8.0, 15.0, 20.0, 2.0);
        }
        Icon::Check => {
            pen.poly(&[(5.0, 12.5), (10.0, 17.5), (19.0, 7.0)]);
        }
        Icon::Warning => {
            pen.closed(&[(12.0, 3.5), (21.0, 19.5), (3.0, 19.5)]);
            pen.line(12.0, 9.0, 12.0, 14.0);
            pen.circle(12.0, 17.0, 1.1, true);
        }
        Icon::Edit => {
            pen.closed(&[(16.0, 4.0), (20.0, 8.0), (8.0, 20.0), (4.0, 20.0), (4.0, 16.0)]);
            pen.line(14.0, 6.0, 18.0, 10.0);
        }
        Icon::Pause => {
            pen.rect_fill(7.0, 5.0, 10.2, 19.0, 1.2);
            pen.rect_fill(13.8, 5.0, 17.0, 19.0, 1.2);
        }
        Icon::Play => {
            pen.fill_poly(&[(8.0, 5.0), (19.0, 12.0), (8.0, 19.0)]);
        }
        Icon::Stop => {
            pen.rect_fill(6.0, 6.0, 18.0, 18.0, 2.0);
        }
        Icon::Monitor => {
            pen.rect_outline(3.0, 5.0, 21.0, 17.0, 2.0);
            pen.line(12.0, 17.0, 12.0, 20.0);
            pen.line(8.5, 20.0, 15.5, 20.0);
        }
        Icon::Monitors => {
            pen.rect_outline(7.0, 4.0, 21.0, 14.0, 1.8);
            pen.rect_outline(3.0, 10.0, 17.0, 20.0, 1.8);
        }
        Icon::Region => {
            pen.rect_outline(4.0, 5.0, 20.0, 19.0, 2.0);
            pen.rect_fill(3.0, 4.0, 6.0, 7.0, 1.0);
            pen.rect_fill(18.0, 17.0, 21.0, 20.0, 1.0);
        }
        Icon::ToolSelect => {
            pen.fill_poly(&[
                (6.0, 3.0),
                (6.0, 19.0),
                (10.0, 15.2),
                (12.6, 21.0),
                (15.5, 19.6),
                (12.9, 13.8),
                (18.0, 13.5),
            ]);
        }
        Icon::ToolRect => {
            pen.rect_outline(4.0, 6.0, 20.0, 18.0, 2.0);
        }
        Icon::ToolEllipse => {
            pen.circle(12.0, 12.0, 7.5, false);
        }
        Icon::ToolArrow => {
            pen.line(5.0, 19.0, 19.0, 5.0);
            pen.poly(&[(11.0, 5.0), (19.0, 5.0), (19.0, 13.0)]);
        }
        Icon::ToolBrush => {
            pen.closed(&[(16.0, 4.0), (20.0, 8.0), (9.0, 19.0), (5.0, 19.0), (5.0, 15.0)]);
            pen.line(14.0, 6.0, 18.0, 10.0);
        }
        Icon::ToolHighlighter => {
            pen.closed(&[(15.0, 4.0), (19.0, 8.0), (11.0, 16.0), (7.0, 12.0)]);
            pen.poly(&[(7.0, 12.0), (4.0, 19.0), (9.0, 18.0)]);
            pen.line(5.0, 21.0, 19.0, 21.0);
        }
        Icon::ToolText => {
            pen.line(5.0, 5.0, 19.0, 5.0);
            pen.line(12.0, 5.0, 12.0, 19.0);
            pen.line(9.0, 19.0, 15.0, 19.0);
        }
        Icon::ToolMosaic => {
            pen.rect_fill(4.0, 4.0, 10.0, 10.0, 1.0);
            pen.rect_outline(14.0, 4.0, 20.0, 10.0, 1.0);
            pen.rect_outline(4.0, 14.0, 10.0, 20.0, 1.0);
            pen.rect_fill(14.0, 14.0, 20.0, 20.0, 1.0);
        }
    }
}

/// 图标按钮（默认 30×30，悬停/选中/禁用态完整）。
pub fn icon_button(ui: &mut Ui, icon: Icon, tooltip: &str, active: bool) -> Response {
    icon_button_sized(ui, icon, tooltip, active, true, 30.0)
}

/// 可禁用图标按钮。
pub fn icon_button_enabled(
    ui: &mut Ui,
    icon: Icon,
    tooltip: &str,
    active: bool,
    enabled: bool,
    size: f32,
) -> Response {
    ui.add_enabled_ui(enabled, |ui| {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let ui_enabled = ui.is_enabled();
        let cr = CornerRadius::same(7);
        let p = ui.painter();
        if active {
            p.rect_filled(rect, cr, theme::ACCENT_SOFT);
            p.rect_stroke(
                rect,
                cr,
                Stroke::new(1.0, theme::ACCENT_BORDER),
                egui::StrokeKind::Inside,
            );
        } else if pressed && ui_enabled {
            p.rect_filled(rect, cr, theme::BG_PRESSED);
        } else if hovered && ui_enabled {
            p.rect_filled(rect, cr, theme::BG_HOVER);
        }
        let color = if !ui_enabled {
            theme::TEXT_FAINT
        } else if active {
            theme::ACCENT_HOVER
        } else if hovered {
            theme::TEXT
        } else {
            theme::TEXT_DIM
        };
        let ic = Rect::from_center_size(rect.center(), Vec2::splat(size * 0.58));
        draw_icon(p, ic, icon, color, 1.7);
        resp
    })
    .inner
    .on_hover_text(tooltip)
}

fn icon_button_sized(
    ui: &mut Ui,
    icon: Icon,
    tooltip: &str,
    active: bool,
    enabled: bool,
    size: f32,
) -> Response {
    icon_button_enabled(ui, icon, tooltip, active, enabled, size)
}

/// 主操作图标按钮（强调色填充，如折叠态的一键截图）。
pub fn primary_icon_button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    let size = 30.0_f32;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let hovered = resp.hovered();
    let cr = CornerRadius::same(7);
    let p = ui.painter();
    p.rect_filled(rect, cr, if hovered { theme::ACCENT_HOVER } else { theme::ACCENT });
    let ic = Rect::from_center_size(rect.center(), Vec2::splat(size * 0.58));
    draw_icon(p, ic, icon, Color32::WHITE, 1.8);
    resp.on_hover_text(tooltip)
}

/// 图标 + 文字按钮（用于主操作：复制 / 开始录制 等）。
pub fn icon_text_button(ui: &mut Ui, icon: Icon, label: &str, primary: bool) -> Response {
    let font = egui::FontId::proportional(13.0);
    let base_color = if primary { Color32::WHITE } else { theme::TEXT };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, base_color);
    let pad_x = 10.0;
    let icon_w = 16.0;
    let gap = 6.0;
    let height = 30.0;
    let w = pad_x * 2.0 + icon_w + gap + galley.size().x;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let cr = CornerRadius::same(7);

    let (fill, fg) = if primary {
        (
            if pressed {
                theme::ACCENT
            } else if hovered {
                theme::ACCENT_HOVER
            } else {
                theme::ACCENT
            },
            Color32::WHITE,
        )
    } else if pressed {
        (theme::BG_PRESSED, theme::TEXT)
    } else if hovered {
        (theme::BG_HOVER, theme::TEXT)
    } else {
        (theme::BG_CARD, theme::TEXT)
    };

    let p = ui.painter();
    p.rect_filled(rect, cr, fill);
    if !primary {
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, theme::BORDER_SOFT),
            egui::StrokeKind::Inside,
        );
    }
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + pad_x + icon_w / 2.0, rect.center().y),
        Vec2::splat(icon_w),
    );
    draw_icon(p, icon_rect, icon, fg, 1.6);
    let text_pos = Pos2::new(
        rect.min.x + pad_x + icon_w + gap,
        rect.center().y - galley.size().y / 2.0,
    );
    p.galley(text_pos, galley, fg);
    resp
}

/// 危险操作图标文字按钮（红色填充，如「结束录制」）。
pub fn danger_icon_text_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    let font = egui::FontId::proportional(13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, Color32::WHITE);
    let pad_x = 10.0;
    let icon_w = 16.0;
    let gap = 6.0;
    let height = 30.0;
    let w = pad_x * 2.0 + icon_w + gap + galley.size().x;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let cr = CornerRadius::same(7);
    let fill = if pressed {
        Color32::from_rgb(185, 28, 28)
    } else if hovered {
        Color32::from_rgb(248, 113, 113)
    } else {
        theme::DANGER
    };
    let p = ui.painter();
    p.rect_filled(rect, cr, fill);
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + pad_x + icon_w / 2.0, rect.center().y),
        Vec2::splat(icon_w),
    );
    draw_icon(p, icon_rect, icon, Color32::WHITE, 1.6);
    let text_pos = Pos2::new(
        rect.min.x + pad_x + icon_w + gap,
        rect.center().y - galley.size().y / 2.0,
    );
    p.galley(text_pos, galley, Color32::WHITE);
    resp
}

/// 标题行：矢量图标 + 加粗文字。
pub fn icon_heading(ui: &mut Ui, icon: Icon, text: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
        draw_icon(ui.painter(), rect.shrink(1.0), icon, theme::ACCENT_HOVER, 2.0);
        ui.label(
            egui::RichText::new(text)
                .size(18.0)
                .strong()
                .color(theme::TEXT),
        );
    });
}
