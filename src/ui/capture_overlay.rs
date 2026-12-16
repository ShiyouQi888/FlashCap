use crate::core::annotation::{
    AnnotationItem, AnnotationKind, AnnotationTool, PixelPoint, PixelRect, ResizeHandle, RgbaColor,
};
use crate::core::config::AppConfig;
use crate::core::state::{CaptureSession, TextDraft};
use crate::ui::icons::{Icon, draw_icon};
use crate::ui::theme;
use egui::{
    Align2, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Frame, Key, Margin, Painter,
    Pos2, Rect, Sense, Shape, Stroke, TextureHandle, TextureOptions, Vec2, ViewportBuilder,
    ViewportCommand, ViewportId,
};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelHandle {
    NW,
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
}

#[derive(Debug, Clone)]
pub enum OverlayDragMode {
    CreatingSelection {
        anchor: PixelPoint,
    },
    MovingSelection {
        last_pt: PixelPoint,
    },
    ResizingSelection {
        handle: SelHandle,
    },
    DrawingAnnotation {
        draft: AnnotationKind,
    },
    MovingAnnotation {
        id: u64,
        last_pt: PixelPoint,
        undo_pushed: bool,
    },
    ResizingAnnotation {
        id: u64,
        handle: ResizeHandle,
        undo_pushed: bool,
    },
}

pub struct CaptureOverlayUi {
    pub texture: Option<TextureHandle>,
    pub drag_mode: Option<OverlayDragMode>,
    pub pointer_down_start: Option<PixelPoint>,
    /// 避免打开覆盖层时的预设按钮释放事件被误认为“确认位置”。
    pub preset_click_armed: bool,
    pub opened_at: Instant,
}

impl Default for CaptureOverlayUi {
    fn default() -> Self {
        Self {
            texture: None,
            drag_mode: None,
            pointer_down_start: None,
            preset_click_armed: false,
            opened_at: Instant::now(),
        }
    }
}

impl CaptureOverlayUi {
    pub fn reset(&mut self) {
        self.texture = None;
        self.drag_mode = None;
        self.pointer_down_start = None;
        self.preset_click_armed = false;
        self.opened_at = Instant::now();
    }
}

pub enum OverlayAction {
    Cancel,
    CopyToClipboard,
    SaveQuickOrDialog {
        quick: bool,
    },
    PinSelection,
    RunOcr,
    StartScrollCapture,
    /// v1.2：录制当前框选的区域/窗口
    RecordSelection,
}

pub fn render_capture_overlay(
    ctx: &egui::Context,
    session: &mut CaptureSession,
    overlay_ui: &mut CaptureOverlayUi,
    config: &AppConfig,
) -> Option<OverlayAction> {
    let vp_id = ViewportId::from_hash_of("flashcap_capture_overlay");
    let ppp = ctx.pixels_per_point().max(1.0);
    let pos_logical = [session.virtual_rect.x / ppp, session.virtual_rect.y / ppp];
    let size_logical = [
        (session.virtual_rect.w / ppp).max(200.0),
        (session.virtual_rect.h / ppp).max(200.0),
    ];

    let builder = ViewportBuilder::default()
        .with_title("FlashCap Capture Overlay")
        .with_decorations(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_position(pos_logical)
        .with_inner_size(size_logical);

    let mut result_action: Option<OverlayAction> = None;

    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let vp_ctx = vp_ui.ctx().clone();
        if vp_ctx.input(|i| i.viewport().close_requested()) {
            result_action = Some(OverlayAction::Cancel);
            return;
        }

        let tex = overlay_ui.texture.get_or_insert_with(|| {
            let size = [
                session.base_image.width() as usize,
                session.base_image.height() as usize,
            ];
            let color_img = ColorImage::from_rgba_unmultiplied(size, session.base_image.as_raw());
            vp_ctx.load_texture("flashcap_capture_bg", color_img, TextureOptions::NEAREST)
        });

        let is_typing_text = session.text_draft.is_some();

        // 键盘快捷键处理
        vp_ctx.input(|i| {
            // Esc 分级退出
            if i.key_pressed(Key::Escape) {
                if session.text_draft.is_some() {
                    session.text_draft = None;
                } else {
                    result_action = Some(OverlayAction::Cancel);
                }
                return;
            }

            if is_typing_text {
                if i.modifiers.ctrl && i.key_pressed(Key::Enter) {
                    commit_text_draft(session);
                }
                return;
            }

            // 撤销 / 重做 / 删除
            if i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(Key::Z) {
                session.annotations.undo();
            } else if (i.modifiers.ctrl && i.key_pressed(Key::Y))
                || (i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(Key::Z))
            {
                session.annotations.redo();
            } else if i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace) {
                session.annotations.delete_selected();
            }

            // 选区确认后的输出热键
            if session.selection_confirmed {
                if i.modifiers.ctrl && i.key_pressed(Key::C) {
                    result_action = Some(OverlayAction::CopyToClipboard);
                    return;
                }
                if i.modifiers.ctrl && i.key_pressed(Key::S) {
                    result_action = Some(OverlayAction::SaveQuickOrDialog { quick: false });
                    return;
                }
                if i.key_pressed(Key::Enter) && config.capture.copy_on_enter {
                    result_action = Some(OverlayAction::CopyToClipboard);
                    return;
                }
                if i.key_pressed(Key::P) || (i.modifiers.ctrl && i.key_pressed(Key::T)) {
                    result_action = Some(OverlayAction::PinSelection);
                    return;
                }

                // 方向键微调选区或选中标注
                let step = if i.modifiers.shift { 10.0 } else { 1.0 };
                let (mut dx, mut dy) = (0.0, 0.0);
                if i.key_pressed(Key::ArrowLeft) {
                    dx -= step;
                }
                if i.key_pressed(Key::ArrowRight) {
                    dx += step;
                }
                if i.key_pressed(Key::ArrowUp) {
                    dy -= step;
                }
                if i.key_pressed(Key::ArrowDown) {
                    dy += step;
                }
                if dx != 0.0 || dy != 0.0 {
                    if let Some(sel_id) = session.annotations.selected_id {
                        session.annotations.snapshot_for_undo();
                        if let Some(item) = session.annotations.get_mut(sel_id) {
                            item.translate(dx, dy);
                        }
                    } else if let Some(sel) = session.selection {
                        session.selection =
                            Some(sel.translate_clamped(dx, dy, session.image_bounds()));
                    }
                }

                // 工具切换单键
                if !i.modifiers.ctrl && !i.modifiers.alt {
                    if i.key_pressed(Key::V) {
                        session.active_tool = AnnotationTool::Select;
                    } else if i.key_pressed(Key::R) {
                        session.active_tool = AnnotationTool::Rect;
                    } else if i.key_pressed(Key::O) {
                        session.active_tool = AnnotationTool::Ellipse;
                    } else if i.key_pressed(Key::A) {
                        session.active_tool = AnnotationTool::Arrow;
                    } else if i.key_pressed(Key::B) {
                        session.active_tool = AnnotationTool::Brush;
                    } else if i.key_pressed(Key::H) {
                        session.active_tool = AnnotationTool::Highlighter;
                    } else if i.key_pressed(Key::T) {
                        session.active_tool = AnnotationTool::Text;
                    } else if i.key_pressed(Key::M) {
                        session.active_tool = AnnotationTool::Mosaic;
                    } else if i.key_pressed(Key::S) {
                        result_action = Some(OverlayAction::StartScrollCapture);
                        return;
                    }
                }
            } else {
                // 未确认选区前：W 切换窗口识别，C 复制放大镜 HEX 色值
                if session.record_preset.is_none() && !i.modifiers.ctrl && i.key_pressed(Key::W) {
                    session.window_detect_enabled = !session.window_detect_enabled;
                    let state = if session.window_detect_enabled {
                        "开启"
                    } else {
                        "关闭"
                    };
                    session.set_toast(format!("窗口智能识别已{state}"));
                }
            }
        });

        if result_action.is_some() {
            return;
        }

        let frame = Frame::NONE.fill(Color32::BLACK);
        egui::CentralPanel::default()
            .frame(frame)
            .show(vp_ui, |ui| {
                let screen_rect = ui.max_rect();
                let canvas_resp = ui.allocate_rect(screen_rect, Sense::click_and_drag());
                let painter = ui.painter();

                // 1. 绘制全屏截图底图
                painter.image(
                    tex.id(),
                    screen_rect,
                    Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );

                let img_w = session.base_image.width() as f32;
                let img_h = session.base_image.height() as f32;

                let to_pixel = |pos: Pos2| -> PixelPoint {
                    let nx = ((pos.x - screen_rect.min.x) / screen_rect.width().max(1.0))
                        .clamp(0.0, 1.0);
                    let ny = ((pos.y - screen_rect.min.y) / screen_rect.height().max(1.0))
                        .clamp(0.0, 1.0);
                    PixelPoint::new(nx * img_w, ny * img_h)
                };

                let to_screen = |pt: PixelPoint| -> Pos2 {
                    let sx = screen_rect.min.x + (pt.x / img_w.max(1.0)) * screen_rect.width();
                    let sy = screen_rect.min.y + (pt.y / img_h.max(1.0)) * screen_rect.height();
                    Pos2::new(sx, sy)
                };

                let rect_to_screen = |r: PixelRect| -> Rect {
                    Rect::from_min_max(
                        to_screen(PixelPoint::new(r.x, r.y)),
                        to_screen(PixelPoint::new(r.right(), r.bottom())),
                    )
                };

                let hover_pos = vp_ctx.input(|i| i.pointer.hover_pos());
                let modifiers = vp_ctx.input(|i| i.modifiers);
                let primary_down = vp_ctx.input(|i| i.pointer.primary_down());
                let primary_pressed = vp_ctx.input(|i| i.pointer.primary_pressed());
                let primary_released = vp_ctx.input(|i| i.pointer.primary_released());

                // 2. 右键取消或退出选区
                if canvas_resp.secondary_clicked() {
                    if session.text_draft.is_some() {
                        session.text_draft = None;
                    } else if session.selection_confirmed {
                        session.selection_confirmed = false;
                        session.selection = None;
                        session.annotations = Default::default();
                        overlay_ui.drag_mode = None;
                    } else {
                        result_action = Some(OverlayAction::Cancel);
                        return;
                    }
                }

                // 3. 捕获交互逻辑（确保点击工具栏时不穿透到底层画布）
                let pointer_in_canvas = canvas_resp.hovered() || overlay_ui.drag_mode.is_some();

                if !session.selection_confirmed {
                    if let Some(preset) = session.record_preset {
                        // 固定尺寸预设：按鼠标当前所在显示器定位，允许跨显示器移动预览。
                        session.hovered_window = None;
                        let preview = hover_pos.map(|hp| {
                            let cursor = to_pixel(hp);
                            let monitor_bounds: Vec<PixelRect> = session
                                .monitors
                                .iter()
                                .map(|monitor| {
                                    PixelRect::new(
                                        monitor.x as f32 - session.virtual_rect.x,
                                        monitor.y as f32 - session.virtual_rect.y,
                                        monitor.width as f32,
                                        monitor.height as f32,
                                    )
                                })
                                .collect();
                            let bounds = monitor_bounds
                                .iter()
                                .find(|bounds| bounds.contains(cursor))
                                .copied()
                                .or_else(|| {
                                    monitor_bounds.iter().copied().min_by(|a, b| {
                                        distance_to_rect(cursor, *a)
                                            .total_cmp(&distance_to_rect(cursor, *b))
                                    })
                                })
                                .unwrap_or_else(|| session.image_bounds());
                            let width = (preset.width as f32).min(bounds.w);
                            let height = (preset.height as f32).min(bounds.h);
                            let x =
                                (cursor.x - width * 0.5).clamp(bounds.x, bounds.right() - width);
                            let y =
                                (cursor.y - height * 0.5).clamp(bounds.y, bounds.bottom() - height);
                            PixelRect::new(x, y, width, height)
                        });
                        if let Some(preview) = preview {
                            session.selection = Some(preview);
                        }

                        // 仅确认一次新的鼠标按下与释放，避免从设置窗切换时继承旧的释放事件。
                        let armed_before_release = overlay_ui.preset_click_armed;
                        if primary_released {
                            overlay_ui.preset_click_armed = false;
                            if armed_before_release && canvas_resp.hovered() {
                                if let Some(preview) = preview {
                                    session.selection = Some(preview);
                                    session.selection_confirmed = true;
                                    result_action = Some(OverlayAction::RecordSelection);
                                }
                            }
                        }
                        if primary_pressed && canvas_resp.hovered() {
                            overlay_ui.preset_click_armed = true;
                        }
                    } else {
                        // 悬停窗口探测
                        session.hovered_window = if session.window_detect_enabled
                            && overlay_ui.drag_mode.is_none()
                            && let Some(hp) = hover_pos
                        {
                            let px = to_pixel(hp);
                            session.windows.iter().position(|w| w.rect.contains(px))
                        } else {
                            None
                        };

                        // 按下开始框选
                        if primary_pressed
                            && canvas_resp.hovered()
                            && let Some(hp) = hover_pos
                        {
                            let pt = to_pixel(hp);
                            overlay_ui.pointer_down_start = Some(pt);
                            overlay_ui.drag_mode =
                                Some(OverlayDragMode::CreatingSelection { anchor: pt });
                        }

                        // 拖拽更新选区
                        if primary_down
                            && let Some(OverlayDragMode::CreatingSelection { anchor }) =
                                &overlay_ui.drag_mode
                            && let Some(hp) = hover_pos
                        {
                            let cur = to_pixel(hp);
                            if cur.distance_to(*anchor) > 3.0 {
                                let rect = compute_selection_rect(
                                    *anchor,
                                    cur,
                                    modifiers.shift,
                                    modifiers.alt,
                                    session.image_bounds(),
                                );
                                session.selection = Some(rect);
                            }
                        }

                        // 松开确认选区（或单击选中悬停窗口）
                        if primary_released
                            && let Some(OverlayDragMode::CreatingSelection { anchor }) =
                                overlay_ui.drag_mode.take()
                        {
                            let cur = hover_pos.map(to_pixel).unwrap_or(anchor);
                            if cur.distance_to(anchor) <= 3.0 {
                                // 注意：按下时 drag_mode 已置为 CreatingSelection，本帧上方悬停探测
                                // 会因此跳过，不能用 session.hovered_window 判断，需按松开位置重新命中。
                                if session.window_detect_enabled
                                    && let Some(win_idx) =
                                        session.windows.iter().position(|w| w.rect.contains(cur))
                                    && let Some(win) = session.windows.get(win_idx)
                                {
                                    session.selection = Some(win.rect);
                                    session.selection_confirmed = true;
                                    if session.record_select {
                                        result_action = Some(OverlayAction::RecordSelection);
                                    }
                                } else if session.record_select {
                                    session.set_toast("请单击要录制的窗口，或按住拖动框选录制区域");
                                }
                            } else {
                                let rect = compute_selection_rect(
                                    anchor,
                                    cur,
                                    modifiers.shift,
                                    modifiers.alt,
                                    session.image_bounds(),
                                );
                                if rect.w >= 1.0 && rect.h >= 1.0 {
                                    session.selection = Some(rect);
                                    session.selection_confirmed = true;
                                    if session.record_select {
                                        result_action = Some(OverlayAction::RecordSelection);
                                    }
                                } else {
                                    session.selection = None;
                                    session.set_toast("选区小于 1×1 px，请重新框选");
                                }
                            }
                            overlay_ui.pointer_down_start = None;
                        }
                    }
                } else if !session.record_select
                    && let Some(sel) = session.selection
                {
                    let sel_screen = rect_to_screen(sel);

                    // 若按下画布且当前在文本编辑，先提交文本
                    if primary_pressed && canvas_resp.hovered() && session.text_draft.is_some() {
                        commit_text_draft(session);
                    } else if primary_pressed
                        && pointer_in_canvas
                        && canvas_resp.hovered()
                        && let Some(hp) = hover_pos
                    {
                        let px = to_pixel(hp);

                        // A. 检查是否点击了选区控制点（在 Select 工具下或任何工具边缘微调）
                        if session.active_tool == AnnotationTool::Select
                            && let Some(handle) = hit_test_selection_handle(hp, sel_screen)
                        {
                            overlay_ui.drag_mode =
                                Some(OverlayDragMode::ResizingSelection { handle });
                        } else if session.active_tool == AnnotationTool::Select {
                            // B. 检查是否点击了已有标注的控制点或本体
                            let hit_ann_handle = session.annotations.selected_id.and_then(|sid| {
                                let item = session.annotations.get(sid)?;
                                let (p0, p1) = item.endpoints()?;
                                if hp.distance(to_screen(p0)) <= 9.0 {
                                    Some((sid, ResizeHandle::Start))
                                } else if hp.distance(to_screen(p1)) <= 9.0 {
                                    Some((sid, ResizeHandle::End))
                                } else {
                                    None
                                }
                            });

                            if let Some((id, handle)) = hit_ann_handle {
                                overlay_ui.drag_mode = Some(OverlayDragMode::ResizingAnnotation {
                                    id,
                                    handle,
                                    undo_pushed: false,
                                });
                            } else if let Some(hit_id) =
                                session.annotations.hit_test_topmost(px, 8.0)
                            {
                                session.annotations.selected_id = Some(hit_id);
                                overlay_ui.drag_mode = Some(OverlayDragMode::MovingAnnotation {
                                    id: hit_id,
                                    last_pt: px,
                                    undo_pushed: false,
                                });
                            } else {
                                session.annotations.selected_id = None;
                                if sel.contains(px) {
                                    overlay_ui.drag_mode =
                                        Some(OverlayDragMode::MovingSelection { last_pt: px });
                                }
                            }
                        } else if sel.contains(px) {
                            // C. 激活了具体标注工具并在选区内落笔
                            match session.active_tool {
                                AnnotationTool::Text => {
                                    // 如果双击了已有文本对象则编辑它，否则新建文本草稿
                                    if let Some(hit_id) =
                                        session.annotations.hit_test_topmost(px, 6.0)
                                        && let Some(item) = session.annotations.get(hit_id)
                                        && let AnnotationKind::Text { pos, text, .. } = &item.kind
                                    {
                                        session.text_draft = Some(TextDraft {
                                            pos: *pos,
                                            text: text.clone(),
                                            editing_existing_id: Some(hit_id),
                                            request_focus: true,
                                        });
                                    } else {
                                        session.text_draft = Some(TextDraft {
                                            pos: px,
                                            text: String::new(),
                                            editing_existing_id: None,
                                            request_focus: true,
                                        });
                                    }
                                }
                                tool => {
                                    if !session.annotations.can_add_more() {
                                        session.set_toast("标注数量已达上限（200 个）");
                                    } else {
                                        let draft =
                                            create_draft_annotation(tool, px, &session.tool_style);
                                        overlay_ui.drag_mode =
                                            Some(OverlayDragMode::DrawingAnnotation { draft });
                                    }
                                }
                            }
                        }
                    }

                    // 拖拽更新
                    if primary_down && let Some(hp) = hover_pos {
                        let px = to_pixel(hp);
                        match &mut overlay_ui.drag_mode {
                            Some(OverlayDragMode::MovingSelection { last_pt }) => {
                                let dx = px.x - last_pt.x;
                                let dy = px.y - last_pt.y;
                                *last_pt = px;
                                session.selection =
                                    Some(sel.translate_clamped(dx, dy, session.image_bounds()));
                            }
                            Some(OverlayDragMode::ResizingSelection { handle }) => {
                                let clamped =
                                    PixelPoint::new(px.x.clamp(0.0, img_w), px.y.clamp(0.0, img_h));
                                session.selection =
                                    Some(resize_rect_with_handle(sel, *handle, clamped));
                            }
                            Some(OverlayDragMode::MovingAnnotation {
                                id,
                                last_pt,
                                undo_pushed,
                            }) => {
                                let dx = px.x - last_pt.x;
                                let dy = px.y - last_pt.y;
                                if (dx.abs() > 0.1 || dy.abs() > 0.1) && !*undo_pushed {
                                    session.annotations.snapshot_for_undo();
                                    *undo_pushed = true;
                                }
                                *last_pt = px;
                                if let Some(item) = session.annotations.get_mut(*id) {
                                    item.translate(dx, dy);
                                }
                            }
                            Some(OverlayDragMode::ResizingAnnotation {
                                id,
                                handle,
                                undo_pushed,
                            }) => {
                                if !*undo_pushed {
                                    session.annotations.snapshot_for_undo();
                                    *undo_pushed = true;
                                }
                                if let Some(item) = session.annotations.get_mut(*id) {
                                    item.set_handle(*handle, px);
                                }
                            }
                            Some(OverlayDragMode::DrawingAnnotation { draft }) => {
                                update_draft_annotation(draft, px, modifiers.shift, sel);
                            }
                            _ => {}
                        }
                    }

                    // 松开提交
                    if primary_released && let Some(mode) = overlay_ui.drag_mode.take() {
                        if let OverlayDragMode::DrawingAnnotation { draft } = mode
                            && is_draft_valid(&draft)
                            && let Err(e) = session.annotations.add_item(draft)
                        {
                            session.set_toast(e);
                        }
                    }
                }

                // 4. 绘制遮罩、选区与标注
                let active_rect = session.selection.or_else(|| {
                    session
                        .hovered_window
                        .and_then(|idx| session.windows.get(idx))
                        .map(|w| w.rect)
                });

                if let Some(r) = active_rect {
                    let sr = rect_to_screen(r);
                    draw_dimmed_surround(painter, screen_rect, sr);

                    // 先画底层马赛克实时预览（裁剪到选区内）
                    let clipped = painter.with_clip_rect(sr);
                    for item in &session.annotations.items {
                        if matches!(item.kind, AnnotationKind::Mosaic { .. }) {
                            draw_annotation_preview(&clipped, item, session, &to_screen);
                        }
                    }
                    if let Some(OverlayDragMode::DrawingAnnotation { draft }) =
                        &overlay_ui.drag_mode
                        && matches!(draft, AnnotationKind::Mosaic { .. })
                    {
                        let temp = AnnotationItem {
                            id: 0,
                            kind: draft.clone(),
                        };
                        draw_annotation_preview(&clipped, &temp, session, &to_screen);
                    }

                    // 再画矢量标注
                    for item in &session.annotations.items {
                        if !matches!(item.kind, AnnotationKind::Mosaic { .. }) {
                            draw_annotation_preview(&clipped, item, session, &to_screen);
                        }
                    }
                    if let Some(OverlayDragMode::DrawingAnnotation { draft }) =
                        &overlay_ui.drag_mode
                        && !matches!(draft, AnnotationKind::Mosaic { .. })
                    {
                        let temp = AnnotationItem {
                            id: 0,
                            kind: draft.clone(),
                        };
                        draw_annotation_preview(&clipped, &temp, session, &to_screen);
                    }

                    // 绘制选中标注的编辑手柄
                    if session.selection_confirmed
                        && let Some(sel_id) = session.annotations.selected_id
                        && let Some(item) = session.annotations.get(sel_id)
                    {
                        draw_selected_annotation_gizmo(painter, item, &to_screen);
                    }

                    // 实时预览水印效果（裁剪到选区）
                    if session.selection_confirmed && session.watermark.enabled {
                        draw_watermark_preview(&clipped, sr, &session.watermark);
                    }

                    // 选区主边框
                    let border_color = if session.selection.is_some() {
                        theme::palette().accent
                    } else {
                        theme::palette().accent_hover
                    };
                    painter.rect_stroke(
                        sr,
                        CornerRadius::ZERO,
                        Stroke::new(2.0, border_color),
                        egui::StrokeKind::Outside,
                    );

                    // 选区 8 个控制点
                    if session.selection_confirmed && session.active_tool == AnnotationTool::Select
                    {
                        for pos in selection_handle_positions(sr) {
                            painter.rect_filled(
                                Rect::from_center_size(pos, Vec2::splat(8.0)),
                                CornerRadius::same(2),
                                Color32::WHITE,
                            );
                            painter.rect_stroke(
                                Rect::from_center_size(pos, Vec2::splat(8.0)),
                                CornerRadius::same(2),
                                Stroke::new(1.5, theme::palette().accent),
                                egui::StrokeKind::Outside,
                            );
                        }
                    }

                    // 尺寸/窗口标题铭牌
                    let badge_text = if session.selection.is_some() {
                        format!("{} × {} px", r.w.round() as u32, r.h.round() as u32)
                    } else if let Some(win_idx) = session.hovered_window
                        && let Some(w) = session.windows.get(win_idx)
                    {
                        let title_short: String = w.title.chars().take(24).collect();
                        let elev_tag = if w.is_elevated { " [提权]" } else { "" };
                        let mode_tag =
                            if session.mode == crate::core::state::CaptureMode::WindowOnly {
                                "[窗口] "
                            } else {
                                ""
                            };
                        format!(
                            "{mode_tag}{} · {title_short}{elev_tag}  ({}×{})",
                            w.app_name,
                            r.w.round() as u32,
                            r.h.round() as u32
                        )
                    } else {
                        String::new()
                    };
                    if !badge_text.is_empty() {
                        let badge_y = if sr.min.y > screen_rect.min.y + 28.0 {
                            sr.min.y - 24.0
                        } else {
                            sr.min.y + 6.0
                        };
                        let badge_pos = Pos2::new(sr.min.x.max(screen_rect.min.x + 6.0), badge_y);
                        draw_pill_label(painter, badge_pos, &badge_text);
                    }

                    // v1.2：悬停窗口详细信息面板（窗口识别 F-WID-01）
                    // 仅在未确认选区且悬停到窗口时展示，含标题/进程/PID/物理边界与可执行动作提示。
                    if session.selection.is_none()
                        && session.window_detect_enabled
                        && let Some(win_idx) = session.hovered_window
                        && let Some(win) = session.windows.get(win_idx)
                    {
                        let info = WindowInfoSnapshot {
                            title: win.title.clone(),
                            app_name: win.app_name.clone(),
                            pid: win.pid,
                            is_elevated: win.is_elevated,
                            x: (session.virtual_rect.x + win.rect.x).round() as i32,
                            y: (session.virtual_rect.y + win.rect.y).round() as i32,
                            w: win.rect.w.round() as u32,
                            h: win.rect.h.round() as u32,
                            scrollable: win.rect.h > screen_rect.height(),
                        };
                        let anchor = Pos2::new(
                            (sr.min.x + 12.0)
                                .min(screen_rect.max.x - 300.0)
                                .max(screen_rect.min.x + 6.0),
                            (sr.max.y + 10.0)
                                .min(screen_rect.max.y - 170.0)
                                .max(screen_rect.min.y + 6.0),
                        );
                        draw_window_info_panel(painter, anchor, &info);

                        // I 键：仅识别信息——把窗口元数据复制到剪贴板，不改变选区
                        if !vp_ctx.input(|i| i.modifiers.ctrl || i.modifiers.alt)
                            && vp_ctx.input(|i| i.key_pressed(Key::I))
                        {
                            let text = info.describe();
                            vp_ctx.copy_text(text);
                            session.set_toast("已复制窗口识别信息到剪贴板");
                        }
                    }
                } else {
                    // 全屏半暗遮罩
                    painter.rect_filled(
                        screen_rect,
                        CornerRadius::ZERO,
                        Color32::from_black_alpha(110),
                    );
                }

                // 5. 未确认选区前显示像素放大镜与取色器
                if !session.selection_confirmed
                    && !session.record_select
                    && let Some(hp) = hover_pos
                {
                    let px = to_pixel(hp);
                    let hex = draw_magnifier(painter, screen_rect, hp, px, &session.base_image);
                    if vp_ctx.input(|i| !i.modifiers.ctrl && i.key_pressed(Key::C)) {
                        vp_ctx.copy_text(hex.clone());
                        session.set_toast(format!("已复制色值 {hex}"));
                    }
                }

                // 6. 原地内联文字输入框
                if let Some(draft) = &mut session.text_draft {
                    let draft_screen_pos = to_screen(draft.pos);
                    let area_id = egui::Id::unique("flashcap_inline_text_draft");
                    egui::Area::new(area_id)
                        .fixed_pos(draft_screen_pos)
                        .order(egui::Order::Foreground)
                        .show(&vp_ctx, |ui| {
                            Frame::NONE
                                .fill(Color32::from_rgba_unmultiplied(18, 20, 26, 225))
                                .stroke(Stroke::new(1.5, theme::palette().accent_focus))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::same(6))
                                .show(ui, |ui| {
                                    let te = egui::TextEdit::multiline(&mut draft.text)
                                        .desired_rows(2)
                                        .desired_width(200.0)
                                        .font(FontId::proportional(
                                            session.tool_style.font_size.clamp(12.0, 28.0),
                                        ))
                                        .hint_text("输入文字 (Ctrl+Enter 确认, Esc 取消)");
                                    let resp = ui.add(te);
                                    if draft.request_focus {
                                        resp.request_focus();
                                        draft.request_focus = false;
                                    }
                                });

                            // 第三行（可选）：水印快捷参数栏
                            if session.watermark.enabled {
                                ui.add_space(3.0);
                                ui.horizontal(|ui| {
                                    ui.label("水印:");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut session.watermark.text)
                                            .desired_width(140.0),
                                    );
                                    for pos in [
                                        crate::core::config::WatermarkPosition::BottomRight,
                                        crate::core::config::WatermarkPosition::TopLeft,
                                        crate::core::config::WatermarkPosition::Tiled,
                                    ] {
                                        if ui
                                            .selectable_label(
                                                session.watermark.position == pos,
                                                pos.display_name(),
                                            )
                                            .clicked()
                                        {
                                            session.watermark.position = pos;
                                        }
                                    }
                                    ui.label("透明度:");
                                    ui.add(
                                        egui::Slider::new(
                                            &mut session.watermark.opacity,
                                            0.08..=0.85,
                                        )
                                        .show_value(false),
                                    );
                                });
                            }
                        });
                }

                // 7. 悬浮工具栏（选区确认后展示；录制范围选择模式不进入标注工具栏）
                if session.selection_confirmed
                    && !session.record_select
                    && let Some(sel) = session.selection
                {
                    let sel_screen = rect_to_screen(sel);
                    if let Some(act) =
                        render_floating_toolbar(&vp_ctx, screen_rect, sel_screen, session)
                    {
                        result_action = Some(act);
                    }
                }

                // 8. 鼠标指针反馈
                if canvas_resp.hovered() && session.selection_confirmed {
                    let cursor = match session.active_tool {
                        AnnotationTool::Select => CursorIcon::Default,
                        AnnotationTool::Text => CursorIcon::Text,
                        _ => CursorIcon::Crosshair,
                    };
                    vp_ctx.set_cursor_icon(cursor);
                } else if !session.selection_confirmed {
                    vp_ctx.set_cursor_icon(CursorIcon::Crosshair);
                }

                // 9. 底部操作提示 / Toast
                // 多屏/双屏：提示与 Toast 统一以光标所在显示器为基准定位，避免跨在两屏接缝上被裁切。
                // 显示器物理矩形 → 底图像素坐标 → 覆盖层屏幕坐标（与 to_screen 同一映射）。
                let monitor_screen_rects: Vec<(Rect, bool)> = session
                    .monitors
                    .iter()
                    .map(|m| {
                        let r = rect_to_screen(PixelRect::new(
                            m.x as f32 - session.virtual_rect.x,
                            m.y as f32 - session.virtual_rect.y,
                            m.width as f32,
                            m.height as f32,
                        ));
                        (r, m.is_primary)
                    })
                    .collect();
                let active_rect = session
                    .record_preset
                    .and_then(|_| session.selection)
                    .and_then(|selection| {
                        let center = to_screen(PixelPoint::new(
                            selection.x + selection.w * 0.5,
                            selection.y + selection.h * 0.5,
                        ));
                        monitor_screen_rects
                            .iter()
                            .find(|(rect, _)| rect.contains(center))
                            .map(|(rect, _)| *rect)
                    })
                    .or_else(|| {
                        hover_pos.and_then(|hp| {
                            monitor_screen_rects
                                .iter()
                                .find(|(r, _)| r.contains(hp))
                                .map(|(r, _)| *r)
                        })
                    })
                    .or_else(|| {
                        monitor_screen_rects
                            .iter()
                            .find(|(_, primary)| *primary)
                            .map(|(r, _)| *r)
                    })
                    .unwrap_or(screen_rect);
                if session.record_select
                    && !session.selection_confirmed
                    && session.active_toast().is_none()
                {
                    // 录制范围选择：顶部两行提示（标题 + 操作说明），仅做绘制，不改变交互逻辑。
                    // 有临时 Toast 时让位，避免两条提示在顶部重叠。
                    let (title, hint) = if session.record_preset.is_some() {
                        ("定位录制区域", "移动鼠标定位 · 单击确认并倒计时 · Esc 取消")
                    } else {
                        (
                            "选择录制范围",
                            "单击窗口直接录制 · 拖动框选区域 · 右键或 Esc 取消",
                        )
                    };
                    let title_galley = painter.layout_no_wrap(
                        title.to_owned(),
                        FontId::proportional(13.0),
                        Color32::WHITE,
                    );
                    let hint_galley = painter.layout_no_wrap(
                        hint.to_owned(),
                        FontId::proportional(11.5),
                        theme::palette().text_dim,
                    );
                    let title_h = title_galley.size().y;
                    let hint_h = hint_galley.size().y;
                    let dot_r = 3.4_f32;
                    let dot_gap = 6.0_f32;
                    let title_w = dot_r * 2.0 + dot_gap + title_galley.size().x;
                    let content_w = title_w.max(hint_galley.size().x);
                    let pad_x = 14.0_f32;
                    let pad_y = 9.0_f32;
                    let line_gap = 4.0_f32;
                    let pill_w = content_w + pad_x * 2.0;
                    let pill_h = title_h + line_gap + hint_h + pad_y * 2.0;
                    let margin = 12.0_f32;
                    let min_x = active_rect.min.x + margin;
                    let max_x = (active_rect.max.x - pill_w - margin).max(min_x);
                    let pill_x = (active_rect.center().x - pill_w * 0.5).clamp(min_x, max_x);
                    // 垂直方向固定在该显示器顶部 +16；仅在小屏极端情况下夹取，保证不裁切。
                    let min_y = active_rect.min.y + 8.0;
                    let max_y = (active_rect.max.y - pill_h - 8.0).max(min_y);
                    let pill_y = (active_rect.min.y + 16.0).clamp(min_y, max_y);
                    let pill_rect =
                        Rect::from_min_size(Pos2::new(pill_x, pill_y), Vec2::new(pill_w, pill_h));
                    painter.rect_filled(
                        pill_rect,
                        CornerRadius::same(8),
                        Color32::from_black_alpha(212),
                    );
                    painter.rect_stroke(
                        pill_rect,
                        CornerRadius::same(8),
                        Stroke::new(1.0, Color32::from_white_alpha(38)),
                        egui::StrokeKind::Inside,
                    );
                    let title_top = pill_rect.min.y + pad_y;
                    let dot_center =
                        Pos2::new(pill_rect.min.x + pad_x + dot_r, title_top + title_h * 0.5);
                    painter.circle_filled(dot_center, dot_r, theme::palette().danger);
                    painter.galley(
                        Pos2::new(pill_rect.min.x + pad_x + dot_r * 2.0 + dot_gap, title_top),
                        title_galley,
                        Color32::WHITE,
                    );
                    painter.galley(
                        Pos2::new(pill_rect.min.x + pad_x, title_top + title_h + line_gap),
                        hint_galley,
                        theme::palette().text_dim,
                    );
                }
                if let Some(msg) = session.active_toast() {
                    // Toast 同样在光标所在显示器内水平居中、贴该显示器顶部；宽度按
                    // draw_pill_label 的字号（12px）与内边距（左右 7px×2）同步估算。
                    let toast_galley = painter.layout_no_wrap(
                        msg.to_owned(),
                        FontId::proportional(12.0),
                        Color32::WHITE,
                    );
                    let toast_w = toast_galley.size().x + 14.0;
                    let toast_h = toast_galley.size().y + 6.0;
                    let toast_margin = 12.0_f32;
                    let toast_min_x = active_rect.min.x + toast_margin;
                    let toast_max_x = (active_rect.max.x - toast_w - toast_margin).max(toast_min_x);
                    let toast_x =
                        (active_rect.center().x - toast_w * 0.5).clamp(toast_min_x, toast_max_x);
                    let toast_min_y = active_rect.min.y + 8.0;
                    let toast_max_y = (active_rect.max.y - toast_h - 8.0).max(toast_min_y);
                    let toast_y = (active_rect.min.y + 16.0).clamp(toast_min_y, toast_max_y);
                    draw_pill_label(painter, Pos2::new(toast_x, toast_y), msg);
                } else if session.has_elevated_window_warning && !session.selection_confirmed {
                    let warn_pos = Pos2::new(screen_rect.min.x + 16.0, screen_rect.min.y + 16.0);
                    draw_pill_label(
                        painter,
                        warn_pos,
                        "提示：检测到管理员权限窗口，部分窗口边界/热键受系统 UIPI 限制",
                    );
                }
            });
    });

    if let Some(OverlayAction::Cancel) = result_action {
        ctx.send_viewport_cmd_to(vp_id, ViewportCommand::Visible(false));
    }

    result_action
}

fn commit_text_draft(session: &mut CaptureSession) {
    let Some(draft) = session.text_draft.take() else {
        return;
    };
    let trimmed = draft.text.trim_end();
    if trimmed.is_empty() {
        return;
    }
    if let Some(existing_id) = draft.editing_existing_id {
        session.annotations.snapshot_for_undo();
        if let Some(item) = session.annotations.get_mut(existing_id)
            && let AnnotationKind::Text { text, .. } = &mut item.kind
        {
            *text = trimmed.to_string();
        }
    } else {
        let kind = AnnotationKind::Text {
            pos: draft.pos,
            text: trimmed.to_string(),
            font_size: session.tool_style.font_size,
            color: session.tool_style.color,
            bg_color: if session.tool_style.fill_enabled {
                Some(RgbaColor::BLACK.with_alpha(180))
            } else {
                None
            },
        };
        if let Err(e) = session.annotations.add_item(kind) {
            session.set_toast(e);
        }
    }
}

fn distance_to_rect(point: PixelPoint, rect: PixelRect) -> f32 {
    let dx = if point.x < rect.x {
        rect.x - point.x
    } else if point.x > rect.right() {
        point.x - rect.right()
    } else {
        0.0
    };
    let dy = if point.y < rect.y {
        rect.y - point.y
    } else if point.y > rect.bottom() {
        point.y - rect.bottom()
    } else {
        0.0
    };
    dx * dx + dy * dy
}

// ───────────────────────── 标注悬浮工具条（macOS 风格深色浮层） ─────────────────────────

const TB_BUTTON_SIZE: f32 = 34.0;
const TB_GLYPH_SIZE: f32 = theme::ICON_20;
const TB_ICON_STROKE: f32 = 1.8;

/// 统一属性选项的默认、悬停、按下、选中与键盘焦点反馈。
fn tb_choice_surface(p: &Painter, rect: Rect, resp: &egui::Response, selected: bool) {
    let radius = CornerRadius::same(theme::RADIUS_CONTROL);
    if selected {
        p.rect_filled(
            rect,
            radius,
            if resp.is_pointer_button_down_on() {
                theme::palette().accent_press
            } else {
                theme::palette().accent_soft
            },
        );
        p.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme::palette().accent_border),
            egui::StrokeKind::Inside,
        );
    } else if resp.is_pointer_button_down_on() {
        p.rect_filled(rect, radius, theme::palette().bg_pressed);
    } else if resp.hovered() {
        p.rect_filled(rect, radius, theme::palette().bg_hover);
    }

    if resp.has_focus() {
        p.rect_stroke(
            rect.shrink(1.0),
            CornerRadius::same(8),
            Stroke::new(2.0, theme::palette().accent_focus),
            egui::StrokeKind::Inside,
        );
    }
}

/// 深色工具条图标按钮：扁平线性图标，选中态品牌色底，禁用态灰显且不接收点击。
fn tb_icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    tip: &str,
    active: bool,
    enabled: bool,
    size: f32,
    tint: Option<Color32>,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), sense);
    let p = ui.painter();
    if enabled {
        // 语义色（红叉/绿勾）在悬停/按下时用同色淡底，其余用 Material 灰底
        let tint_fill =
            |alpha: u8| tint.map(|c| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha));
        let fill = if active && resp.is_pointer_button_down_on() {
            theme::palette().accent_press
        } else if active {
            theme::palette().accent_soft
        } else if resp.is_pointer_button_down_on() {
            tint_fill(46).unwrap_or(theme::palette().bg_pressed)
        } else if resp.hovered() {
            tint_fill(28).unwrap_or(theme::palette().bg_hover)
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            p.rect_filled(rect, CornerRadius::same(theme::RADIUS_CONTROL), fill);
        }
        if active {
            p.rect_stroke(
                rect,
                CornerRadius::same(theme::RADIUS_CONTROL),
                Stroke::new(1.0, theme::palette().accent_border),
                egui::StrokeKind::Inside,
            );
            // 底部短线与描边强化选中状态。
            let marker = Rect::from_center_size(
                Pos2::new(rect.center().x, rect.max.y - 2.0),
                Vec2::new(14.0, 2.0),
            );
            p.rect_filled(marker, CornerRadius::same(1), theme::palette().accent_hover);
        }
        if resp.has_focus() {
            p.rect_stroke(
                rect.shrink(1.0),
                CornerRadius::same(8),
                Stroke::new(2.0, theme::palette().accent_focus),
                egui::StrokeKind::Inside,
            );
        }
    }
    let color = if !enabled {
        theme::palette().text_muted
    } else {
        tint.unwrap_or(if active {
            theme::palette().accent_hover
        } else {
            theme::palette().text
        })
    };
    draw_icon(
        p,
        Rect::from_center_size(rect.center(), Vec2::splat(TB_GLYPH_SIZE)),
        icon,
        color,
        TB_ICON_STROKE,
    );
    resp.on_hover_cursor(if enabled {
        CursorIcon::PointingHand
    } else {
        CursorIcon::Default
    })
    .on_hover_text(tip)
}

/// 细竖分隔线。
fn tb_divider(ui: &mut egui::Ui, height: f32) {
    ui.add_space(theme::SPACE_4);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(1.0, height), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(0), theme::palette().border_soft);
    ui.add_space(theme::SPACE_4);
}

/// 紧凑颜色圆点（红 / 橙 / 黄 / 绿 / 蓝 / 白 / 黑）。
fn tb_colors(ui: &mut egui::Ui, session: &mut CaptureSession) {
    let palette = [
        RgbaColor::RED,
        RgbaColor::ORANGE,
        RgbaColor::YELLOW,
        RgbaColor::GREEN,
        RgbaColor::BLUE,
        RgbaColor::WHITE,
        RgbaColor::BLACK,
    ];
    for c in palette {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
        let center = rect.center();
        let p = ui.painter();
        let selected = session.tool_style.color == c;
        if selected {
            p.circle_filled(center, 13.0, theme::palette().accent_soft);
        } else if resp.is_pointer_button_down_on() {
            p.circle_filled(center, 13.0, theme::palette().bg_pressed);
        } else if resp.hovered() {
            p.circle_filled(center, 13.0, theme::palette().bg_hover);
        }
        let swatch = c.to_color32();
        p.circle_filled(center, 8.0, swatch);
        // 浅色色块补一圈淡描边，避免白/黄在白底上看不清
        if swatch.r() > 220 && swatch.g() > 220 && swatch.b() > 220 {
            p.circle_stroke(center, 8.0, Stroke::new(1.0, Color32::from_black_alpha(38)));
        }
        if selected {
            p.circle_stroke(center, 10.0, Stroke::new(1.5, Color32::WHITE));
            p.circle_stroke(
                center,
                12.0,
                Stroke::new(1.5, theme::palette().accent_hover),
            );
        }
        if resp.has_focus() {
            p.circle_stroke(
                center,
                13.2,
                Stroke::new(2.0, theme::palette().accent_focus),
            );
        }
        if resp.clicked() {
            session.tool_style.color = c;
        }
        resp.on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("选择标注颜色");
    }
}

/// 三档线宽：用不同粗细的短横线表达，不占文字空间。
fn tb_widths(ui: &mut egui::Ui, session: &mut CaptureSession) {
    for (lbl, w) in [("细", 2.0_f32), ("中", 3.5), ("粗", 6.0)] {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(30.0, TB_BUTTON_SIZE), Sense::click());
        let p = ui.painter();
        let selected = (session.tool_style.stroke_width - w).abs() < 0.5;
        tb_choice_surface(p, rect, &resp, selected);
        let y = rect.center().y;
        p.line_segment(
            [
                Pos2::new(rect.min.x + 7.0, y),
                Pos2::new(rect.max.x - 7.0, y),
            ],
            Stroke::new(
                w,
                if selected {
                    theme::palette().accent_hover
                } else {
                    theme::palette().text
                },
            ),
        );
        if resp.clicked() {
            session.tool_style.stroke_width = w;
        }
        resp.on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(format!("线宽：{lbl}"));
    }
}

/// 紧凑文字胶囊：用于字号 / 马赛克块档位等小尺寸选项。
fn tb_text_chip(ui: &mut egui::Ui, label: &str, selected: bool, tip: &str, width: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, TB_BUTTON_SIZE), Sense::click());
    let p = ui.painter();
    tb_choice_surface(p, rect, &resp, selected);
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(12.5),
        if selected {
            theme::palette().accent_hover
        } else {
            theme::palette().text
        },
    );
    let clicked = resp.clicked();
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip);
    clicked
}

/// 填充开关：空心 / 带淡蓝填充的小方块。
fn tb_fill_chip(ui: &mut egui::Ui, filled: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(TB_BUTTON_SIZE), Sense::click());
    let p = ui.painter();
    tb_choice_surface(p, rect, &resp, filled);
    let inner = rect.shrink(7.0);
    if filled {
        p.rect_filled(inner, CornerRadius::same(4), theme::palette().accent_soft);
    }
    p.rect_stroke(
        inner,
        CornerRadius::same(4),
        Stroke::new(
            TB_ICON_STROKE,
            if filled {
                theme::palette().accent_hover
            } else {
                theme::palette().text
            },
        ),
        egui::StrokeKind::Inside,
    );
    let clicked = resp.clicked();
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("半透明填充");
    clicked
}

fn render_floating_toolbar(
    vp_ctx: &egui::Context,
    screen_rect: Rect,
    sel_screen: Rect,
    session: &mut CaptureSession,
) -> Option<OverlayAction> {
    let mut action: Option<OverlayAction> = None;
    let btn = TB_BUTTON_SIZE;
    let bar_h = 50.0_f32;

    // 相对选区水平居中：pivot=CENTER_TOP 让 fixed_pos 指向工具条顶部中心；
    // constrain_to(screen_rect) 让 egui 按工具条真实宽度夹取，避免手动估宽导致偏移或溢出。
    let preferred_x = (sel_screen.min.x + sel_screen.max.x) * 0.5;
    let preferred_y = if sel_screen.max.y + bar_h + 12.0 <= screen_rect.max.y {
        sel_screen.max.y + 8.0
    } else if sel_screen.min.y - bar_h - 12.0 >= screen_rect.min.y {
        sel_screen.min.y - bar_h - 8.0
    } else {
        (sel_screen.max.y - bar_h - 10.0).max(screen_rect.min.y + 8.0)
    };

    egui::Area::new(egui::Id::unique("flashcap_capture_toolbar"))
        .constrain_to(screen_rect.shrink(6.0))
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(Pos2::new(preferred_x, preferred_y))
        .order(egui::Order::Foreground)
        .show(vp_ctx, |ui| {
            Frame::NONE
                .fill(theme::palette().toolbar_background)
                .stroke(Stroke::new(1.0, theme::palette().border))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 6],
                    blur: 20,
                    spread: 0,
                    color: Color32::from_black_alpha(48),
                })
                .corner_radius(CornerRadius::same(theme::RADIUS_PANEL))
                .inner_margin(Margin::symmetric(12, 7))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(3.0, 0.0);

                        // 绘制工具（纯图标，选中淡蓝底）
                        let tools = [
                            (AnnotationTool::Select, Icon::ToolSelect, "选择 (V)"),
                            (AnnotationTool::Rect, Icon::ToolRect, "矩形 (R)"),
                            (AnnotationTool::Ellipse, Icon::ToolEllipse, "椭圆 (O)"),
                            (AnnotationTool::Arrow, Icon::ToolArrow, "箭头 (A)"),
                            (AnnotationTool::Brush, Icon::ToolBrush, "画笔 (B)"),
                            (
                                AnnotationTool::Highlighter,
                                Icon::ToolHighlighter,
                                "荧光笔 (H)",
                            ),
                            (AnnotationTool::Text, Icon::ToolText, "文字 (T)"),
                            (AnnotationTool::Mosaic, Icon::ToolMosaic, "马赛克 (M)"),
                        ];
                        for (tool, icon, tip) in tools {
                            let selected = session.active_tool == tool;
                            if tb_icon_button(ui, icon, tip, selected, true, btn, None).clicked() {
                                if session.text_draft.is_some() {
                                    commit_text_draft(session);
                                }
                                session.active_tool = tool;
                            }
                        }

                        tb_divider(ui, 24.0);
                        tb_colors(ui, session);

                        // 当前工具的紧凑属性：随工具切换，避免常驻的第二行
                        match session.active_tool {
                            AnnotationTool::Mosaic => {
                                tb_divider(ui, 24.0);
                                let mode = if session.tool_style.mosaic_rect_mode {
                                    "框"
                                } else {
                                    "涂"
                                };
                                if tb_text_chip(ui, mode, true, "切换框选/涂抹打码", 32.0) {
                                    session.tool_style.mosaic_rect_mode =
                                        !session.tool_style.mosaic_rect_mode;
                                }
                                for (lbl, sz) in [("细", 8u32), ("中", 14), ("粗", 22)] {
                                    if tb_text_chip(
                                        ui,
                                        lbl,
                                        session.tool_style.mosaic_block_size == sz,
                                        "马赛克块大小",
                                        26.0,
                                    ) {
                                        session.tool_style.mosaic_block_size = sz;
                                    }
                                }
                            }
                            AnnotationTool::Text => {
                                tb_divider(ui, 24.0);
                                for sz in [16.0_f32, 20.0, 28.0, 36.0] {
                                    if tb_text_chip(
                                        ui,
                                        &format!("{}", sz as u32),
                                        (session.tool_style.font_size - sz).abs() < 0.5,
                                        "文字字号",
                                        28.0,
                                    ) {
                                        session.tool_style.font_size = sz;
                                    }
                                }
                                if tb_fill_chip(ui, session.tool_style.fill_enabled) {
                                    session.tool_style.fill_enabled =
                                        !session.tool_style.fill_enabled;
                                }
                            }
                            AnnotationTool::Rect | AnnotationTool::Ellipse => {
                                tb_divider(ui, 24.0);
                                tb_widths(ui, session);
                                if tb_fill_chip(ui, session.tool_style.fill_enabled) {
                                    session.tool_style.fill_enabled =
                                        !session.tool_style.fill_enabled;
                                }
                            }
                            _ => {
                                tb_divider(ui, 24.0);
                                tb_widths(ui, session);
                            }
                        }

                        tb_divider(ui, 24.0);

                        // 撤销 / 重做 / 删除 / 图层
                        if tb_icon_button(
                            ui,
                            Icon::Undo,
                            "撤销 (Ctrl+Z)",
                            false,
                            session.annotations.undo_count() > 0,
                            btn,
                            None,
                        )
                        .clicked()
                        {
                            session.annotations.undo();
                        }
                        if tb_icon_button(
                            ui,
                            Icon::Redo,
                            "重做 (Ctrl+Y)",
                            false,
                            session.annotations.redo_count() > 0,
                            btn,
                            None,
                        )
                        .clicked()
                        {
                            session.annotations.redo();
                        }
                        if tb_icon_button(
                            ui,
                            Icon::Trash,
                            "删除选中标注 (Delete)",
                            false,
                            session.annotations.selected_id.is_some(),
                            btn,
                            None,
                        )
                        .clicked()
                        {
                            session.annotations.delete_selected();
                        }
                        if tb_icon_button(
                            ui,
                            Icon::MoveUp,
                            "上移图层",
                            false,
                            session.annotations.selected_id.is_some(),
                            btn,
                            None,
                        )
                        .clicked()
                        {
                            session.annotations.bring_selected_forward();
                        }
                        if tb_icon_button(
                            ui,
                            Icon::MoveDown,
                            "下移图层",
                            false,
                            session.annotations.selected_id.is_some(),
                            btn,
                            None,
                        )
                        .clicked()
                        {
                            session.annotations.send_selected_backward();
                        }

                        tb_divider(ui, 24.0);

                        // 水印 / OCR / 滚动 / 贴图 / 录制 / 保存 / 快速保存
                        if tb_icon_button(
                            ui,
                            Icon::Watermark,
                            "水印开关（详细参数在设置中心）",
                            session.watermark.enabled,
                            true,
                            btn,
                            None,
                        )
                        .clicked()
                        {
                            session.watermark.enabled = !session.watermark.enabled;
                        }
                        if tb_icon_button(
                            ui,
                            Icon::Ocr,
                            "本地 OCR 文字识别",
                            false,
                            true,
                            btn,
                            None,
                        )
                        .clicked()
                        {
                            commit_text_draft(session);
                            action = Some(OverlayAction::RunOcr);
                        }
                        if tb_icon_button(
                            ui,
                            Icon::Scroll,
                            "滚动长截图 (S)",
                            false,
                            true,
                            btn,
                            None,
                        )
                        .clicked()
                        {
                            commit_text_draft(session);
                            action = Some(OverlayAction::StartScrollCapture);
                        }
                        if tb_icon_button(ui, Icon::Pin, "置顶贴图 (P)", false, true, btn, None)
                            .clicked()
                        {
                            commit_text_draft(session);
                            action = Some(OverlayAction::PinSelection);
                        }
                        if tb_icon_button(
                            ui,
                            Icon::Record,
                            "录制当前选区/窗口（MP4 或 GIF）",
                            false,
                            true,
                            btn,
                            None,
                        )
                        .clicked()
                        {
                            commit_text_draft(session);
                            action = Some(OverlayAction::RecordSelection);
                        }
                        if tb_icon_button(ui, Icon::Save, "另存为 (Ctrl+S)", false, true, btn, None)
                            .clicked()
                        {
                            commit_text_draft(session);
                            action = Some(OverlayAction::SaveQuickOrDialog { quick: false });
                        }
                        if tb_icon_button(
                            ui,
                            Icon::QuickSave,
                            "按默认规则快速保存",
                            false,
                            true,
                            btn,
                            None,
                        )
                        .clicked()
                        {
                            commit_text_draft(session);
                            action = Some(OverlayAction::SaveQuickOrDialog { quick: true });
                        }

                        tb_divider(ui, 24.0);

                        // 取消（红叉）/ 确认复制（绿勾），对齐参考图的收尾操作
                        if tb_icon_button(
                            ui,
                            Icon::Close,
                            "取消退出 (Esc)",
                            false,
                            true,
                            btn,
                            Some(theme::palette().danger),
                        )
                        .clicked()
                        {
                            action = Some(OverlayAction::Cancel);
                        }
                        if tb_icon_button(
                            ui,
                            Icon::Check,
                            "复制到剪贴板 (Ctrl+C / Enter)",
                            false,
                            true,
                            btn,
                            Some(theme::palette().success),
                        )
                        .clicked()
                        {
                            commit_text_draft(session);
                            action = Some(OverlayAction::CopyToClipboard);
                        }
                    });
                });
        });

    action
}

fn compute_selection_rect(
    anchor: PixelPoint,
    cur: PixelPoint,
    lock_square: bool,
    from_center: bool,
    bounds: PixelRect,
) -> PixelRect {
    let mut dx = cur.x - anchor.x;
    let mut dy = cur.y - anchor.y;
    if lock_square {
        let side = dx.abs().max(dy.abs());
        dx = if dx >= 0.0 { side } else { -side };
        dy = if dy >= 0.0 { side } else { -side };
    }
    let rect = if from_center {
        PixelRect::from_two_points(
            PixelPoint::new(anchor.x - dx, anchor.y - dy),
            PixelPoint::new(anchor.x + dx, anchor.y + dy),
        )
    } else {
        PixelRect::from_two_points(anchor, PixelPoint::new(anchor.x + dx, anchor.y + dy))
    };
    rect.clamp_to(bounds)
}

fn selection_handle_positions(sr: Rect) -> [Pos2; 8] {
    [
        sr.left_top(),
        Pos2::new(sr.center().x, sr.top()),
        sr.right_top(),
        Pos2::new(sr.right(), sr.center().y),
        sr.right_bottom(),
        Pos2::new(sr.center().x, sr.bottom()),
        sr.left_bottom(),
        Pos2::new(sr.left(), sr.center().y),
    ]
}

fn hit_test_selection_handle(hp: Pos2, sr: Rect) -> Option<SelHandle> {
    let handles = [
        (SelHandle::NW, sr.left_top()),
        (SelHandle::N, Pos2::new(sr.center().x, sr.top())),
        (SelHandle::NE, sr.right_top()),
        (SelHandle::E, Pos2::new(sr.right(), sr.center().y)),
        (SelHandle::SE, sr.right_bottom()),
        (SelHandle::S, Pos2::new(sr.center().x, sr.bottom())),
        (SelHandle::SW, sr.left_bottom()),
        (SelHandle::W, Pos2::new(sr.left(), sr.center().y)),
    ];
    handles
        .into_iter()
        .find(|(_, pos)| hp.distance(*pos) <= 9.0)
        .map(|(h, _)| h)
}

fn resize_rect_with_handle(r: PixelRect, h: SelHandle, p: PixelPoint) -> PixelRect {
    let mut x0 = r.x;
    let mut y0 = r.y;
    let mut x1 = r.right();
    let mut y1 = r.bottom();

    match h {
        SelHandle::NW => {
            x0 = p.x;
            y0 = p.y;
        }
        SelHandle::N => y0 = p.y,
        SelHandle::NE => {
            x1 = p.x;
            y0 = p.y;
        }
        SelHandle::E => x1 = p.x,
        SelHandle::SE => {
            x1 = p.x;
            y1 = p.y;
        }
        SelHandle::S => y1 = p.y,
        SelHandle::SW => {
            x0 = p.x;
            y1 = p.y;
        }
        SelHandle::W => x0 = p.x,
    }

    let rect = PixelRect::from_two_points(PixelPoint::new(x0, y0), PixelPoint::new(x1, y1));
    PixelRect::new(rect.x, rect.y, rect.w.max(4.0), rect.h.max(4.0))
}

fn create_draft_annotation(
    tool: AnnotationTool,
    start: PixelPoint,
    style: &crate::core::state::ToolStyle,
) -> AnnotationKind {
    let fill = if style.fill_enabled {
        Some(style.color.with_alpha(64))
    } else {
        None
    };
    match tool {
        AnnotationTool::Rect | AnnotationTool::Select => AnnotationKind::Rect {
            start,
            end: start,
            stroke_color: style.color,
            stroke_width: style.stroke_width,
            fill_color: fill,
            corner_radius: style.corner_radius,
        },
        AnnotationTool::Ellipse => AnnotationKind::Ellipse {
            start,
            end: start,
            stroke_color: style.color,
            stroke_width: style.stroke_width,
            fill_color: fill,
        },
        AnnotationTool::Arrow => AnnotationKind::Arrow {
            start,
            end: start,
            color: style.color,
            stroke_width: style.stroke_width,
            head_size: (style.stroke_width * 4.5).max(14.0),
        },
        AnnotationTool::Brush | AnnotationTool::Highlighter => AnnotationKind::Brush {
            points: vec![start],
            color: style.color,
            stroke_width: style.stroke_width,
            is_highlighter: tool == AnnotationTool::Highlighter,
        },
        AnnotationTool::Text => AnnotationKind::Text {
            pos: start,
            text: String::new(),
            font_size: style.font_size,
            color: style.color,
            bg_color: None,
        },
        AnnotationTool::Mosaic => AnnotationKind::Mosaic {
            points: vec![start, start],
            is_rect: style.mosaic_rect_mode,
            brush_radius: (style.mosaic_block_size as f32 * 1.6).max(16.0),
            block_size: style.mosaic_block_size,
        },
    }
}

fn update_draft_annotation(
    draft: &mut AnnotationKind,
    cur: PixelPoint,
    lock_square: bool,
    bounds: PixelRect,
) {
    let clamped = PixelPoint::new(
        cur.x.clamp(bounds.x, bounds.right()),
        cur.y.clamp(bounds.y, bounds.bottom()),
    );
    match draft {
        AnnotationKind::Rect { start, end, .. } | AnnotationKind::Ellipse { start, end, .. } => {
            if lock_square {
                let dx = clamped.x - start.x;
                let dy = clamped.y - start.y;
                let s = dx.abs().max(dy.abs());
                *end = PixelPoint::new(
                    start.x + if dx >= 0.0 { s } else { -s },
                    start.y + if dy >= 0.0 { s } else { -s },
                );
            } else {
                *end = clamped;
            }
        }
        AnnotationKind::Arrow { end, .. } => {
            *end = clamped;
        }
        AnnotationKind::Brush { points, .. } => {
            if points.last().is_none_or(|p| p.distance_to(clamped) >= 4.0) {
                points.push(clamped);
            }
        }
        AnnotationKind::Mosaic {
            points, is_rect, ..
        } => {
            if *is_rect {
                if points.len() >= 2 {
                    points[1] = clamped;
                }
            } else if points.last().is_none_or(|p| p.distance_to(clamped) >= 6.0) {
                points.push(clamped);
            }
        }
        AnnotationKind::Text { .. } => {}
    }
}

fn is_draft_valid(draft: &AnnotationKind) -> bool {
    match draft {
        AnnotationKind::Rect { start, end, .. }
        | AnnotationKind::Ellipse { start, end, .. }
        | AnnotationKind::Arrow { start, end, .. } => start.distance_to(*end) >= 4.0,
        AnnotationKind::Mosaic {
            points, is_rect, ..
        } => {
            if *is_rect {
                points.len() >= 2 && points[0].distance_to(points[1]) >= 4.0
            } else {
                !points.is_empty()
            }
        }
        AnnotationKind::Brush { points, .. } => !points.is_empty(),
        AnnotationKind::Text { text, .. } => !text.trim().is_empty(),
    }
}

fn draw_dimmed_surround(painter: &Painter, screen: Rect, hole: Rect) {
    let dim = Color32::from_black_alpha(120);
    // Top
    painter.rect_filled(
        Rect::from_min_max(screen.min, Pos2::new(screen.max.x, hole.min.y)),
        CornerRadius::ZERO,
        dim,
    );
    // Bottom
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(screen.min.x, hole.max.y), screen.max),
        CornerRadius::ZERO,
        dim,
    );
    // Left
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(screen.min.x, hole.min.y),
            Pos2::new(hole.min.x, hole.max.y),
        ),
        CornerRadius::ZERO,
        dim,
    );
    // Right
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(hole.max.x, hole.min.y),
            Pos2::new(screen.max.x, hole.max.y),
        ),
        CornerRadius::ZERO,
        dim,
    );
}

fn draw_annotation_preview(
    painter: &Painter,
    item: &AnnotationItem,
    session: &CaptureSession,
    to_screen: &dyn Fn(PixelPoint) -> Pos2,
) {
    match &item.kind {
        AnnotationKind::Rect {
            start,
            end,
            stroke_color,
            stroke_width,
            fill_color,
            corner_radius,
        } => {
            let r = Rect::from_two_pos(to_screen(*start), to_screen(*end));
            let cr = CornerRadius::same((*corner_radius).clamp(0.0, 40.0) as u8);
            if let Some(fill) = fill_color {
                painter.rect_filled(r, cr, fill.to_color32());
            }
            painter.rect_stroke(
                r,
                cr,
                Stroke::new(*stroke_width, stroke_color.to_color32()),
                egui::StrokeKind::Middle,
            );
        }
        AnnotationKind::Ellipse {
            start,
            end,
            stroke_color,
            stroke_width,
            fill_color,
        } => {
            let r = Rect::from_two_pos(to_screen(*start), to_screen(*end));
            let center = r.center();
            let rx = (r.width() * 0.5).max(1.0);
            let ry = (r.height() * 0.5).max(1.0);
            let pts: Vec<Pos2> = (0..48)
                .map(|i| {
                    let a = (i as f32 / 48.0) * std::f32::consts::TAU;
                    Pos2::new(center.x + rx * a.cos(), center.y + ry * a.sin())
                })
                .collect();
            if let Some(fill) = fill_color {
                painter.add(Shape::convex_polygon(
                    pts.clone(),
                    fill.to_color32(),
                    Stroke::NONE,
                ));
            }
            painter.add(Shape::closed_line(
                pts,
                Stroke::new(*stroke_width, stroke_color.to_color32()),
            ));
        }
        AnnotationKind::Arrow {
            start,
            end,
            color,
            stroke_width,
            head_size,
        } => {
            let p0 = to_screen(*start);
            let p1 = to_screen(*end);
            let vec = p1 - p0;
            let len = vec.length();
            if len < 1.0 {
                return;
            }
            let dir = vec / len;
            let perp = Vec2::new(-dir.y, dir.x);
            let eff_head = head_size.min(len * 0.65).max(8.0);
            let base = p1 - dir * eff_head;
            let half_w = eff_head * 0.42;

            let c = color.to_color32();
            painter.line_segment([p0, base + dir * 2.0], Stroke::new(*stroke_width, c));
            painter.add(Shape::convex_polygon(
                vec![p1, base + perp * half_w, base - perp * half_w],
                c,
                Stroke::NONE,
            ));
        }
        AnnotationKind::Brush {
            points,
            color,
            stroke_width,
            is_highlighter,
        } => {
            if !points.is_empty() {
                let c = if *is_highlighter {
                    color.with_alpha(96).to_color32()
                } else {
                    color.to_color32()
                };
                let w = if *is_highlighter {
                    (*stroke_width * 3.2).max(12.0)
                } else {
                    stroke_width.max(1.5)
                };
                let screen_pts: Vec<Pos2> = points.iter().map(|p| to_screen(*p)).collect();
                if screen_pts.len() == 1 {
                    painter.circle_filled(screen_pts[0], w * 0.5, c);
                } else {
                    painter.add(Shape::line(screen_pts, Stroke::new(w, c)));
                }
            }
        }
        AnnotationKind::Text {
            pos,
            text,
            font_size,
            color,
            bg_color,
        } => {
            let sp = to_screen(*pos);
            let galley = painter.layout(
                text.clone(),
                FontId::proportional(*font_size),
                color.to_color32(),
                f32::INFINITY,
            );
            if let Some(bg) = bg_color {
                let box_rect = Rect::from_min_size(sp, galley.size() + Vec2::new(16.0, 10.0));
                painter.rect_filled(box_rect, CornerRadius::same(6), bg.to_color32());
            }
            painter.galley(sp + Vec2::new(8.0, 5.0), galley, color.to_color32());
        }
        AnnotationKind::Mosaic {
            points,
            is_rect,
            brush_radius,
            block_size,
        } => {
            draw_mosaic_preview(
                painter,
                &session.base_image,
                points,
                *is_rect,
                *brush_radius,
                *block_size,
                to_screen,
            );
        }
    }
}

fn draw_mosaic_preview(
    painter: &Painter,
    img: &image::RgbaImage,
    points: &[PixelPoint],
    is_rect: bool,
    brush_radius: f32,
    block_size: u32,
    to_screen: &dyn Fn(PixelPoint) -> Pos2,
) {
    if points.is_empty() {
        return;
    }
    let block = block_size.clamp(4, 48);
    let w = img.width();
    let h = img.height();

    let (min_x, min_y, max_x, max_y, rect_opt) = if is_rect && points.len() >= 2 {
        let r = PixelRect::from_two_points(points[0], points[1]);
        (r.x, r.y, r.right(), r.bottom(), Some(r))
    } else {
        let mut x0 = f32::MAX;
        let mut y0 = f32::MAX;
        let mut x1 = f32::MIN;
        let mut y1 = f32::MIN;
        for p in points {
            x0 = x0.min(p.x - brush_radius);
            y0 = y0.min(p.y - brush_radius);
            x1 = x1.max(p.x + brush_radius);
            y1 = y1.max(p.y + brush_radius);
        }
        (x0, y0, x1, y1, None)
    };

    let bx_start = (min_x.floor().max(0.0) as u32) / block * block;
    let by_start = (min_y.floor().max(0.0) as u32) / block * block;
    let bx_end = (max_x.ceil().clamp(0.0, w as f32) as u32).min(w);
    let by_end = (max_y.ceil().clamp(0.0, h as f32) as u32).min(h);

    let mut by = by_start;
    while by < by_end {
        let mut bx = bx_start;
        while bx < bx_end {
            let cx = (bx + block / 2).min(w.saturating_sub(1));
            let cy = (by + block / 2).min(h.saturating_sub(1));
            let center = PixelPoint::new(cx as f32, cy as f32);
            let hit = if let Some(r) = rect_opt {
                r.contains(center)
            } else {
                points.iter().any(|p| p.distance_to(center) <= brush_radius)
            };
            if hit {
                let px = img.get_pixel(cx, cy).0;
                let s0 = to_screen(PixelPoint::new(bx as f32, by as f32));
                let s1 = to_screen(PixelPoint::new((bx + block) as f32, (by + block) as f32));
                painter.rect_filled(
                    Rect::from_min_max(s0, s1),
                    CornerRadius::ZERO,
                    Color32::from_rgb(px[0], px[1], px[2]),
                );
            }
            bx += block;
        }
        by += block;
    }
}

fn draw_selected_annotation_gizmo(
    painter: &Painter,
    item: &AnnotationItem,
    to_screen: &dyn Fn(PixelPoint) -> Pos2,
) {
    let b = item.bounds();
    let sr = Rect::from_min_max(
        to_screen(PixelPoint::new(b.x, b.y)),
        to_screen(PixelPoint::new(b.right(), b.bottom())),
    );
    painter.rect_stroke(
        sr.expand(4.0),
        CornerRadius::same(3),
        Stroke::new(1.2, theme::palette().accent_hover),
        egui::StrokeKind::Outside,
    );
    if let Some((p0, p1)) = item.endpoints() {
        for p in [to_screen(p0), to_screen(p1)] {
            painter.circle_filled(p, 5.0, Color32::WHITE);
            painter.circle_stroke(p, 5.0, Stroke::new(1.5, theme::palette().accent));
        }
    }
}

fn draw_magnifier(
    painter: &Painter,
    screen_rect: Rect,
    hover_pos: Pos2,
    px: PixelPoint,
    img: &image::RgbaImage,
) -> String {
    let ix = (px.x.floor() as i32).clamp(0, img.width().saturating_sub(1) as i32);
    let iy = (px.y.floor() as i32).clamp(0, img.height().saturating_sub(1) as i32);
    let center_rgb = img.get_pixel(ix as u32, iy as u32).0;
    let hex = format!(
        "#{:02X}{:02X}{:02X}",
        center_rgb[0], center_rgb[1], center_rgb[2]
    );

    let grid_n = 11i32;
    let cell = 9.0_f32;
    let box_w = grid_n as f32 * cell;
    let box_h = box_w + 40.0;

    let mut ox = hover_pos.x + 18.0;
    let mut oy = hover_pos.y + 18.0;
    if ox + box_w > screen_rect.max.x - 8.0 {
        ox = hover_pos.x - box_w - 18.0;
    }
    if oy + box_h > screen_rect.max.y - 8.0 {
        oy = hover_pos.y - box_h - 18.0;
    }

    let container = Rect::from_min_size(Pos2::new(ox, oy), Vec2::new(box_w, box_h));
    painter.rect_filled(
        container,
        CornerRadius::same(8),
        Color32::from_black_alpha(225),
    );
    painter.rect_stroke(
        container,
        CornerRadius::same(8),
        Stroke::new(1.0, theme::palette().border),
        egui::StrokeKind::Outside,
    );

    let half = grid_n / 2;
    for dy in -half..=half {
        for dx in -half..=half {
            let sx = (ix + dx).clamp(0, img.width().saturating_sub(1) as i32) as u32;
            let sy = (iy + dy).clamp(0, img.height().saturating_sub(1) as i32) as u32;
            let p = img.get_pixel(sx, sy).0;
            let cx = ox + (dx + half) as f32 * cell;
            let cy = oy + (dy + half) as f32 * cell;
            let cell_rect = Rect::from_min_size(Pos2::new(cx, cy), Vec2::splat(cell));
            painter.rect_filled(
                cell_rect,
                CornerRadius::ZERO,
                Color32::from_rgb(p[0], p[1], p[2]),
            );
        }
    }

    // 中心十字准星框
    let center_rect = Rect::from_min_size(
        Pos2::new(ox + half as f32 * cell, oy + half as f32 * cell),
        Vec2::splat(cell),
    );
    painter.rect_stroke(
        center_rect,
        CornerRadius::ZERO,
        Stroke::new(1.5, theme::palette().accent_focus),
        egui::StrokeKind::Outside,
    );

    let info_y = oy + box_w + 4.0;
    painter.text(
        Pos2::new(ox + 6.0, info_y),
        Align2::LEFT_TOP,
        format!("({ix},{iy}) {hex}"),
        FontId::monospace(10.5),
        Color32::WHITE,
    );
    painter.text(
        Pos2::new(ox + 6.0, info_y + 16.0),
        Align2::LEFT_TOP,
        "[C]色值 [W]窗口 [I]窗口信息",
        FontId::proportional(10.5),
        theme::palette().text_dim,
    );

    hex
}

fn draw_pill_label(painter: &Painter, pos: Pos2, text: &str) {
    let galley =
        painter.layout_no_wrap(text.to_string(), FontId::proportional(12.0), Color32::WHITE);
    let rect = Rect::from_min_size(pos, galley.size() + Vec2::new(14.0, 6.0));
    painter.rect_filled(rect, CornerRadius::same(6), Color32::from_black_alpha(205));
    painter.galley(pos + Vec2::new(7.0, 3.0), galley, Color32::WHITE);
}

/// 窗口识别快照（v1.2 / F-WID-01）
struct WindowInfoSnapshot {
    title: String,
    app_name: String,
    pid: u32,
    is_elevated: bool,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    scrollable: bool,
}

impl WindowInfoSnapshot {
    /// 生成可复制到剪贴板的窗口信息描述
    fn describe(&self) -> String {
        format!(
            "标题: {}\n进程: {} (PID {})\n边界: ({}, {}) {}×{} px\n提权窗口: {}\n可滚动内容: {}",
            self.title,
            self.app_name,
            self.pid,
            self.x,
            self.y,
            self.w,
            self.h,
            if self.is_elevated { "是" } else { "否" },
            if self.scrollable {
                "是（可用滚动长截图）"
            } else {
                "否"
            },
        )
    }
}

/// 悬停窗口详细信息面板（Painter 即时绘制，不抢占事件）
fn draw_window_info_panel(painter: &Painter, pos: Pos2, info: &WindowInfoSnapshot) {
    let title: String = info.title.chars().take(30).collect();
    let lines = [
        format!(
            "窗口识别 · {}",
            if info.is_elevated { "[提权]" } else { "" }
        ),
        format!(
            "标题: {}",
            if title.is_empty() {
                "(无标题)"
            } else {
                &title
            }
        ),
        format!("进程: {} (PID {})", info.app_name, info.pid),
        format!("边界: ({}, {}) {}×{}", info.x, info.y, info.w, info.h),
        format!("可滚动: {}", if info.scrollable { "是" } else { "否" }),
        "单击=按窗口截取  S=滚动截取  I=复制信息".to_string(),
    ];

    let font = FontId::proportional(11.0);
    let line_h = 16.0_f32;
    let max_w = lines
        .iter()
        .map(|l| {
            painter
                .layout_no_wrap(l.clone(), font.clone(), Color32::WHITE)
                .rect
                .width()
        })
        .fold(0.0_f32, f32::max);
    let panel_w = (max_w + 20.0).min(420.0);
    let panel_h = line_h * lines.len() as f32 + 12.0;
    let rect = Rect::from_min_size(pos, Vec2::new(panel_w, panel_h));

    painter.rect_filled(rect, CornerRadius::same(8), Color32::from_black_alpha(225));
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, theme::palette().accent_hover),
        egui::StrokeKind::Outside,
    );
    for (i, line) in lines.iter().enumerate() {
        let color = if i == 0 {
            theme::palette().accent_hover
        } else if i == lines.len() - 1 {
            theme::palette().text_dim
        } else {
            Color32::WHITE
        };
        painter.text(
            pos + Vec2::new(10.0, 6.0 + line_h * i as f32),
            Align2::LEFT_TOP,
            line,
            font.clone(),
            color,
        );
    }
}

fn draw_watermark_preview(painter: &Painter, sr: Rect, wm: &crate::core::config::WatermarkConfig) {
    let text = wm.resolved_text();
    if text.trim().is_empty() {
        return;
    }
    let alpha = (wm.opacity.clamp(0.05, 1.0) * 255.0) as u8;
    let color = Color32::from_rgba_unmultiplied(wm.color[0], wm.color[1], wm.color[2], alpha);
    let font = FontId::proportional(wm.font_size.clamp(10.0, 48.0));

    match wm.position {
        crate::core::config::WatermarkPosition::Tiled => {
            let step = wm.tile_spacing.clamp(80.0, 360.0);
            let mut y = sr.min.y + 24.0;
            let mut row = 0usize;
            while y < sr.max.y {
                let mut x = sr.min.x + if row % 2 == 0 { 24.0 } else { step * 0.5 };
                while x < sr.max.x {
                    painter.text(
                        Pos2::new(x, y),
                        Align2::LEFT_TOP,
                        &text,
                        font.clone(),
                        color,
                    );
                    x += step;
                }
                y += step * 0.75;
                row += 1;
            }
        }
        crate::core::config::WatermarkPosition::TopLeft => {
            painter.text(
                sr.left_top() + Vec2::new(12.0, 12.0),
                Align2::LEFT_TOP,
                text,
                font,
                color,
            );
        }
        crate::core::config::WatermarkPosition::TopRight => {
            painter.text(
                sr.right_top() + Vec2::new(-12.0, 12.0),
                Align2::RIGHT_TOP,
                text,
                font,
                color,
            );
        }
        crate::core::config::WatermarkPosition::BottomLeft => {
            painter.text(
                sr.left_bottom() + Vec2::new(12.0, -12.0),
                Align2::LEFT_BOTTOM,
                text,
                font,
                color,
            );
        }
        crate::core::config::WatermarkPosition::BottomRight => {
            painter.text(
                sr.right_bottom() + Vec2::new(-12.0, -12.0),
                Align2::RIGHT_BOTTOM,
                text,
                font,
                color,
            );
        }
    }
}
