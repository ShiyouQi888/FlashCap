//! 统一矢量图标库（v1.2 界面优化）
//!
//! 用 egui Painter 在 24×24 归一化网格上绘制线性图标，不依赖系统 emoji 字体，
//! 保证在任意 Windows 版本 / DPI 下风格一致、清晰无锯齿、颜色可随主题变化。
//! 同时提供 `icon_button` / `icon_text_button`（含固定宽高的 `icon_text_button_sized`）
//! 等配套控件。

use crate::ui::theme;
use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2};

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
    Keyboard,
    Folder,
    Volume,
    Mic,
    // 设置 / 系统
    Sliders,
    Shield,
    Info,
    Image,
    Refresh,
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
        Pos2::new(
            self.origin.x + x * self.scale,
            self.origin.y + y * self.scale,
        )
    }
    fn st(&self) -> Stroke {
        Stroke::new(self.w, self.color)
    }
    /// 圆角端点：在顶点补一个半径 = 线宽一半的实心圆，模拟 Material Symbols Rounded 的圆头线帽。
    fn dot(&self, x: f32, y: f32) {
        self.p
            .circle_filled(self.pt(x, y), self.w * 0.5, self.color);
    }
    fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.p
            .line_segment([self.pt(x0, y0), self.pt(x1, y1)], self.st());
        self.dot(x0, y0);
        self.dot(x1, y1);
    }
    fn poly(&self, pts: &[(f32, f32)]) {
        if pts.len() < 2 {
            return;
        }
        self.p.add(Shape::line(
            pts.iter().map(|&(x, y)| self.pt(x, y)).collect(),
            self.st(),
        ));
        for &(x, y) in pts {
            self.dot(x, y);
        }
    }
    fn closed(&self, pts: &[(f32, f32)]) {
        self.p.add(Shape::closed_line(
            pts.iter().map(|&(x, y)| self.pt(x, y)).collect(),
            self.st(),
        ));
        for &(x, y) in pts {
            self.dot(x, y);
        }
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
        self.p
            .rect_filled(rect, CornerRadius::same(r as u8), self.color);
    }
}

/// 在 `rect` 内绘制指定图标（自动居中，按短边等比缩放）。
pub fn draw_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32, stroke_w: f32) {
    let side = rect.width().min(rect.height());
    if side <= 1.0 {
        return;
    }
    let origin = Pos2::new(rect.center().x - side * 0.5, rect.center().y - side * 0.5);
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
            // Material push_pin：顶帽 + 收腰 + 宽底座 + 针尖
            pen.line(8.6, 4.2, 15.4, 4.2);
            pen.poly(&[(9.6, 4.2), (9.6, 9.8), (6.4, 12.9)]);
            pen.line(6.4, 12.9, 17.6, 12.9);
            pen.poly(&[(14.4, 4.2), (14.4, 9.8), (17.6, 12.9)]);
            pen.line(12.0, 12.9, 12.0, 20.4);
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
                pen.line(
                    12.0 + 5.6 * c,
                    12.0 + 5.6 * s,
                    12.0 + 8.8 * c,
                    12.0 + 8.8 * s,
                );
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
            for (x, y) in [
                (8.0, 6.0),
                (16.0, 6.0),
                (8.0, 12.0),
                (16.0, 12.0),
                (8.0, 18.0),
                (16.0, 18.0),
            ] {
                pen.circle(x, y, 1.4, true);
            }
        }
        Icon::Undo => {
            // Material undo：左向箭头 + 向下弯曲的回转弧线
            pen.poly(&[(8.6, 4.6), (4.2, 9.0), (8.6, 13.4)]);
            pen.poly(&[
                (4.2, 9.0),
                (12.2, 9.0),
                (14.8, 9.6),
                (16.8, 11.2),
                (18.0, 13.6),
                (18.4, 17.0),
            ]);
        }
        Icon::Redo => {
            pen.poly(&[(15.4, 4.6), (19.8, 9.0), (15.4, 13.4)]);
            pen.poly(&[
                (19.8, 9.0),
                (11.8, 9.0),
                (9.2, 9.6),
                (7.2, 11.2),
                (6.0, 13.6),
                (5.6, 17.0),
            ]);
        }
        Icon::Trash => {
            // Material delete：盖沿 + 提手 + 圆角桶身 + 两道竖线
            pen.line(4.8, 7.0, 19.2, 7.0);
            pen.poly(&[(9.0, 7.0), (9.0, 4.2), (15.0, 4.2), (15.0, 7.0)]);
            pen.poly(&[
                (6.7, 7.0),
                (7.4, 18.8),
                (8.2, 19.8),
                (15.8, 19.8),
                (16.6, 18.8),
                (17.3, 7.0),
            ]);
            pen.line(10.0, 10.8, 10.0, 16.6);
            pen.line(14.0, 10.8, 14.0, 16.6);
        }
        Icon::MoveUp => {
            // Material arrow_upward
            pen.line(12.0, 19.6, 12.0, 4.8);
            pen.poly(&[(5.8, 11.0), (12.0, 4.8), (18.2, 11.0)]);
        }
        Icon::MoveDown => {
            pen.line(12.0, 4.4, 12.0, 19.2);
            pen.poly(&[(5.8, 13.0), (12.0, 19.2), (18.2, 13.0)]);
        }
        Icon::Watermark => {
            // Material branding_watermark：圆角外框 + 右下实心色块
            pen.rect_outline(3.4, 5.0, 20.6, 19.0, 2.2);
            pen.rect_fill(12.6, 11.8, 19.2, 17.6, 1.2);
        }
        Icon::Ocr => {
            // Material document_scanner：四角取景框 + 文本行
            pen.poly(&[(8.0, 4.0), (4.0, 4.0), (4.0, 8.0)]);
            pen.poly(&[(16.0, 4.0), (20.0, 4.0), (20.0, 8.0)]);
            pen.poly(&[(20.0, 16.0), (20.0, 20.0), (16.0, 20.0)]);
            pen.poly(&[(8.0, 20.0), (4.0, 20.0), (4.0, 16.0)]);
            pen.line(8.0, 9.6, 16.0, 9.6);
            pen.line(8.0, 13.2, 16.0, 13.2);
            pen.line(8.0, 16.8, 12.8, 16.8);
        }
        Icon::Scroll => {
            // 圆角页面 + 向下滚动箭头
            pen.rect_outline(6.8, 3.0, 17.2, 20.8, 2.4);
            pen.line(12.0, 7.4, 12.0, 14.6);
            pen.poly(&[(9.4, 12.2), (12.0, 14.8), (14.6, 12.2)]);
        }
        Icon::Save => {
            // Material save：切角软盘轮廓 + 顶部标签槽 + 底部标签线
            pen.closed(&[
                (5.2, 4.0),
                (15.4, 4.0),
                (19.0, 7.6),
                (19.0, 19.6),
                (5.2, 19.6),
            ]);
            pen.poly(&[(8.2, 4.0), (8.2, 8.8), (14.8, 8.8), (14.8, 4.0)]);
            pen.poly(&[(8.2, 15.4), (16.0, 15.4)]);
        }
        Icon::QuickSave => {
            // Material bolt：闪电
            pen.fill_poly(&[
                (13.4, 2.8),
                (6.4, 13.2),
                (11.2, 13.2),
                (10.6, 21.2),
                (17.8, 10.8),
                (13.0, 10.8),
            ]);
        }
        Icon::Copy => {
            // Material content_copy：两张错位圆角卡片
            pen.rect_outline(9.0, 4.0, 20.0, 15.8, 2.2);
            pen.rect_outline(4.0, 8.2, 15.0, 20.0, 2.2);
        }
        Icon::Check => {
            pen.poly(&[(4.8, 12.6), (9.6, 17.4), (19.2, 7.0)]);
        }
        Icon::Warning => {
            pen.closed(&[(12.0, 3.5), (21.0, 19.5), (3.0, 19.5)]);
            pen.line(12.0, 9.0, 12.0, 14.0);
            pen.circle(12.0, 17.0, 1.1, true);
        }
        Icon::Edit => {
            pen.closed(&[
                (16.0, 4.0),
                (20.0, 8.0),
                (8.0, 20.0),
                (4.0, 20.0),
                (4.0, 16.0),
            ]);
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
        Icon::Keyboard => {
            pen.rect_outline(2.0, 6.0, 22.0, 18.0, 2.0);
            for (x, y) in [
                (6.0, 9.5),
                (9.5, 9.5),
                (13.0, 9.5),
                (16.5, 9.5),
                (7.5, 13.0),
                (11.0, 13.0),
                (14.5, 13.0),
                (18.0, 13.0),
            ] {
                pen.circle(x, y, 1.0, true);
            }
            pen.line(8.0, 15.5, 16.0, 15.5);
        }
        Icon::Folder => {
            pen.closed(&[
                (3.0, 6.0),
                (9.0, 6.0),
                (11.0, 9.0),
                (21.0, 9.0),
                (21.0, 19.0),
                (3.0, 19.0),
            ]);
        }
        Icon::Volume => {
            pen.poly(&[
                (4.0, 9.0),
                (8.0, 9.0),
                (13.0, 5.0),
                (13.0, 19.0),
                (8.0, 15.0),
                (4.0, 15.0),
            ]);
            pen.poly(&[(16.0, 9.0), (18.0, 12.0), (16.0, 15.0)]);
            pen.poly(&[(18.0, 6.0), (21.0, 12.0), (18.0, 18.0)]);
        }
        Icon::Mic => {
            pen.poly(&[
                (9.0, 5.0),
                (9.0, 12.0),
                (9.6, 14.0),
                (12.0, 15.0),
                (14.4, 14.0),
                (15.0, 12.0),
                (15.0, 5.0),
            ]);
            pen.poly(&[
                (5.5, 11.5),
                (5.5, 14.0),
                (7.0, 17.0),
                (9.2, 19.0),
                (12.0, 19.5),
                (14.8, 19.0),
                (17.0, 17.0),
                (18.5, 14.0),
                (18.5, 11.5),
            ]);
            pen.line(12.0, 19.5, 12.0, 22.0);
            pen.line(8.0, 22.0, 16.0, 22.0);
        }
        Icon::Sliders => {
            // 三条滑轨 + 错位旋钮，表示系统偏好 / 可调参数。
            pen.line(3.8, 5.8, 20.2, 5.8);
            pen.line(3.8, 12.0, 20.2, 12.0);
            pen.line(3.8, 18.2, 20.2, 18.2);
            pen.circle(9.4, 5.8, 2.4, true);
            pen.circle(14.6, 12.0, 2.4, true);
            pen.circle(7.8, 18.2, 2.4, true);
        }
        Icon::Shield => {
            // 盾牌 + 对勾：运行权限 / 本地离线 / 安全。
            pen.closed(&[
                (12.0, 2.8),
                (20.0, 5.8),
                (20.0, 11.6),
                (16.8, 17.2),
                (12.0, 21.2),
                (7.2, 17.2),
                (4.0, 11.6),
                (4.0, 5.8),
            ]);
            pen.poly(&[(8.4, 11.8), (11.1, 14.5), (15.8, 9.2)]);
        }
        Icon::Info => {
            // 圆圈 + 小写 i：关于 / 提示信息。
            pen.circle(12.0, 12.0, 8.8, false);
            pen.line(12.0, 11.2, 12.0, 16.6);
            pen.circle(12.0, 7.4, 1.5, true);
        }
        Icon::Image => {
            // 相框 + 太阳 + 山峰：图片 / 输出格式。
            pen.rect_outline(2.8, 4.2, 21.2, 19.8, 2.0);
            pen.circle(7.6, 8.6, 1.8, true);
            pen.closed(&[(6.4, 15.8), (11.7, 9.8), (17.0, 15.8)]);
        }
        Icon::Refresh => {
            // 顺时针圆弧 + 箭头：刷新 / 重新扫描文件。
            let mut pts = Vec::with_capacity(25);
            for i in 0..=24 {
                let deg = 45.0 + 270.0 * (i as f32 / 24.0);
                let a = deg.to_radians();
                pts.push((12.0 + 8.0 * a.cos(), 12.0 + 8.0 * a.sin()));
            }
            pen.poly(&pts);
            pen.poly(&[(13.7, 5.1), (17.7, 6.3), (16.5, 2.3)]);
        }
        Icon::ToolSelect => {
            // Material arrow_selector_tool：线性鼠标指针
            pen.closed(&[
                (6.2, 3.4),
                (6.2, 19.4),
                (10.2, 15.5),
                (12.9, 21.2),
                (15.6, 20.0),
                (12.9, 14.4),
                (18.6, 14.0),
            ]);
        }
        Icon::ToolRect => {
            // Material rectangle：圆角矩形
            pen.rect_outline(4.0, 6.0, 20.0, 18.0, 2.4);
        }
        Icon::ToolEllipse => {
            // Material circle
            pen.circle(12.0, 12.0, 8.0, false);
        }
        Icon::ToolArrow => {
            // Material north_east / arrow_outward
            pen.line(6.0, 18.0, 18.0, 6.0);
            pen.poly(&[(9.2, 6.0), (18.0, 6.0), (18.0, 14.8)]);
        }
        Icon::ToolBrush => {
            // Material brush：斜向笔杆 + 金属箍分界 + 左下颜料团
            pen.closed(&[(16.2, 3.8), (20.2, 7.8), (11.4, 16.6), (7.4, 12.6)]);
            pen.line(9.2, 10.6, 13.2, 14.6);
            pen.circle(5.8, 18.0, 2.6, true);
        }
        Icon::ToolHighlighter => {
            // Material ink_highlighter：斜向笔头 + 笔尖 + 底部划线
            pen.closed(&[(15.0, 4.0), (19.4, 8.4), (11.4, 16.4), (7.0, 12.0)]);
            pen.poly(&[(7.0, 12.0), (4.6, 19.2), (11.2, 17.0)]);
            pen.line(4.4, 20.9, 19.6, 20.9);
        }
        Icon::ToolText => {
            // Material title：T 形文字
            pen.line(5.0, 5.2, 19.0, 5.2);
            pen.line(12.0, 5.2, 12.0, 19.0);
            pen.line(9.0, 19.0, 15.0, 19.0);
        }
        Icon::ToolMosaic => {
            // Material grid_view 风格的 2×2 马赛克块（对角填充）
            pen.rect_fill(4.0, 4.0, 10.2, 10.2, 1.6);
            pen.rect_outline(13.8, 4.0, 20.0, 10.2, 1.6);
            pen.rect_outline(4.0, 13.8, 10.2, 20.0, 1.6);
            pen.rect_fill(13.8, 13.8, 20.0, 20.0, 1.6);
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
        let focused = resp.has_focus();
        let ui_enabled = ui.is_enabled();
        let cr = CornerRadius::same(theme::RADIUS_CONTROL);
        let p = ui.painter();
        if active {
            p.rect_filled(rect, cr, theme::palette().accent_soft);
            p.rect_stroke(
                rect,
                cr,
                Stroke::new(2.0, theme::palette().accent_focus),
                egui::StrokeKind::Inside,
            );
        } else if pressed && ui_enabled {
            p.rect_filled(rect, cr, theme::palette().bg_pressed);
        } else if hovered && ui_enabled {
            p.rect_filled(rect, cr, theme::palette().bg_hover);
        }
        if focused {
            p.rect_stroke(
                rect,
                cr,
                Stroke::new(2.0, theme::palette().accent_focus),
                egui::StrokeKind::Inside,
            );
        }
        let color = if !ui_enabled {
            theme::palette().text_faint
        } else if active {
            theme::palette().accent_hover
        } else if hovered {
            theme::palette().text
        } else {
            theme::palette().text_dim
        };
        let icon_size = if size >= 32.0 {
            theme::ICON_20
        } else {
            theme::ICON_16
        };
        let ic = Rect::from_center_size(rect.center(), Vec2::splat(icon_size));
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
    let pressed = resp.is_pointer_button_down_on();
    let cr = CornerRadius::same(theme::RADIUS_CONTROL);
    let p = ui.painter();
    p.rect_filled(
        rect,
        cr,
        if pressed {
            theme::palette().accent
        } else if hovered {
            theme::palette().accent_action_hover
        } else {
            theme::palette().accent
        },
    );
    if resp.has_focus() {
        p.rect_stroke(
            rect.shrink(1.0),
            cr,
            Stroke::new(2.0, theme::palette().accent_focus),
            egui::StrokeKind::Inside,
        );
    }
    let ic = Rect::from_center_size(rect.center(), Vec2::splat(theme::ICON_20));
    draw_icon(p, ic, icon, Color32::WHITE, 1.8);
    resp.on_hover_text(tooltip)
}

/// 图标 + 文字按钮（用于主操作：复制 / 开始录制 等）。
pub fn icon_text_button(ui: &mut Ui, icon: Icon, label: &str, primary: bool) -> Response {
    icon_text_button_impl(ui, icon, label, primary, None, 30.0)
}

/// 固定宽高的图标 + 文字按钮：配色、悬停 / 按下态与描边和 [`icon_text_button`] 完全一致，
/// 图标与文字作为一个整体在按钮内水平、垂直居中（用于设置页等需要对齐的按钮行）。
pub fn icon_text_button_sized(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    primary: bool,
    width: f32,
    height: f32,
) -> Response {
    icon_text_button_impl(ui, icon, label, primary, Some(width), height)
}

/// `icon_text_button` / `icon_text_button_sized` 的共同实现。
/// `width = None` 时按内容自适应（与旧版 `icon_text_button` 尺寸、位置完全一致）。
fn icon_text_button_impl(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    primary: bool,
    width: Option<f32>,
    height: f32,
) -> Response {
    let font = egui::FontId::proportional(13.0);
    let base_color = if primary {
        Color32::WHITE
    } else {
        theme::palette().text
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, base_color);
    let pad_x = 10.0;
    let icon_w = theme::ICON_16;
    let gap = 6.0;
    let content_w = icon_w + gap + galley.size().x;
    let w = width.unwrap_or(pad_x * 2.0 + content_w);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let cr = CornerRadius::same(theme::RADIUS_CONTROL);

    let (fill, fg) = if primary {
        (
            if pressed {
                theme::palette().accent
            } else if hovered {
                theme::palette().accent_action_hover
            } else {
                theme::palette().accent
            },
            Color32::WHITE,
        )
    } else if pressed {
        (theme::palette().bg_pressed, theme::palette().text)
    } else if hovered {
        (theme::palette().bg_hover, theme::palette().text)
    } else {
        (theme::palette().bg_card, theme::palette().text)
    };

    let p = ui.painter();
    p.rect_filled(rect, cr, fill);
    if !primary {
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, theme::palette().border_soft),
            egui::StrokeKind::Inside,
        );
    }
    if resp.has_focus() {
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(
                2.0,
                if primary {
                    theme::palette().accent_focus
                } else {
                    theme::palette().accent_focus
                },
            ),
            egui::StrokeKind::Inside,
        );
    }
    // 图标 + 文字整体水平居中；自适应宽度时 start_x 恰为 rect.min.x + pad_x，
    // 与旧版左对齐布局像素级一致。
    let start_x = rect.center().x - content_w / 2.0;
    let icon_rect = Rect::from_center_size(
        Pos2::new(start_x + icon_w / 2.0, rect.center().y),
        Vec2::splat(icon_w),
    );
    draw_icon(p, icon_rect, icon, fg, 1.6);
    let text_pos = Pos2::new(
        start_x + icon_w + gap,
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
    let icon_w = theme::ICON_16;
    let gap = 6.0;
    let height = 30.0;
    let w = pad_x * 2.0 + icon_w + gap + galley.size().x;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let cr = CornerRadius::same(theme::RADIUS_CONTROL);
    let fill = if pressed {
        theme::palette().danger_action
    } else if hovered {
        theme::palette().danger_action_hover
    } else {
        theme::palette().danger_action
    };
    let p = ui.painter();
    p.rect_filled(rect, cr, fill);
    if resp.has_focus() {
        p.rect_stroke(
            rect.shrink(1.0),
            cr,
            Stroke::new(2.0, theme::palette().accent_focus),
            egui::StrokeKind::Inside,
        );
    }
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
