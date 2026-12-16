//! 本地 OCR 结果窗口。
//!
//! 布局：品牌标题栏（徽章 + 标题 + 本地引擎说明 + 状态胶囊）→ 语言/重新识别工具条 →
//! 左「原图预览」卡片 + 右「识别结果 / 逐行列表」卡片 → 底部操作栏。
//!
//! 复制模型（保持编辑区与逐行复制一致，避免困惑）：
//! - 「复制全部」「复制全部并关闭」、Ctrl+Shift+C、导出 TXT、追加为文字标注，全部以
//!   `state.editable_text` 为准（即编辑后的内容）；
//! - 「逐行列表」每帧由 `editable_text.lines()` 派生，逐行复制复制的是编辑后的对应行；
//! - 原图绿框来自 `state.result.lines`（OCR 坐标）。仅当编辑后的行数与 OCR 行数一致时，
//!   行索引才能与绿框一一对应，此时悬停/点击行会高亮原图对应绿框；一旦增删行导致数量
//!   不一致，绿框仍作为原识别区域展示，但暂停“行 ↔ 框”高亮，并在预览卡片上给出提示。
//! - TextEdit 保留原生 Ctrl+C 复制选区、Ctrl+V 粘贴；窗口另提供 Ctrl+Shift+C 复制全部。
//!
//! 反馈：复制/导出除了返回 [`OcrAction::Toast`] 交给 app 的悬浮条提示外，窗口内还会显示
//! 轻量 Toast，并在「复制全部」/逐行复制按钮上做短暂成功反馈（悬浮条隐藏时也能看到）。

use crate::core::annotation::PixelRect;
use crate::core::ocr::{OcrOutput, available_ocr_languages, recognize_image_local};
use crate::platform::clipboard::write_text_to_clipboard;
use crate::ui::icons::{Icon, draw_icon, icon_button};
use crate::ui::theme;
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Align2, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Frame, Key, Label,
    Layout, Margin, Pos2, Rect, Response, RichText, ScrollArea, Sense, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Ui, UiBuilder, Vec2, ViewportBuilder, ViewportId,
};
use image::RgbaImage;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const WIN_SIZE: [f32; 2] = [1024.0, 680.0];
const WIN_MIN_SIZE: [f32; 2] = [760.0, 540.0];
const PAD_X: f32 = 18.0;
const HEADER_PAD_Y: f32 = 14.0;
const BODY_PAD_Y: f32 = 12.0;
const CARD_PAD: f32 = 14.0;
const CARD_GAP: f32 = 12.0;
const FOOTER_PAD_Y: f32 = 13.0;
/// 底部操作栏总高：1px 分隔线 + 30px 按钮 + 上下 13px 内边距。
const FOOTER_OUTER_H: f32 = 1.0 + 30.0 + FOOTER_PAD_Y * 2.0;
/// 复制成功反馈（按钮图标切换）的持续时间。
const COPY_FEEDBACK_TTL: Duration = Duration::from_millis(1400);
/// 窗口内轻提示的持续时间。
const NOTICE_TTL: Duration = Duration::from_millis(2600);

const BOX_GREEN: Color32 = Color32::from_rgb(34, 197, 94);
const BOX_GREEN_ACTIVE: Color32 = Color32::from_rgb(74, 222, 128);

pub struct OcrWindowState {
    pub open: bool,
    pub source_image: Option<Arc<RgbaImage>>,
    pub texture: Option<TextureHandle>,
    pub language: String,
    pub available_langs: Vec<(String, String)>,
    pub is_loading: bool,
    pub rx: Option<Receiver<Result<OcrOutput, String>>>,
    pub result: Option<OcrOutput>,
    pub editable_text: String,
    pub error: Option<String>,
    pub can_append_to_overlay: bool,
    /// 右侧结果区当前页签：`false` 文本编辑，`true` 逐行列表。
    line_view: bool,
    /// 当前选中的 OCR 行索引（升序去重；原图框选与逐行列表联动高亮）。
    selected_lines: Vec<usize>,
    /// Shift 连选的锚点行。
    selection_anchor: Option<usize>,
    /// 最近一次「复制全部」的时间，用于按钮短暂成功反馈。
    copied_all_at: Option<Instant>,
    /// 最近一次逐行复制：(行索引, 时间)。
    copied_line_at: Option<(usize, Instant)>,
    /// 最近一次「复制所选」的时间，用于原图选区操作条的成功反馈。
    copied_selection_at: Option<Instant>,
    /// 窗口内轻提示（复制/导出反馈）；`OcrAction::Toast` 仍会同步发给 app。
    notice: Option<(NoticeTone, String, Instant)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NoticeTone {
    Success,
    Error,
}

impl OcrWindowState {
    pub fn new(default_lang: &str) -> Self {
        Self {
            open: false,
            source_image: None,
            texture: None,
            language: default_lang.to_string(),
            available_langs: available_ocr_languages(),
            is_loading: false,
            rx: None,
            result: None,
            editable_text: String::new(),
            error: None,
            can_append_to_overlay: false,
            line_view: false,
            selected_lines: Vec::new(),
            selection_anchor: None,
            copied_all_at: None,
            copied_line_at: None,
            copied_selection_at: None,
            notice: None,
        }
    }

    pub fn open_for_image(
        &mut self,
        ctx: &egui::Context,
        img: RgbaImage,
        can_append_to_overlay: bool,
    ) {
        self.open = true;
        self.source_image = Some(Arc::new(img));
        self.texture = None;
        self.can_append_to_overlay = can_append_to_overlay;
        // 新图像不应沿用上一张图的文本/结果（尤其上一张识别失败时）；
        // 展示页签与复制反馈一并复位。
        self.result = None;
        self.editable_text.clear();
        self.error = None;
        self.line_view = false;
        self.selected_lines.clear();
        self.selection_anchor = None;
        self.copied_all_at = None;
        self.copied_line_at = None;
        self.copied_selection_at = None;
        self.notice = None;
        self.trigger_recognize(ctx);
    }

    pub fn trigger_recognize(&mut self, ctx: &egui::Context) {
        let Some(img) = self.source_image.clone() else {
            return;
        };
        let lang = self.language.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.is_loading = true;
        self.error = None;
        // 重新识别后行索引可能与旧选中行不一致，先清空联动/反馈状态。
        self.selected_lines.clear();
        self.selection_anchor = None;
        self.copied_all_at = None;
        self.copied_line_at = None;
        self.copied_selection_at = None;
        self.notice = None;
        let wake_ctx = ctx.clone();

        std::thread::spawn(move || {
            let res = recognize_image_local(&img, &lang);
            let _ = tx.send(res);
            wake_ctx.request_repaint();
        });
    }

    pub fn poll_result(&mut self) {
        if let Some(rx) = &self.rx
            && let Ok(res) = rx.try_recv()
        {
            self.is_loading = false;
            self.rx = None;
            match res {
                Ok(out) => {
                    self.editable_text = out.full_text.clone();
                    self.result = Some(out);
                    self.error = None;
                    self.selected_lines.clear();
                    self.selection_anchor = None;
                    self.copied_line_at = None;
                    self.copied_selection_at = None;
                }
                Err(e) => {
                    self.error = Some(e);
                }
            }
        }
    }
}

pub enum OcrAction {
    AppendAsTextAnnotation(String),
    Toast(String),
}

pub fn render_ocr_window(ctx: &egui::Context, state: &mut OcrWindowState) -> Option<OcrAction> {
    state.poll_result();
    if !state.open {
        return None;
    }

    // 清理过期状态，避免“已复制”反馈或提示残留到下一次打开。
    let now = Instant::now();
    if state
        .copied_all_at
        .is_some_and(|at| now.saturating_duration_since(at) >= COPY_FEEDBACK_TTL)
    {
        state.copied_all_at = None;
    }
    if state
        .copied_line_at
        .is_some_and(|(_, at)| now.saturating_duration_since(at) >= COPY_FEEDBACK_TTL)
    {
        state.copied_line_at = None;
    }
    if state
        .notice
        .as_ref()
        .is_some_and(|(_, _, at)| now.saturating_duration_since(*at) >= NOTICE_TTL)
    {
        state.notice = None;
    }
    if state
        .copied_selection_at
        .is_some_and(|at| now.saturating_duration_since(at) >= COPY_FEEDBACK_TTL)
    {
        state.copied_selection_at = None;
    }
    // 重新识别/编辑后行数变化时，丢弃越界的选中行。
    let ocr_total = state.result.as_ref().map(|r| r.lines.len()).unwrap_or(0);
    state.selected_lines.retain(|&i| i < ocr_total);
    if state.selected_lines.is_empty() {
        state.selection_anchor = None;
    } else if state.selection_anchor.is_some_and(|a| a >= ocr_total) {
        state.selection_anchor = None;
    }

    let vp_id = ViewportId::from_hash_of("flashcap_ocr_window");
    let builder = ViewportBuilder::default()
        .with_title("FlashCap 本地文字识别 (OCR)")
        .with_inner_size(WIN_SIZE)
        .with_min_inner_size(WIN_MIN_SIZE)
        .with_clamp_size_to_monitor_size(true)
        .with_always_on_top()
        .with_resizable(true);

    let mut action: Option<OcrAction> = None;
    let mut should_close = false;

    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let vp_ctx = vp_ui.ctx().clone();
        if vp_ctx.input(|i| i.viewport().close_requested()) {
            should_close = true;
            return;
        }

        // Esc：编辑框聚焦时先交给 TextEdit 取消焦点、弹层打开时先关闭弹层；
        // 其余情况关闭窗口（关闭按钮 tooltip 亦已注明）。
        if vp_ctx.input(|i| i.key_pressed(Key::Escape))
            && !vp_ctx.text_edit_focused()
            && !vp_ctx.any_popup_open()
        {
            should_close = true;
            return;
        }

        // Ctrl+Shift+C：复制全部（不干扰编辑框的原生 Ctrl+C 复制选区）。
        // egui-winit 只把 Ctrl+C 映射为 Event::Copy，Ctrl+Shift+C 仍以按键事件到达，
        // 因此这里在绘制 TextEdit 之前消费它。
        let copy_all_shortcut = vp_ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::C)
        });
        if copy_all_shortcut && !vp_ctx.any_popup_open() {
            if copy_all_text(state, &vp_ctx, &mut action, false) {
                should_close = true;
            }
        }

        // Ctrl+C：编辑框未聚焦且原图/列表有选中行时，复制所选文本。
        // egui-winit 把 Ctrl+C 映射为 Event::Copy；编辑框聚焦时交给 TextEdit 处理。
        if !vp_ctx.text_edit_focused()
            && !vp_ctx.any_popup_open()
            && !state.selected_lines.is_empty()
            && vp_ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)))
        {
            vp_ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Copy)));
            copy_selected_lines(state, &vp_ctx, &mut action);
        }

        let panel_frame = Frame::NONE
            .fill(theme::palette().bg_panel)
            .inner_margin(Margin::same(0));
        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(vp_ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                header(ui, state, &mut should_close);
                hrule(ui, theme::palette().border_soft);

                // 先为底部操作栏预留高度，再分配主体，保证按钮区始终贴底可见。
                let body_h = (ui.available_height() - FOOTER_OUTER_H).max(0.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), body_h),
                    Layout::top_down(Align::Min),
                    |ui| body(ui, state, &vp_ctx, &mut action),
                );

                hrule(ui, theme::palette().border_soft);
                footer(ui, state, &vp_ctx, &mut action, &mut should_close);
            });

        // 窗口内轻提示：锚定在操作栏上方居中，不遮挡按钮，也不拦截点击。
        show_inline_toast(&vp_ctx, state);

        // 复制按钮反馈到期后需要一次重绘来恢复原图标/文案。
        let now = Instant::now();
        let mut wait: Option<Duration> = None;
        let mut merge = |rem: Duration| {
            wait = Some(wait.map_or(rem, |w: Duration| w.min(rem)));
        };
        if let Some(at) = state.copied_all_at {
            let rem = COPY_FEEDBACK_TTL.saturating_sub(now.saturating_duration_since(at));
            if !rem.is_zero() {
                merge(rem);
            }
        }
        if let Some((_, at)) = state.copied_line_at {
            let rem = COPY_FEEDBACK_TTL.saturating_sub(now.saturating_duration_since(at));
            if !rem.is_zero() {
                merge(rem);
            }
        }
        if let Some(at) = state.copied_selection_at {
            let rem = COPY_FEEDBACK_TTL.saturating_sub(now.saturating_duration_since(at));
            if !rem.is_zero() {
                merge(rem);
            }
        }
        if let Some((_, _, at)) = &state.notice {
            let rem = NOTICE_TTL.saturating_sub(now.saturating_duration_since(*at));
            if !rem.is_zero() {
                merge(rem);
            }
        }
        if let Some(wait) = wait {
            vp_ctx.request_repaint_after(wait.max(Duration::from_millis(10)));
        }
    });

    if should_close {
        state.open = false;
    }
    action
}

// ───────────────────────── 主体布局 ─────────────────────────

fn body(
    ui: &mut Ui,
    state: &mut OcrWindowState,
    vp_ctx: &egui::Context,
    action: &mut Option<OcrAction>,
) {
    Frame::NONE
        .inner_margin(Margin::symmetric(PAD_X as i8, BODY_PAD_Y as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            language_bar(ui, state, vp_ctx);

            if state.error.is_some() {
                ui.add_space(10.0);
                error_banner(ui, state);
            }

            ui.add_space(12.0);

            let avail_w = ui.available_width();
            let cards_h = ui.available_height();
            if cards_h < 60.0 || avail_w < 240.0 {
                return;
            }

            // 左预览约 42%，右侧结果区自适应剩余宽度；最小窗口下两侧仍保持可读。
            let left_w = (avail_w * 0.42).clamp(250.0, 380.0);
            let left_w = if avail_w - CARD_GAP - 270.0 < left_w {
                (avail_w - CARD_GAP - 270.0).max(200.0)
            } else {
                left_w
            };
            let right_w = (avail_w - left_w - CARD_GAP).max(180.0);

            let row_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(avail_w, cards_h));
            let left_rect = Rect::from_min_size(row_rect.min, Vec2::new(left_w, cards_h));
            let right_rect = Rect::from_min_size(
                Pos2::new(row_rect.min.x + left_w + CARD_GAP, row_rect.min.y),
                Vec2::new(right_w, cards_h),
            );

            // 先画右侧：逐行列表的悬停/点击/选中状态在本帧内即可传递给左侧预览，
            // 避免高亮延迟一帧。
            let mut hovered_line: Option<usize> = None;
            {
                let mut child = ui.new_child(
                    UiBuilder::new()
                        .id_salt("ocr_result_card")
                        .max_rect(right_rect)
                        .layout(Layout::top_down(Align::Min)),
                );
                result_card(&mut child, state, vp_ctx, action, &mut hovered_line);
            }

            {
                let mut child = ui.new_child(
                    UiBuilder::new()
                        .id_salt("ocr_preview_card")
                        .max_rect(left_rect)
                        .layout(Layout::top_down(Align::Min)),
                );
                preview_card(&mut child, state, vp_ctx, hovered_line, action);
            }

            ui.advance_cursor_after_rect(row_rect);
        });
}

// ───────────────────────── 顶部品牌栏 ─────────────────────────

fn header(ui: &mut Ui, state: &OcrWindowState, should_close: &mut bool) {
    Frame::NONE
        .fill(theme::palette().bg_panel)
        .inner_margin(Margin::symmetric(PAD_X as i8, HEADER_PAD_Y as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                let (badge, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
                ui.painter().rect_filled(
                    badge,
                    CornerRadius::same(11),
                    theme::palette().accent_soft,
                );
                ui.painter().rect_stroke(
                    badge,
                    CornerRadius::same(11),
                    Stroke::new(1.0, theme::palette().accent_border),
                    StrokeKind::Inside,
                );
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(badge.center(), Vec2::splat(22.0)),
                    Icon::Ocr,
                    theme::palette().accent_hover,
                    2.0,
                );
                ui.add_space(11.0);

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        RichText::new("文字识别")
                            .size(20.0)
                            .strong()
                            .color(theme::palette().text),
                    );
                    ui.label(
                        RichText::new("本地离线识别 · 图片与文本不会上传")
                            .size(11.5)
                            .color(theme::palette().text_muted),
                    );
                });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                    if icon_button(ui, Icon::Close, "关闭窗口 (Esc)", false).clicked() {
                        *should_close = true;
                    }
                    let tooltip = if state.is_loading {
                        "正在本地运行 Windows.Media.Ocr，不会上传图像".to_string()
                    } else if let Some(err) = &state.error {
                        err.clone()
                    } else if let Some(res) = &state.result {
                        format!("识别语言：{} · 共 {} 行", res.language_tag, res.lines.len())
                    } else {
                        "选择识别语言后将自动开始识别".to_string()
                    };
                    let _ = status_pill(ui, state).on_hover_text(tooltip);
                });
            });
        });
}

/// 状态胶囊：识别中 / 已识别 N 行 / 识别失败 / 等待识别。
fn status_pill(ui: &mut Ui, state: &OcrWindowState) -> Response {
    let (loading, icon, text, color) = if state.is_loading {
        (
            true,
            Icon::Refresh,
            "识别中".to_string(),
            theme::palette().accent_hover,
        )
    } else if state.error.is_some() {
        (
            false,
            Icon::Warning,
            "识别失败".to_string(),
            theme::palette().danger,
        )
    } else if let Some(res) = &state.result {
        (
            false,
            Icon::Check,
            format!("已识别 {} 行", res.lines.len()),
            theme::palette().success,
        )
    } else {
        (
            false,
            Icon::Ocr,
            "等待识别".to_string(),
            theme::palette().text_dim,
        )
    };

    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 26);
    let border = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 54);
    Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(9, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 0.0);
                if loading {
                    ui.add(egui::Spinner::new().size(12.0).color(color));
                } else {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                    draw_icon(ui.painter(), r, icon, color, 1.7);
                }
                ui.label(RichText::new(text).size(11.5).color(color));
            });
        })
        .response
}

// ───────────────────────── 语言 / 重新识别工具条 ─────────────────────────

fn language_bar(ui: &mut Ui, state: &mut OcrWindowState, vp_ctx: &egui::Context) {
    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                ui.label(
                    RichText::new("识别语言")
                        .size(11.5)
                        .color(theme::palette().text_muted),
                );

                let current_label = state
                    .available_langs
                    .iter()
                    .find(|(tag, _)| tag == &state.language)
                    .map(|(_, name)| name.clone())
                    .unwrap_or_else(|| state.language.clone());
                let mut lang_changed = false;
                egui::ComboBox::from_id_salt("ocr_lang_combo")
                    .selected_text(
                        RichText::new(current_label)
                            .size(12.5)
                            .color(theme::palette().text),
                    )
                    .width(176.0)
                    .height(240.0)
                    .show_ui(ui, |ui| {
                        for (tag, name) in &state.available_langs {
                            let selected = &state.language == tag;
                            if ui
                                .selectable_label(selected, format!("{name} ({tag})"))
                                .clicked()
                            {
                                state.language = tag.clone();
                                lang_changed = true;
                            }
                        }
                    });
                if lang_changed {
                    // 切换语言后自动重新识别（保留旧行为）。
                    state.trigger_recognize(vp_ctx);
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_retry = !state.is_loading && state.source_image.is_some();
                    let resp =
                        action_button(ui, Icon::Refresh, "重新识别", false, can_retry, false);
                    if resp.clicked() {
                        state.trigger_recognize(vp_ctx);
                    }
                    let tip = if state.is_loading {
                        "正在识别中，请稍候"
                    } else if state.source_image.is_none() {
                        "没有可重新识别的图像"
                    } else {
                        "使用当前语言重新识别原图"
                    };
                    let _ = resp.on_hover_text(tip);
                    ui.add_space(8.0);
                    ui.add(
                        Label::new(
                            RichText::new("切换语言后自动重新识别")
                                .size(10.8)
                                .color(theme::palette().text_faint),
                        )
                        .truncate(),
                    );
                });
            });
        });
}

fn error_banner(ui: &mut Ui, state: &OcrWindowState) {
    let err = state.error.clone().unwrap_or_default();
    let fill = blend_color(theme::palette().bg_surface, theme::palette().danger, 0.08);
    let border = blend_color(theme::palette().border_soft, theme::palette().danger, 0.38);
    Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                let (badge, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                ui.painter().rect_filled(
                    badge,
                    CornerRadius::same(6),
                    blend_color(theme::palette().bg_surface, theme::palette().danger, 0.18),
                );
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(badge.center(), Vec2::splat(14.0)),
                    Icon::Warning,
                    theme::palette().danger,
                    1.8,
                );
                ui.label(
                    RichText::new("识别失败")
                        .size(12.2)
                        .strong()
                        .color(theme::palette().text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let _ = ui
                        .add(
                            Label::new(
                                RichText::new(&err)
                                    .size(11.4)
                                    .color(theme::palette().text_dim),
                            )
                            .truncate(),
                        )
                        .on_hover_text(err.as_str());
                });
            });
        });
}

// ───────────────────────── 右侧：识别结果 / 逐行列表 ─────────────────────────

fn result_card(
    ui: &mut Ui,
    state: &mut OcrWindowState,
    vp_ctx: &egui::Context,
    action: &mut Option<OcrAction>,
    hovered_line: &mut Option<usize>,
) {
    let card_w = ui.available_width();
    let card_h = ui.available_height();
    let inner_w = (card_w - CARD_PAD * 2.0).max(120.0);
    let inner_h = (card_h - CARD_PAD * 2.0).max(80.0);

    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(CARD_PAD as i8))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_min_height(inner_h);
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            let lines_now = count_lines(&state.editable_text);
            let chars_now = count_chars(&state.editable_text);

            // 卡片头：标题 + 实时统计 + 触手可及的结果复制入口。
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                draw_icon(ui.painter(), r, Icon::Edit, theme::palette().accent_hover, 1.8);
                ui.label(
                    RichText::new("识别结果")
                        .size(13.2)
                        .strong()
                        .color(theme::palette().text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let has_text = !state.editable_text.trim().is_empty();
                    let can_copy = has_text && !state.is_loading;
                    let copied_all = state
                        .copied_all_at
                        .is_some_and(|at| at.elapsed() < COPY_FEEDBACK_TTL);
                    let copy_icon = if copied_all { Icon::Check } else { Icon::Copy };
                    let copy_label = if copied_all { "已复制" } else { "复制文本" };
                    let copy_resp = action_button(
                        ui,
                        copy_icon,
                        copy_label,
                        false,
                        can_copy,
                        copied_all,
                    );
                    if copy_resp.clicked() {
                        copy_all_text(state, vp_ctx, action, false);
                    }
                    let _ = copy_resp.on_hover_text(if can_copy {
                        "复制当前编辑后的全部文本 (Ctrl+Shift+C)"
                    } else {
                        "暂无可复制的文本（识别中或结果为空）"
                    });
                    ui.add_space(6.0);
                    let stat = if state.is_loading {
                        "识别中".to_string()
                    } else {
                        format!("{lines_now} 行 · {chars_now} 字符")
                    };
                    let _ = meta_pill(ui, &stat).on_hover_text(
                        "行数按换行拆分；字符数包含空格与换行。复制与导出均使用当前编辑后的文本。",
                    );
                });
            });
            ui.add_space(8.0);

            // 页签：文本编辑 / 逐行列表
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                if view_tabs(ui, &mut state.line_view, lines_now) {
                    state.copied_line_at = None;
                }
                let hint = if state.line_view {
                    "点击行选中原图 · Ctrl/Shift 多选"
                } else {
                    "Ctrl+C 复制选中"
                };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        Label::new(RichText::new(hint).size(10.6).color(theme::palette().text_faint))
                            .truncate(),
                    );
                });
            });
            ui.add_space(8.0);

            let body_h = ui.available_height().max(60.0);
            ui.allocate_ui_with_layout(
                Vec2::new(inner_w, body_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(inner_w);
                    if state.is_loading {
                        loading_state(ui, body_h, lines_now);
                    } else if state.error.is_some() && state.result.is_none() {
                        empty_state(
                            ui,
                            body_h,
                            Icon::Warning,
                            theme::palette().danger,
                            "本次未获得识别结果",
                            "可点击上方「重新识别」重试，或在 Windows 设置中检查对应的 OCR 语言包。",
                        );
                    } else if state.line_view {
                        line_list(ui, state, vp_ctx, action, hovered_line, body_h);
                    } else {
                        editor_area(ui, state, body_h);
                    }
                },
            );
        });
}

/// 分段页签：文本编辑 / 逐行列表（选中态为强调色淡底 + 描边，弱于底部主按钮）。
fn view_tabs(ui: &mut Ui, line_view: &mut bool, line_count: usize) -> bool {
    let font = FontId::proportional(12.0);
    let icon_size = 13.0;
    let gap = 4.0;
    let pad_x = 10.0;
    let seg_h = 24.0;
    let track_pad = 3.0;
    let track_h = seg_h + track_pad * 2.0;

    let items: Vec<(bool, Icon, String)> = vec![
        (false, Icon::Edit, "文本编辑".to_string()),
        (
            true,
            Icon::Ocr,
            if line_count > 0 {
                format!("逐行列表 {line_count}")
            } else {
                "逐行列表".to_string()
            },
        ),
    ];
    let p0 = ui.painter().clone();
    let widths: Vec<f32> = items
        .iter()
        .map(|(_, _, label)| {
            p0.layout_no_wrap(label.clone(), font.clone(), Color32::WHITE)
                .size()
                .x
                + icon_size
                + gap
                + pad_x * 2.0
        })
        .collect();
    let total_w: f32 = widths.iter().sum::<f32>() + track_pad * 2.0 + 2.0;
    let (_, track_rect) = ui.allocate_space(Vec2::new(total_w, track_h));
    {
        let p = ui.painter();
        p.rect_filled(track_rect, CornerRadius::same(9), theme::palette().bg_inset);
        p.rect_stroke(
            track_rect,
            CornerRadius::same(9),
            Stroke::new(1.0, theme::palette().border_soft),
            StrokeKind::Inside,
        );
    }

    let mut changed = false;
    let mut x = track_rect.min.x + track_pad;
    for (i, (val, icon, label)) in items.iter().enumerate() {
        let w = widths[i];
        let seg_rect = Rect::from_min_size(
            Pos2::new(x, track_rect.min.y + track_pad),
            Vec2::new(w, seg_h),
        );
        let id = ui.make_persistent_id(("ocr_view_tab", i));
        let resp = ui
            .interact(seg_rect, id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let selected = *line_view == *val;
        {
            let p = ui.painter();
            if selected {
                p.rect_filled(
                    seg_rect,
                    CornerRadius::same(7),
                    theme::palette().accent_soft,
                );
                p.rect_stroke(
                    seg_rect,
                    CornerRadius::same(7),
                    Stroke::new(1.0, theme::palette().accent_border),
                    StrokeKind::Inside,
                );
            } else if resp.hovered() {
                p.rect_filled(seg_rect, CornerRadius::same(7), theme::palette().bg_hover);
            }
            if resp.has_focus() {
                p.rect_stroke(
                    seg_rect,
                    CornerRadius::same(7),
                    Stroke::new(2.0, theme::palette().accent_focus),
                    StrokeKind::Inside,
                );
            }
            let fg = if selected {
                theme::palette().accent_hover
            } else if resp.hovered() {
                theme::palette().text
            } else {
                theme::palette().text_dim
            };
            let galley = p.layout_no_wrap(label.clone(), font.clone(), fg);
            let content_w = icon_size + gap + galley.size().x;
            let start_x = seg_rect.center().x - content_w / 2.0;
            let icon_rect = Rect::from_center_size(
                Pos2::new(start_x + icon_size / 2.0, seg_rect.center().y),
                Vec2::splat(icon_size),
            );
            draw_icon(p, icon_rect, *icon, fg, 1.6);
            p.galley(
                Pos2::new(
                    start_x + icon_size + gap,
                    seg_rect.center().y - galley.size().y / 2.0,
                ),
                galley,
                fg,
            );
        }
        if resp.clicked() && *line_view != *val {
            *line_view = *val;
            changed = true;
        }
        x += w + 2.0;
    }
    changed
}

fn loading_state(ui: &mut Ui, body_h: f32, had_lines: usize) {
    let top = ((body_h - 96.0) * 0.5).clamp(6.0, 72.0);
    ui.add_space(top);
    ui.vertical_centered(|ui| {
        ui.add(
            egui::Spinner::new()
                .size(26.0)
                .color(theme::palette().accent_hover),
        );
        ui.add_space(10.0);
        ui.label(
            RichText::new("正在本地识别文本…")
                .size(13.2)
                .strong()
                .color(theme::palette().text),
        );
        ui.add_space(4.0);
        if had_lines > 0 {
            ui.label(
                RichText::new("正在重新识别，完成后将更新为当前语言的结果")
                    .size(11.3)
                    .color(theme::palette().text_dim),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new("识别期间暂不可复制，请稍候")
                    .size(10.8)
                    .color(theme::palette().text_muted),
            );
        } else {
            ui.label(
                RichText::new("调用 Windows.Media.Ocr，首次识别可能需要几秒")
                    .size(11.3)
                    .color(theme::palette().text_dim),
            );
        }
    });
}

fn empty_state(ui: &mut Ui, body_h: f32, icon: Icon, tone: Color32, title: &str, hint: &str) {
    let top = ((body_h - 120.0) * 0.5).clamp(6.0, 60.0);
    ui.add_space(top);
    ui.vertical_centered(|ui| {
        let (badge, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
        ui.painter().rect_filled(
            badge,
            CornerRadius::same(12),
            blend_color(theme::palette().bg_surface, tone, 0.14),
        );
        draw_icon(
            ui.painter(),
            Rect::from_center_size(badge.center(), Vec2::splat(22.0)),
            icon,
            tone,
            1.9,
        );
        ui.add_space(10.0);
        ui.label(
            RichText::new(title)
                .size(13.0)
                .strong()
                .color(theme::palette().text),
        );
        ui.add_space(4.0);
        ui.add(
            Label::new(
                RichText::new(hint)
                    .size(11.3)
                    .color(theme::palette().text_dim),
            )
            .wrap(),
        );
    });
}

fn editor_area(ui: &mut Ui, state: &mut OcrWindowState, body_h: f32) {
    let hint = if state.result.is_some() && state.editable_text.is_empty() {
        "未识别到文字，可尝试重新识别或切换语言…"
    } else {
        "识别结果将显示在此处，可直接编辑…"
    };

    let mut text_changed = false;
    let frame_out = Frame::NONE
        .fill(theme::palette().bg_inset)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let inner_h = (body_h - 20.0).max(60.0);
            ScrollArea::vertical()
                .id_salt("ocr_edit_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let resp = ui.add_sized(
                        [ui.available_width(), inner_h],
                        egui::TextEdit::multiline(&mut state.editable_text)
                            .id_salt("ocr_edit")
                            .frame(Frame::NONE)
                            .font(FontId::monospace(13.0))
                            .text_color(theme::palette().text)
                            .hint_text(hint)
                            .margin(Margin::symmetric(0, 0)),
                    );
                    text_changed = resp.changed();
                    resp
                })
                .inner
        });

    let focused = frame_out.inner.has_focus();
    if text_changed {
        // 行内容/行数变化后，旧的选中行可能不再对应；交由用户重新在逐行列表或原图上点选。
        state.selected_lines.clear();
        state.selection_anchor = None;
        state.copied_selection_at = None;
    }
    if focused {
        ui.painter().rect_stroke(
            frame_out.response.rect,
            CornerRadius::same(8),
            Stroke::new(1.0, theme::palette().accent_border),
            StrokeKind::Inside,
        );
    }
}

fn line_list(
    ui: &mut Ui,
    state: &mut OcrWindowState,
    vp_ctx: &egui::Context,
    action: &mut Option<OcrAction>,
    hovered_line: &mut Option<usize>,
    body_h: f32,
) {
    // 逐行列表以编辑后的文本为准：复制单行与「复制全部」保持一致。
    let lines: Vec<String> = state
        .editable_text
        .lines()
        .map(|line| line.to_owned())
        .collect();
    state.selected_lines.retain(|&i| i < lines.len());
    if state.selected_lines.is_empty() {
        state.selection_anchor = None;
    }
    if lines.is_empty() {
        empty_state(
            ui,
            body_h,
            Icon::Ocr,
            theme::palette().text_muted,
            "暂无逐行结果",
            "识别完成后可在此逐行查看与复制；也可在「文本编辑」中直接编辑。",
        );
        return;
    }

    let copied_idx = state
        .copied_line_at
        .filter(|(_, at)| at.elapsed() < COPY_FEEDBACK_TTL)
        .map(|(idx, _)| idx);
    let enabled = !state.is_loading;
    let modifiers = ui.input(|i| i.modifiers);

    ScrollArea::vertical()
        .id_salt("ocr_lines_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(0.0, 6.0);
            for (i, line) in lines.iter().enumerate() {
                let selected = state.selected_lines.contains(&i);
                let hit = line_row(ui, i, line, selected, copied_idx == Some(i), enabled);
                if hit.hovered {
                    *hovered_line = Some(i);
                }
                if hit.copy_clicked {
                    copy_single_line(line, i, state, vp_ctx, action);
                } else if hit.row_clicked {
                    let only_this = state.selected_lines.len() == 1 && selected;
                    if modifiers.shift {
                        let anchor = state
                            .selection_anchor
                            .or_else(|| state.selected_lines.first().copied())
                            .unwrap_or(i);
                        let (lo, hi) = if anchor <= i {
                            (anchor, i)
                        } else {
                            (i, anchor)
                        };
                        state.selected_lines = (lo..=hi).collect();
                    } else if modifiers.command || modifiers.ctrl {
                        if let Some(pos) = state.selected_lines.iter().position(|&x| x == i) {
                            state.selected_lines.remove(pos);
                        } else {
                            let pos = state.selected_lines.partition_point(|&x| x < i);
                            state.selected_lines.insert(pos, i);
                        }
                        state.selection_anchor = Some(i);
                    } else if only_this {
                        state.selected_lines.clear();
                        state.selection_anchor = None;
                    } else {
                        state.selected_lines = vec![i];
                        state.selection_anchor = Some(i);
                    }
                    state.copied_selection_at = None;
                    state.copied_line_at = None;
                    if state.selected_lines.contains(&i) {
                        *hovered_line = Some(i);
                    }
                }
            }
        });
}

struct LineRowHit {
    row_clicked: bool,
    copy_clicked: bool,
    hovered: bool,
}

fn line_row(
    ui: &mut Ui,
    index: usize,
    text: &str,
    selected: bool,
    copied: bool,
    enabled: bool,
) -> LineRowHit {
    let row_w = ui.available_width().max(120.0);
    let row_h = 42.0;
    let (rect, row_resp) = ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());

    let copy_size = 26.0;
    let copy_rect = Rect::from_center_size(
        Pos2::new(rect.right() - 10.0 - copy_size / 2.0, rect.center().y),
        Vec2::splat(copy_size),
    );
    let copy_enabled = enabled && !text.is_empty();
    let copy_id = ui.make_persistent_id(("ocr_line_copy", index));
    let copy_resp = ui.interact(
        copy_rect,
        copy_id,
        if copy_enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let copy_resp = if copy_enabled {
        copy_resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        copy_resp
    };

    let hovered = row_resp.hovered() || copy_resp.hovered();
    let copy_clicked = copy_resp.clicked() && copy_enabled;
    let row_clicked = row_resp.clicked() && !copy_clicked;

    {
        let p = ui.painter();
        let bg = if selected {
            theme::palette().accent_soft
        } else if hovered {
            theme::palette().bg_surface_hover
        } else {
            theme::palette().bg_inset
        };
        p.rect_filled(rect, CornerRadius::same(8), bg);
        let stroke_color = if selected {
            theme::palette().accent_border
        } else if hovered {
            theme::palette().border
        } else {
            theme::palette().border_soft
        };
        p.rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, stroke_color),
            StrokeKind::Inside,
        );
        if row_resp.has_focus() {
            p.rect_stroke(
                rect,
                CornerRadius::same(8),
                Stroke::new(2.0, theme::palette().accent_focus),
                StrokeKind::Inside,
            );
        }

        // 序号徽标
        let badge_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 12.0 + 12.0, rect.center().y),
            Vec2::splat(24.0),
        );
        p.rect_filled(
            badge_rect,
            CornerRadius::same(6),
            if selected {
                theme::palette().accent
            } else {
                theme::palette().bg_card
            },
        );
        if !selected {
            p.rect_stroke(
                badge_rect,
                CornerRadius::same(6),
                Stroke::new(1.0, theme::palette().border_soft),
                StrokeKind::Inside,
            );
        }
        let badge_fg = if selected {
            Color32::WHITE
        } else {
            theme::palette().text_dim
        };
        let badge_galley = p.layout_no_wrap(
            format!("{:02}", index + 1),
            FontId::monospace(10.0),
            badge_fg,
        );
        p.galley(
            Pos2::new(
                badge_rect.center().x - badge_galley.size().x / 2.0,
                badge_rect.center().y - badge_galley.size().y / 2.0,
            ),
            badge_galley,
            badge_fg,
        );

        // 行文本：超长省略，完整内容见 tooltip；复制始终复制完整行。
        let text_left = badge_rect.right() + 10.0;
        let text_right = copy_rect.left() - 8.0;
        let max_w = (text_right - text_left).max(20.0);
        let (txt_color, txt_string) = if text.is_empty() {
            (theme::palette().text_faint, "（空行）".to_string())
        } else {
            (theme::palette().text, text.to_string())
        };
        let job = trunc_job(&txt_string, FontId::proportional(12.8), txt_color, max_w);
        let galley = p.layout_job(job);
        p.galley(
            Pos2::new(text_left, rect.center().y - galley.size().y / 2.0),
            galley,
            txt_color,
        );

        // 复制按钮
        let copy_hover = copy_enabled && copy_resp.hovered();
        let copy_fill = if copied {
            blend_color(theme::palette().bg_card, theme::palette().success, 0.24)
        } else if copy_hover {
            theme::palette().bg_hover
        } else {
            theme::palette().bg_card
        };
        p.rect_filled(copy_rect, CornerRadius::same(6), copy_fill);
        let copy_stroke = if copied {
            blend_color(theme::palette().border_soft, theme::palette().success, 0.45)
        } else if copy_hover {
            theme::palette().border
        } else {
            theme::palette().border_soft
        };
        p.rect_stroke(
            copy_rect,
            CornerRadius::same(6),
            Stroke::new(1.0, copy_stroke),
            StrokeKind::Inside,
        );
        if copy_resp.has_focus() {
            p.rect_stroke(
                copy_rect,
                CornerRadius::same(6),
                Stroke::new(2.0, theme::palette().accent_focus),
                StrokeKind::Inside,
            );
        }
        let (copy_icon, copy_color) = if copied {
            (Icon::Check, theme::palette().success)
        } else if !copy_enabled {
            (Icon::Copy, theme::palette().text_faint)
        } else if copy_hover {
            (Icon::Copy, theme::palette().text)
        } else {
            (Icon::Copy, theme::palette().text_dim)
        };
        draw_icon(
            p,
            Rect::from_center_size(copy_rect.center(), Vec2::splat(14.0)),
            copy_icon,
            copy_color,
            1.6,
        );
    }

    // tooltip 放在绘制之后，避免遮挡按钮自身状态。
    let copy_tip = if text.is_empty() {
        "空行没有可复制的内容".to_string()
    } else if copied {
        format!("已复制第 {} 行", index + 1)
    } else {
        format!("复制第 {} 行（{} 字符）", index + 1, count_chars(text))
    };
    let _ = copy_resp.on_hover_text(copy_tip);
    if !text.is_empty() {
        let _ = row_resp.on_hover_text(format!("第 {} 行：{}", index + 1, text));
    }

    LineRowHit {
        row_clicked,
        copy_clicked,
        hovered,
    }
}

// ───────────────────────── 左侧：原图预览 ─────────────────────────

fn preview_card(
    ui: &mut Ui,
    state: &mut OcrWindowState,
    vp_ctx: &egui::Context,
    hovered_line: Option<usize>,
    action: &mut Option<OcrAction>,
) {
    let card_w = ui.available_width();
    let card_h = ui.available_height();
    let inner_w = (card_w - CARD_PAD * 2.0).max(120.0);
    let inner_h = (card_h - CARD_PAD * 2.0).max(80.0);

    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(CARD_PAD as i8))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_min_height(inner_h);
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            let editable_lines: Vec<String> = state
                .editable_text
                .lines()
                .map(|line| line.to_owned())
                .collect();
            let img_dims = state
                .source_image
                .as_ref()
                .filter(|img| img.width() > 0 && img.height() > 0)
                .map(|img| (img.width(), img.height()));
            let result_info = state.result.as_ref().map(|r| {
                let boxes: Vec<(usize, PixelRect, String)> = r
                    .lines
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| l.bounds.w > 1.0 && l.bounds.h > 1.0)
                    .map(|(i, l)| (i, l.bounds, l.text.clone()))
                    .collect();
                (r.lines.len(), boxes)
            });
            let ocr_line_count = result_info.as_ref().map(|(n, _)| *n).unwrap_or(0);
            let map_ok = !state.is_loading
                && result_info.is_some()
                && ocr_line_count > 0
                && ocr_line_count == editable_lines.len();
            let selected_count = state.selected_lines.len();

            // 卡片头：标题 + 图像尺寸/行数
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                draw_icon(
                    ui.painter(),
                    r,
                    Icon::Image,
                    theme::palette().accent_hover,
                    1.8,
                );
                ui.label(
                    RichText::new("原图预览")
                        .size(13.2)
                        .strong()
                        .color(theme::palette().text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let meta = match (img_dims, state.is_loading, state.result.is_some()) {
                        (Some((w, h)), false, true) => {
                            format!("{w} × {h} · {ocr_line_count} 行")
                        }
                        (Some((w, h)), _, _) => format!("{w} × {h}"),
                        _ => "暂无原图".to_string(),
                    };
                    let _ = meta_pill(ui, &meta).on_hover_text("原图像素尺寸与当前识别结果行数");
                });
            });
            ui.add_space(6.0);

            // 图例 / 联动状态提示
            let (hint, hint_color, dot_color) = if state.is_loading {
                (
                    "正在识别，绿框将在完成后更新".to_string(),
                    theme::palette().text_muted,
                    theme::palette().text_faint,
                )
            } else if state.result.is_some() {
                if ocr_line_count == 0 {
                    (
                        "未检测到文本行，可尝试重新识别或切换语言".to_string(),
                        theme::palette().text_muted,
                        theme::palette().warning,
                    )
                } else if selected_count > 0 {
                    (
                        format!("已选 {selected_count} 行 · 可复制或继续点选"),
                        theme::palette().text_dim,
                        theme::palette().accent_hover,
                    )
                } else if map_ok {
                    (
                        "点选绿框可复制 · Ctrl/Shift 多选 · 双击复制".to_string(),
                        theme::palette().text_muted,
                        BOX_GREEN,
                    )
                } else {
                    (
                        "已编辑：行数变化，仍可点选原图复制".to_string(),
                        theme::palette().warning,
                        theme::palette().warning,
                    )
                }
            } else if state.error.is_some() {
                (
                    "识别失败，暂无文本行框".to_string(),
                    theme::palette().text_muted,
                    theme::palette().danger,
                )
            } else {
                (
                    "识别完成后将在原图上标记文本行".to_string(),
                    theme::palette().text_muted,
                    theme::palette().text_faint,
                )
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 0.0);
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 2.5, dot_color);
                ui.add(Label::new(RichText::new(hint).size(10.8).color(hint_color)).truncate());
            });
            ui.add_space(8.0);

            // 预览舞台：按可用宽高等比缩放原图（不放大），绿框坐标从原图像素映射。
            let stage_h = ui.available_height().max(80.0);
            let stage_w = inner_w;
            ui.allocate_ui_with_layout(
                Vec2::new(stage_w, stage_h),
                Layout::top_down(Align::Min),
                |ui| {
                    Frame::NONE
                        .fill(theme::palette().bg_inset)
                        .stroke(Stroke::new(1.0, theme::palette().border_soft))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            let avail = ui.available_size();
                            let content = Vec2::new(avail.x.max(20.0), avail.y.max(20.0));
                            let (rect, bg_resp) = ui.allocate_exact_size(content, Sense::click());
                            let painter = ui.painter().with_clip_rect(rect);

                            let source = state.source_image.clone();
                            let Some(img) =
                                source.filter(|img| img.width() > 0 && img.height() > 0)
                            else {
                                painter.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    "暂无原图",
                                    FontId::proportional(12.0),
                                    theme::palette().text_muted,
                                );
                                return;
                            };

                            let img_w = img.width() as f32;
                            let img_h = img.height() as f32;
                            let fit = rect.shrink(2.0);
                            let scale = ((fit.width() - 4.0) / img_w)
                                .min((fit.height() - 4.0) / img_h)
                                .min(1.0)
                                .max(0.01);
                            let disp =
                                Vec2::new((img_w * scale).max(1.0), (img_h * scale).max(1.0));
                            let img_rect = Rect::from_center_size(rect.center(), disp);

                            let tex = state.texture.get_or_insert_with(|| {
                                let size = [img.width() as usize, img.height() as usize];
                                let ci = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                                vp_ctx.load_texture("ocr_preview_tex", ci, TextureOptions::LINEAR)
                            });
                            painter.image(
                                tex.id(),
                                img_rect,
                                Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                            painter.rect_stroke(
                                img_rect,
                                CornerRadius::same(2),
                                Stroke::new(1.0, theme::palette().border),
                                StrokeKind::Outside,
                            );

                            // 只有识别完成（非加载中）才绘制绿框，避免重新识别时旧框与新状态混淆。
                            let Some((_, boxes)) = result_info.as_ref() else {
                                return;
                            };
                            if state.is_loading {
                                return;
                            }

                            let box_rects: Vec<(usize, Rect, &str)> = boxes
                                .iter()
                                .filter_map(|(i, b, original)| {
                                    let r = Rect::from_min_size(
                                        img_rect.min + Vec2::new(b.x * scale, b.y * scale),
                                        Vec2::new((b.w * scale).max(1.0), (b.h * scale).max(1.0)),
                                    )
                                    .intersect(rect);
                                    if r.is_positive() {
                                        Some((*i, r, original.as_str()))
                                    } else {
                                        None
                                    }
                                })
                                .collect();

                            let selected_set: Vec<usize> = state.selected_lines.clone();
                            let is_selected = |i: usize| selected_set.binary_search(&i).is_ok();
                            let hover_box = box_rects
                                .iter()
                                .find(|(_, r, _)| ui.rect_contains_pointer(*r))
                                .map(|(i, _, _)| *i);
                            let hover_active = hover_box
                                .or(if map_ok { hovered_line } else { None })
                                .filter(|i| !is_selected(*i));

                            // 普通绿框
                            for &(i, r, _) in &box_rects {
                                if is_selected(i) || Some(i) == hover_active {
                                    continue;
                                }
                                painter.rect_filled(
                                    r,
                                    CornerRadius::same(2),
                                    Color32::from_rgba_unmultiplied(34, 197, 94, 22),
                                );
                                painter.rect_stroke(
                                    r,
                                    CornerRadius::same(2),
                                    Stroke::new(1.2, BOX_GREEN),
                                    StrokeKind::Outside,
                                );
                            }

                            // 悬停高亮（绿色）
                            if let Some(i) = hover_active
                                && let Some(&(_, r, _)) =
                                    box_rects.iter().find(|(bi, _, _)| *bi == i)
                            {
                                paint_box_highlight(
                                    &painter,
                                    rect,
                                    r,
                                    i,
                                    Color32::from_rgba_unmultiplied(74, 222, 128, 52),
                                    BOX_GREEN_ACTIVE,
                                    Color32::from_rgb(8, 20, 12),
                                );
                            }

                            // 选中高亮（强调蓝）
                            for &(i, r, _) in &box_rects {
                                if !is_selected(i) {
                                    continue;
                                }
                                paint_box_highlight(
                                    &painter,
                                    rect,
                                    r,
                                    i,
                                    Color32::from_rgba_unmultiplied(91, 90, 216, 56),
                                    theme::palette().accent_hover,
                                    Color32::WHITE,
                                );
                            }

                            // 交互：点选、Ctrl/Shift 多选、双击复制、右键菜单
                            let modifiers = ui.input(|i| i.modifiers);
                            let mut box_clicked = false;
                            for (i, r, original) in &box_rects {
                                let i = *i;
                                let id = ui.make_persistent_id(("ocr_preview_box", i));
                                let resp = ui.interact(*r, id, Sense::click());
                                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

                                if resp.double_clicked() {
                                    box_clicked = true;
                                    if let Some(text) = preview_line_text(state, i)
                                        && !text.is_empty()
                                    {
                                        copy_single_line(&text, i, state, vp_ctx, action);
                                    }
                                } else if resp.clicked() {
                                    box_clicked = true;
                                    if modifiers.shift {
                                        let anchor = state
                                            .selection_anchor
                                            .or_else(|| state.selected_lines.first().copied())
                                            .unwrap_or(i);
                                        let (lo, hi) = if anchor <= i {
                                            (anchor, i)
                                        } else {
                                            (i, anchor)
                                        };
                                        state.selected_lines = (lo..=hi).collect();
                                        state.selection_anchor = Some(anchor);
                                    } else if modifiers.command || modifiers.ctrl {
                                        if let Some(pos) =
                                            state.selected_lines.iter().position(|&x| x == i)
                                        {
                                            state.selected_lines.remove(pos);
                                        } else {
                                            let pos =
                                                state.selected_lines.partition_point(|&x| x < i);
                                            state.selected_lines.insert(pos, i);
                                        }
                                        state.selection_anchor = Some(i);
                                    } else {
                                        state.selected_lines = vec![i];
                                        state.selection_anchor = Some(i);
                                    }
                                    state.copied_selection_at = None;
                                    state.copied_line_at = None;
                                    if map_ok && !state.selected_lines.is_empty() {
                                        state.line_view = true;
                                    }
                                }

                                let sel_count = state.selected_lines.len();
                                let has_sel = sel_count > 0;
                                resp.context_menu(|ui| {
                                    if ui.button("复制该行").clicked() {
                                        if let Some(text) = preview_line_text(state, i)
                                            && !text.is_empty()
                                        {
                                            copy_single_line(&text, i, state, vp_ctx, action);
                                        }
                                        ui.close();
                                    }
                                    if has_sel
                                        && ui
                                            .button(format!("复制所选（{sel_count} 行）"))
                                            .clicked()
                                    {
                                        copy_selected_lines(state, vp_ctx, action);
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui.button("全选").clicked() {
                                        state.selected_lines = (0..ocr_line_count).collect();
                                        state.selection_anchor = Some(0);
                                        state.copied_selection_at = None;
                                        ui.close();
                                    }
                                    if has_sel && ui.button("清除选择").clicked() {
                                        state.selected_lines.clear();
                                        state.selection_anchor = None;
                                        state.copied_selection_at = None;
                                        ui.close();
                                    }
                                });

                                let tip = if map_ok {
                                    editable_lines.get(i).map(|t| {
                                        if t.is_empty() {
                                            format!("第 {} 行（空行）", i + 1)
                                        } else {
                                            format!("第 {} 行：{}\n双击复制 · 右键更多", i + 1, t)
                                        }
                                    })
                                } else {
                                    Some(format!(
                                        "识别行 {}：{}\n双击复制 · 右键更多",
                                        i + 1,
                                        original
                                    ))
                                };
                                if let Some(tip) = tip {
                                    let _ = resp.on_hover_text(tip);
                                }
                            }

                            // 点空白处清除选择
                            if bg_resp.clicked() && !box_clicked && !state.selected_lines.is_empty()
                            {
                                state.selected_lines.clear();
                                state.selection_anchor = None;
                                state.copied_selection_at = None;
                            }

                            // 选区操作条：已选 N 行 + 复制 + 清除
                            if !state.selected_lines.is_empty() {
                                preview_selection_bar(ui, &painter, rect, state, vp_ctx, action);
                            }
                        });
                },
            );
        });
}

/// 在原图上给某个识别框画高亮底色、加粗描边与行号徽标。
fn paint_box_highlight(
    painter: &egui::Painter,
    stage_rect: Rect,
    r: Rect,
    index: usize,
    fill: Color32,
    stroke_color: Color32,
    badge_fg: Color32,
) {
    painter.rect_filled(r, CornerRadius::same(2), fill);
    painter.rect_stroke(
        r,
        CornerRadius::same(2),
        Stroke::new(2.2, stroke_color),
        StrokeKind::Outside,
    );
    let badge_galley = painter.layout_no_wrap(
        format!("{}", index + 1),
        FontId::proportional(10.0),
        badge_fg,
    );
    let bw = badge_galley.size().x + 8.0;
    let bh = 16.0;
    let bx = r.left().clamp(
        stage_rect.left() + 2.0,
        (stage_rect.right() - bw - 2.0).max(stage_rect.left() + 2.0),
    );
    let by = if r.top() - bh - 3.0 >= stage_rect.top() + 2.0 {
        r.top() - bh - 3.0
    } else {
        (r.top() + 2.0).min((stage_rect.bottom() - bh - 2.0).max(stage_rect.top() + 2.0))
    };
    let badge_rect = Rect::from_min_size(Pos2::new(bx, by), Vec2::new(bw, bh));
    painter.rect_filled(badge_rect, CornerRadius::same(5), stroke_color);
    painter.galley(
        Pos2::new(
            badge_rect.center().x - badge_galley.size().x / 2.0,
            badge_rect.center().y - badge_galley.size().y / 2.0,
        ),
        badge_galley,
        badge_fg,
    );
}

/// 原图选区操作条：悬浮在预览舞台底部居中，提供「复制所选」与「清除」。
fn preview_selection_bar(
    ui: &mut Ui,
    painter: &egui::Painter,
    stage_rect: Rect,
    state: &mut OcrWindowState,
    vp_ctx: &egui::Context,
    action: &mut Option<OcrAction>,
) {
    let count = state.selected_lines.len();
    if count == 0 {
        return;
    }
    let copied = state
        .copied_selection_at
        .is_some_and(|at| at.elapsed() < COPY_FEEDBACK_TTL);
    let label = format!("已选 {count} 行");
    let copy_label = if copied { "已复制" } else { "复制" };
    let font = FontId::proportional(11.5);
    let label_galley = painter.layout_no_wrap(label, font.clone(), theme::palette().text);
    let copy_galley = painter.layout_no_wrap(copy_label.to_string(), font, Color32::WHITE);
    let icon_w = 12.0_f32;
    let icon_gap = 4.0_f32;
    let btn_pad_x = 8.0_f32;
    let copy_btn_w = btn_pad_x * 2.0 + icon_w + icon_gap + copy_galley.size().x;
    let btn_h = 24.0_f32;
    let clear_size = 22.0_f32;
    let pad = 8.0_f32;
    let gap = 8.0_f32;
    let bar_h = 32.0_f32;
    let total_w = pad + label_galley.size().x + gap + copy_btn_w + 6.0 + clear_size + pad;
    let bar_w = total_w.min((stage_rect.width() - 8.0).max(120.0));
    let bar_x = (stage_rect.center().x - bar_w / 2.0).clamp(
        stage_rect.left() + 4.0,
        (stage_rect.right() - bar_w - 4.0).max(stage_rect.left() + 4.0),
    );
    let bar_y = (stage_rect.bottom() - bar_h - 8.0).max(stage_rect.top() + 4.0);
    let bar_rect = Rect::from_min_size(Pos2::new(bar_x, bar_y), Vec2::new(bar_w, bar_h));

    painter.rect_filled(
        bar_rect,
        CornerRadius::same(10),
        Color32::from_rgba_unmultiplied(18, 20, 27, 238),
    );
    painter.rect_stroke(
        bar_rect,
        CornerRadius::same(10),
        Stroke::new(1.0, theme::palette().accent_border),
        StrokeKind::Inside,
    );

    let cy = bar_rect.center().y;
    let mut x = bar_rect.left() + pad;
    painter.galley(
        Pos2::new(x, cy - label_galley.size().y / 2.0),
        label_galley.clone(),
        theme::palette().text,
    );
    x += label_galley.size().x + gap;

    let copy_rect =
        Rect::from_min_size(Pos2::new(x, cy - btn_h / 2.0), Vec2::new(copy_btn_w, btn_h));
    let copy_resp = ui.interact(
        copy_rect,
        ui.make_persistent_id("ocr_preview_copy_sel"),
        Sense::click(),
    );
    let copy_resp = copy_resp.on_hover_cursor(CursorIcon::PointingHand);
    let copy_fill = if copied {
        theme::palette().success
    } else if copy_resp.hovered() {
        theme::palette().accent_action_hover
    } else {
        theme::palette().accent
    };
    painter.rect_filled(copy_rect, CornerRadius::same(7), copy_fill);
    let copy_fg = Color32::WHITE;
    draw_icon(
        painter,
        Rect::from_center_size(
            Pos2::new(copy_rect.left() + btn_pad_x + icon_w / 2.0, cy),
            Vec2::splat(icon_w),
        ),
        if copied { Icon::Check } else { Icon::Copy },
        copy_fg,
        1.6,
    );
    painter.galley(
        Pos2::new(
            copy_rect.left() + btn_pad_x + icon_w + icon_gap,
            cy - copy_galley.size().y / 2.0,
        ),
        copy_galley,
        copy_fg,
    );
    if copy_resp.clicked() {
        copy_selected_lines(state, vp_ctx, action);
    }
    let _ = copy_resp.on_hover_text("复制所选文本 (Ctrl+C)");
    x += copy_btn_w + 6.0;

    let clear_rect =
        Rect::from_center_size(Pos2::new(x + clear_size / 2.0, cy), Vec2::splat(clear_size));
    let clear_resp = ui.interact(
        clear_rect,
        ui.make_persistent_id("ocr_preview_clear_sel"),
        Sense::click(),
    );
    let clear_resp = clear_resp.on_hover_cursor(CursorIcon::PointingHand);
    if clear_resp.hovered() {
        painter.rect_filled(clear_rect, CornerRadius::same(6), theme::palette().bg_hover);
    }
    draw_icon(
        painter,
        Rect::from_center_size(clear_rect.center(), Vec2::splat(12.0)),
        Icon::Close,
        if clear_resp.hovered() {
            theme::palette().text
        } else {
            theme::palette().text_dim
        },
        1.6,
    );
    if clear_resp.clicked() {
        state.selected_lines.clear();
        state.selection_anchor = None;
        state.copied_selection_at = None;
    }
    let _ = clear_resp.on_hover_text("清除选择");
}

/// 取原图第 index 个识别框对应的文本：行数未变时以编辑后的文本为准，否则回退原始 OCR 文本。
fn preview_line_text(state: &OcrWindowState, index: usize) -> Option<String> {
    let ocr = state.result.as_ref()?;
    let editable: Vec<&str> = state.editable_text.lines().collect();
    if editable.len() == ocr.lines.len()
        && let Some(t) = editable.get(index)
    {
        return Some((*t).to_string());
    }
    ocr.lines.get(index).map(|l| l.text.clone())
}

// ───────────────────────── 底部操作栏 ─────────────────────────

fn footer(
    ui: &mut Ui,
    state: &mut OcrWindowState,
    vp_ctx: &egui::Context,
    action: &mut Option<OcrAction>,
    should_close: &mut bool,
) {
    Frame::NONE
        .fill(theme::palette().bg_sidebar)
        .inner_margin(Margin::symmetric(PAD_X as i8, FOOTER_PAD_Y as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let inner_w = ui.available_width();
            let has_text = !state.editable_text.trim().is_empty();
            let can_act = has_text && !state.is_loading;
            let copied_all = state
                .copied_all_at
                .is_some_and(|at| at.elapsed() < COPY_FEEDBACK_TTL);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);

                // 左侧说明：明确复制/导出均以编辑后的文本为准；有选区时提示可复制所选。
                if inner_w >= 660.0 {
                    let sel_count = state.selected_lines.len();
                    let (tone, text) = if sel_count > 0 {
                        (
                            theme::palette().accent_hover,
                            format!("已选 {sel_count} 行 · 按 Ctrl+C 或点击原图下方「复制」"),
                        )
                    } else {
                        (
                            theme::palette().text_muted,
                            "编辑后的文本用于复制与导出".to_string(),
                        )
                    };
                    let (info_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    draw_icon(ui.painter(), info_rect, Icon::Info, tone, 1.6);
                    ui.add(Label::new(RichText::new(text).size(11.0).color(tone)).truncate());
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);

                    // 主按钮：复制全部（最右，强调色；成功后短暂变绿并显示对勾）
                    let copy_icon = if copied_all { Icon::Check } else { Icon::Copy };
                    let copy_resp =
                        action_button(ui, copy_icon, "复制全部", true, can_act, copied_all);
                    if copy_resp.clicked() {
                        if copy_all_text(state, vp_ctx, action, false) {
                            *should_close = true;
                        }
                    }
                    let _ = copy_resp.on_hover_text(if can_act {
                        "复制全部编辑结果到剪贴板 (Ctrl+Shift+C)"
                    } else {
                        "暂无可复制的文本（识别中或结果为空）"
                    });

                    // 复制全部并关闭
                    let close_resp =
                        action_button(ui, Icon::Copy, "复制全部并关闭", false, can_act, false);
                    if close_resp.clicked() {
                        if copy_all_text(state, vp_ctx, action, true) {
                            *should_close = true;
                        }
                    }
                    let _ = close_resp.on_hover_text(if can_act {
                        "复制全部编辑结果并关闭窗口"
                    } else {
                        "暂无可复制的文本（识别中或结果为空）"
                    });

                    // 追加为文字标注（仅从截图/贴图入口打开时出现；追加后关闭）
                    if state.can_append_to_overlay {
                        let append_resp =
                            action_button(ui, Icon::Edit, "追加为文字标注", false, can_act, false);
                        if append_resp.clicked() {
                            *action = Some(OcrAction::AppendAsTextAnnotation(
                                state.editable_text.clone(),
                            ));
                            *should_close = true;
                        }
                        let _ = append_resp.on_hover_text(if can_act {
                            "将当前文本追加为截图上的文字标注并关闭窗口"
                        } else {
                            "暂无可追加的文本（识别中或结果为空）"
                        });
                    }

                    // 导出 TXT
                    let export_resp =
                        action_button(ui, Icon::Save, "导出 TXT", false, can_act, false);
                    let export_clicked = export_resp.clicked();
                    let _ = export_resp.on_hover_text(if can_act {
                        "将当前文本导出为 TXT 文件…"
                    } else {
                        "暂无可导出的文本（识别中或结果为空）"
                    });
                    if export_clicked
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter("文本文件", &["txt"])
                            .set_file_name("FlashCap_OCR.txt")
                            .save_file()
                    {
                        match std::fs::write(&path, &state.editable_text) {
                            Ok(()) => {
                                set_notice(state, NoticeTone::Success, "已导出 TXT 文件");
                                *action = Some(OcrAction::Toast(format!(
                                    "已导出 TXT: {}",
                                    path.display()
                                )));
                            }
                            Err(e) => {
                                set_notice(state, NoticeTone::Error, "导出 TXT 失败");
                                *action = Some(OcrAction::Toast(format!("导出 TXT 失败: {e}")));
                            }
                        }
                    }
                });
            });
        });
}

/// 操作栏按钮：与 `icons::icon_text_button` 视觉一致，但补齐真正的禁用态
/// （淡化底色 + 弱化文字/图标 + 不响应点击）。
fn action_button(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    primary: bool,
    enabled: bool,
    success: bool,
) -> Response {
    let font = FontId::proportional(13.0);
    let text_color = if !enabled {
        theme::palette().text_faint
    } else if primary {
        Color32::WHITE
    } else if success {
        theme::palette().success
    } else {
        theme::palette().text
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, text_color);
    let pad_x = 10.0;
    let icon_w = 16.0;
    let gap = 6.0;
    let content_w = icon_w + gap + galley.size().x;
    let w = pad_x * 2.0 + content_w;
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(w, 30.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let cr = CornerRadius::same(7);

    let (fill, fg) = if !enabled {
        (theme::palette().bg_card, theme::palette().text_faint)
    } else if primary {
        if success {
            (
                if pressed {
                    Color32::from_rgb(22, 163, 120)
                } else if hovered {
                    Color32::from_rgb(74, 222, 128)
                } else {
                    theme::palette().success
                },
                Color32::WHITE,
            )
        } else if pressed || !hovered {
            (theme::palette().accent, Color32::WHITE)
        } else {
            (theme::palette().accent_action_hover, Color32::WHITE)
        }
    } else if success {
        (
            blend_color(theme::palette().bg_card, theme::palette().success, 0.16),
            theme::palette().success,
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
    if !primary || !enabled || success {
        let stroke = if success {
            if primary {
                blend_color(theme::palette().success, Color32::WHITE, 0.28)
            } else {
                blend_color(theme::palette().border_soft, theme::palette().success, 0.55)
            }
        } else if primary {
            blend_color(theme::palette().accent, theme::palette().bg_panel, 0.25)
        } else {
            theme::palette().border_soft
        };
        p.rect_stroke(rect, cr, Stroke::new(1.0, stroke), StrokeKind::Inside);
    }
    if enabled && resp.has_focus() {
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(
                1.5,
                if primary {
                    theme::palette().accent_focus
                } else {
                    theme::palette().accent_hover
                },
            ),
            StrokeKind::Inside,
        );
    }

    let start_x = rect.center().x - content_w / 2.0;
    let icon_rect = Rect::from_center_size(
        Pos2::new(start_x + icon_w / 2.0, rect.center().y),
        Vec2::splat(icon_w),
    );
    draw_icon(p, icon_rect, icon, fg, 1.6);
    p.galley(
        Pos2::new(
            start_x + icon_w + gap,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        fg,
    );
    resp
}

// ───────────────────────── 复制 / 反馈辅助 ─────────────────────────

fn copy_all_text(
    state: &mut OcrWindowState,
    vp_ctx: &egui::Context,
    action: &mut Option<OcrAction>,
    close_after: bool,
) -> bool {
    if state.is_loading || state.editable_text.trim().is_empty() {
        return false;
    }
    let text = state.editable_text.clone();
    let lines = count_lines(&text);
    let chars = count_chars(&text);
    let mut close_window = false;
    match write_text_to_clipboard(&text) {
        Ok(()) => {
            let now = Instant::now();
            state.copied_all_at = Some(now);
            state.copied_line_at = None;
            let msg = if close_after {
                format!("已复制 {lines} 行 / {chars} 字符到剪贴板，窗口已关闭")
            } else {
                format!("已复制 {lines} 行 / {chars} 字符到剪贴板")
            };
            set_notice(
                state,
                NoticeTone::Success,
                format!("已复制 {lines} 行 / {chars} 字符到剪贴板"),
            );
            *action = Some(OcrAction::Toast(msg));
            if close_after {
                close_window = true;
            }
        }
        Err(e) => {
            state.copied_all_at = None;
            let msg = format!("复制失败：{e}。请关闭占用剪贴板的程序后重试");
            set_notice(state, NoticeTone::Error, msg.clone());
            *action = Some(OcrAction::Toast(msg));
        }
    }
    vp_ctx.request_repaint();
    close_window
}

fn copy_single_line(
    line: &str,
    index: usize,
    state: &mut OcrWindowState,
    vp_ctx: &egui::Context,
    action: &mut Option<OcrAction>,
) {
    if state.is_loading || line.is_empty() {
        return;
    }
    let chars = count_chars(line);
    match write_text_to_clipboard(line) {
        Ok(()) => {
            let now = Instant::now();
            state.copied_line_at = Some((index, now));
            state.copied_all_at = None;
            state.copied_selection_at = None;
            state.selected_lines = vec![index];
            state.selection_anchor = Some(index);
            let msg = format!("已复制第 {} 行 / {} 字符到剪贴板", index + 1, chars);
            set_notice(state, NoticeTone::Success, msg.clone());
            *action = Some(OcrAction::Toast(msg));
        }
        Err(e) => {
            state.copied_line_at = None;
            let msg = format!("复制第 {} 行失败：{e}", index + 1);
            set_notice(state, NoticeTone::Error, msg.clone());
            *action = Some(OcrAction::Toast(msg));
        }
    }
    vp_ctx.request_repaint();
}

/// 复制原图 / 逐行列表中当前选中的行（按行号顺序以换行拼接）。
fn copy_selected_lines(
    state: &mut OcrWindowState,
    vp_ctx: &egui::Context,
    action: &mut Option<OcrAction>,
) {
    if state.is_loading || state.selected_lines.is_empty() {
        return;
    }
    let mut picked: Vec<String> = Vec::new();
    for &i in &state.selected_lines {
        if let Some(text) = preview_line_text(state, i)
            && !text.is_empty()
        {
            picked.push(text);
        }
    }
    if picked.is_empty() {
        return;
    }
    let lines = picked.len();
    let text = picked.join("\n");
    let chars = count_chars(&text);
    match write_text_to_clipboard(&text) {
        Ok(()) => {
            let now = Instant::now();
            state.copied_selection_at = Some(now);
            state.copied_line_at = None;
            state.copied_all_at = None;
            let msg = format!("已复制所选 {lines} 行 / {chars} 字符到剪贴板");
            set_notice(state, NoticeTone::Success, msg.clone());
            *action = Some(OcrAction::Toast(msg));
        }
        Err(e) => {
            state.copied_selection_at = None;
            let msg = format!("复制所选失败：{e}");
            set_notice(state, NoticeTone::Error, msg.clone());
            *action = Some(OcrAction::Toast(msg));
        }
    }
    vp_ctx.request_repaint();
}

fn set_notice(state: &mut OcrWindowState, tone: NoticeTone, text: impl Into<String>) {
    state.notice = Some((tone, text.into(), Instant::now()));
}

/// 窗口内 Toast：悬浮于底部操作栏上方，避免悬浮条隐藏时复制成功却无反馈。
fn show_inline_toast(vp_ctx: &egui::Context, state: &mut OcrWindowState) {
    let Some((tone, text, at)) = state.notice.clone() else {
        return;
    };
    let elapsed = at.elapsed();
    if elapsed >= NOTICE_TTL {
        state.notice = None;
        return;
    }
    let remaining = NOTICE_TTL - elapsed;
    let color = match tone {
        NoticeTone::Success => theme::palette().success,
        NoticeTone::Error => theme::palette().danger,
    };
    let icon = match tone {
        NoticeTone::Success => Icon::Check,
        NoticeTone::Error => Icon::Warning,
    };
    let border = blend_color(theme::palette().border_soft, color, 0.55);

    egui::Area::new(egui::Id::unique("ocr_inline_toast"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, [0.0, -(FOOTER_OUTER_H + 10.0)])
        .interactable(false)
        .show(vp_ctx, |ui| {
            Frame::NONE
                .fill(theme::palette().bg_card)
                .stroke(Stroke::new(1.0, border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        draw_icon(ui.painter(), r, icon, color, 1.8);
                        ui.label(RichText::new(&text).size(12.0).color(theme::palette().text));
                    });
                });
        });
    // 到期后重绘一次，让提示自动消失。
    vp_ctx.request_repaint_after(remaining);
}

// ───────────────────────── 通用小组件 ─────────────────────────

fn meta_pill(ui: &mut Ui, text: &str) -> Response {
    Frame::NONE
        .fill(theme::palette().bg_inset)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .size(10.8)
                    .color(theme::palette().text_dim),
            );
        })
        .response
}

fn hrule(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(0), color);
}

fn trunc_job(text: &str, font: FontId, color: Color32, max_width: f32) -> LayoutJob {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(max_width.max(8.0));
    job
}

fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

fn count_chars(text: &str) -> usize {
    text.chars().count()
}
