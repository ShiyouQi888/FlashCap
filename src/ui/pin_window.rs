use crate::core::config::AppConfig;
use crate::core::rasterizer::save_image_to_file;
use crate::platform::clipboard::write_image_to_clipboard;
use crate::ui::icons::{Icon, draw_icon};
use crate::ui::theme;
use egui::{
    Align2, Color32, ColorImage, CornerRadius, FontId, Frame, Id, Key, Margin, Rect, Sense, Stroke,
    TextureHandle, TextureOptions, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId,
    WindowLevel,
};
use image::RgbaImage;
use std::sync::Arc;
use std::time::Instant;

pub const MAX_PIN_WINDOWS: usize = 30;

pub struct PinGroup {
    pub id: u64,
    pub name: String,
    pub collapsed: bool,
    pub always_on_top: bool,
    pub active_idx: usize,
    pub pos: Option<[f32; 2]>,
}

pub struct PinItem {
    pub id: u64,
    pub title: String,
    pub image: Arc<RgbaImage>,
    pub texture: Option<TextureHandle>,
    pub zoom: f32,
    pub opacity: f32,
    pub locked: bool,
    pub click_through: bool,
    pub initial_pos: Option<[f32; 2]>,
    pub last_zoom_hud: Option<Instant>,
    pub group_id: Option<u64>,
}

impl PinItem {
    pub fn new(
        id: u64,
        title: impl Into<String>,
        image: RgbaImage,
        initial_pos: Option<[f32; 2]>,
    ) -> Self {
        Self {
            id,
            title: title.into(),
            image: Arc::new(image),
            texture: None,
            zoom: 1.0,
            opacity: 1.0,
            locked: false,
            click_through: false,
            initial_pos,
            last_zoom_hud: None,
            group_id: None,
        }
    }
}

pub enum PinAction {
    Close(u64),
    CloseAll,
    RunOcr(Arc<RgbaImage>),
    CollapseIntoGroup(u64),
    Ungroup(u64),
    CloseGroup(u64),
    DisbandGroup(u64),
    Toast(String),
}

/// 叠放卡片固定尺寸（内容 = 窗口 - 边框 - 内边距）。
const GROUP_CARD_W: f32 = 264.0;
const GROUP_CARD_H: f32 = 204.0;
const GROUP_HEADER_H: f32 = 38.0;
const GROUP_FOOTER_H: f32 = 28.0;
const GROUP_SECTION_GAP: f32 = 6.0;

/// 叠放卡片中与「每帧重绘/闪烁」无关、仅随交互变化的临时状态。
///
/// 存在 egui 临时数据里（按分组 id 隔离），因此无需给 `PinGroup` 增加字段，
/// 也不必改动 `app.rs` 的构造代码。
#[derive(Clone, Default)]
struct GroupCardState {
    /// 是否正在重命名（默认 false：顶部只展示标题，不显示输入框）。
    renaming: bool,
    draft: String,
    original: String,
    focus_requested: bool,
    /// 用户开始拖拽卡片后置位；拖拽结束后下一帧读取最终位置回写一次 `grp.pos`。
    drag_pending: bool,
}

impl GroupCardState {
    fn begin_rename(&mut self, current: &str) {
        self.renaming = true;
        self.original = current.to_owned();
        self.draft = current.to_owned();
        self.focus_requested = true;
    }

    fn cancel_rename(&mut self) {
        self.renaming = false;
        self.draft.clear();
        self.focus_requested = false;
    }

    /// 提交重命名并退出编辑态；名称留空时返回 `None`（保留原名）。
    fn commit_rename(&mut self) -> Option<String> {
        let trimmed = self.draft.trim();
        let next = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        self.renaming = false;
        self.draft.clear();
        self.focus_requested = false;
        next
    }
}

/// 卡片内的小图标按钮（24×24 左右），悬停/按下态与全站图标按钮一致。
fn card_icon_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    icon: Icon,
    tooltip: &str,
    enabled: bool,
) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let painter = ui.painter();
    if pressed {
        painter.rect_filled(rect, CornerRadius::same(6), theme::palette().bg_pressed);
    } else if hovered {
        painter.rect_filled(rect, CornerRadius::same(6), theme::palette().bg_hover);
    }
    let color = if !enabled {
        theme::palette().text_faint
    } else if hovered {
        theme::palette().text
    } else {
        theme::palette().text_dim
    };
    let icon_size = (rect.width().min(rect.height()) * 0.56).clamp(10.0, 16.0);
    draw_icon(
        painter,
        Rect::from_center_size(rect.center(), Vec2::splat(icon_size)),
        icon,
        color,
        1.7,
    );
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tooltip)
    } else {
        resp
    }
}

/// 缩略图上的圆形悬浮切换按钮（上一张 / 下一张）。
fn thumb_nav_button(ui: &Ui, rect: Rect, id: Id, icon: Icon, tooltip: &str) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::click());
    let painter = ui.painter();
    let fill = if resp.is_pointer_button_down_on() {
        Color32::from_rgba_unmultiplied(10, 12, 16, 245)
    } else if resp.hovered() {
        Color32::from_rgba_unmultiplied(15, 18, 24, 240)
    } else {
        Color32::from_rgba_unmultiplied(10, 12, 16, 170)
    };
    painter.rect_filled(rect, CornerRadius::same(13), fill);
    let color = if resp.hovered() {
        Color32::WHITE
    } else {
        theme::palette().text
    };
    draw_icon(
        painter,
        Rect::from_center_size(rect.center(), Vec2::splat(13.0)),
        icon,
        color,
        1.8,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip)
}

/// 标题过长时按可用宽度截断并追加省略号，避免与数量徽标/按钮重叠。
fn truncate_to_width(painter: &egui::Painter, text: &str, font: FontId, max_width: f32) -> String {
    let measure = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font.clone(), Color32::PLACEHOLDER)
            .size()
            .x
    };
    if measure(text) <= max_width {
        return text.to_owned();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut candidate = out.clone();
        candidate.push(ch);
        candidate.push('…');
        if measure(&candidate) > max_width {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "…".to_owned()
    } else {
        out.push('…');
        out
    }
}

pub fn render_pin_windows(
    ctx: &egui::Context,
    pins: &mut Vec<PinItem>,
    groups: &mut Vec<PinGroup>,
    config: &AppConfig,
    visible: bool,
) -> Option<PinAction> {
    if !visible {
        // 本帧不调用 show_viewport_immediate 时，未使用的子视口会被 egui/eframe 自动回收
        // （窗口随视口销毁）。以前这里每帧向子视口发 Visible(false)，既不会生效，也会
        // 额外触发 request_repaint，属于无谓的重绘来源，故直接返回。
        return None;
    }

    let mut pending_action: Option<PinAction> = None;

    // 1. 渲染单个贴图窗口（若所属分组处于折叠状态则隐藏）
    for pin in pins.iter_mut() {
        let vp_id = ViewportId::from_hash_of(("flashcap_pin", pin.id));
        let in_collapsed_group = pin
            .group_id
            .and_then(|gid| groups.iter().find(|g| g.id == gid))
            .is_some_and(|g| g.collapsed);

        if in_collapsed_group {
            // 所属分组折叠：本帧不渲染该贴图，子视口自动回收，不额外发 Visible(false)。
            continue;
        }

        let group_always_on_top = pin
            .group_id
            .and_then(|gid| groups.iter().find(|g| g.id == gid))
            .map(|g| g.always_on_top)
            .unwrap_or(true);

        let ppp = ctx.pixels_per_point().max(1.0);
        let base_w = (pin.image.width() as f32 / ppp).max(48.0);
        let base_h = (pin.image.height() as f32 / ppp).max(48.0);
        let target_w = (base_w * pin.zoom).clamp(40.0, 2800.0);
        let target_h = (base_h * pin.zoom).clamp(40.0, 2000.0);

        let mut builder = ViewportBuilder::default()
            .with_title(format!("FlashCap 贴图 #{}", pin.id))
            .with_decorations(false)
            .with_transparent(true)
            .with_taskbar(false)
            .with_mouse_passthrough(pin.click_through)
            .with_inner_size([target_w, target_h])
            .with_window_level(if group_always_on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            });
        if let Some(pos) = pin.initial_pos {
            builder = builder.with_position(pos);
        }

        ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
            let vp_ctx = vp_ui.ctx().clone();
            // 注意：尺寸 / 位置 / 鼠标穿透 / 置顶 / 可见性全部由上面的 ViewportBuilder
            // 交给 egui 做增量补丁（仅在值变化时下发一次）。这里以前每帧重复发送
            // Visible(true) + InnerSize + MousePassthrough：
            //   - send_viewport_cmd 每次都会 request_repaint，形成持续重绘循环；
            //   - Windows 上 InnerSize 即使尺寸不变也会走 winit request_inner_size →
            //     SetWindowPos + InvalidateRgn，导致每帧整窗失效重绘（闪烁）。
            // 因此这里不再发送任何每帧视口命令，只保留用户交互触发的 StartDrag。

            if vp_ctx.input(|i| i.viewport().close_requested()) {
                pending_action = Some(PinAction::Close(pin.id));
                return;
            }

            if vp_ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Num0)) {
                pin.zoom = 1.0;
                pin.last_zoom_hud = Some(Instant::now());
            }
            if vp_ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::G)) {
                pending_action = Some(PinAction::CollapseIntoGroup(pin.id));
                return;
            }

            let tex = pin.texture.get_or_insert_with(|| {
                let size = [pin.image.width() as usize, pin.image.height() as usize];
                let color_img = ColorImage::from_rgba_unmultiplied(size, pin.image.as_raw());
                vp_ctx.load_texture(
                    format!("pin_tex_{}", pin.id),
                    color_img,
                    TextureOptions::LINEAR,
                )
            });

            let frame = Frame::NONE.fill(Color32::TRANSPARENT);
            egui::CentralPanel::default()
                .frame(frame)
                .show(vp_ui, |ui| {
                    let rect = ui.max_rect();
                    let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());

                    let tint =
                        Color32::from_white_alpha((pin.opacity.clamp(0.15, 1.0) * 255.0) as u8);
                    ui.painter().image(
                        tex.id(),
                        rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        tint,
                    );

                    let border_color = if pin.locked {
                        Color32::from_rgba_unmultiplied(168, 85, 247, 200)
                    } else if pin.group_id.is_some() {
                        Color32::from_rgba_unmultiplied(34, 197, 94, 210)
                    } else if resp.hovered() {
                        Color32::from_rgba_unmultiplied(59, 130, 246, 230)
                    } else {
                        Color32::from_rgba_unmultiplied(120, 130, 150, 140)
                    };
                    ui.painter().rect_stroke(
                        rect.shrink(0.5),
                        CornerRadius::ZERO,
                        Stroke::new(1.5, border_color),
                        egui::StrokeKind::Inside,
                    );

                    if !pin.locked && resp.drag_started_by(egui::PointerButton::Primary) {
                        vp_ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    }

                    if resp.double_clicked() {
                        pending_action = Some(PinAction::Close(pin.id));
                    }

                    let scroll_y = vp_ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll_y.abs() > 0.1 && resp.hovered() {
                        let factor = if scroll_y > 0.0 { 1.08 } else { 0.92 };
                        pin.zoom = (pin.zoom * factor).clamp(0.2, 5.0);
                        pin.last_zoom_hud = Some(Instant::now());
                    }

                    if let Some(ts) = pin.last_zoom_hud
                        && ts.elapsed().as_secs_f32() < 1.2
                    {
                        let label = format!("{:.0}%", pin.zoom * 100.0);
                        let hud_rect = egui::Rect::from_min_size(
                            rect.left_top() + egui::vec2(8.0, 8.0),
                            egui::vec2(54.0, 22.0),
                        );
                        ui.painter().rect_filled(
                            hud_rect,
                            CornerRadius::same(6),
                            Color32::from_black_alpha(180),
                        );
                        ui.painter().text(
                            hud_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            label,
                            egui::FontId::proportional(12.0),
                            Color32::WHITE,
                        );
                    }

                    resp.context_menu(|ui| {
                        ui.set_min_width(185.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "{} ({}×{})",
                                pin.title,
                                pin.image.width(),
                                pin.image.height()
                            ))
                            .size(12.0)
                            .color(Color32::GRAY),
                        );
                        ui.separator();

                        if ui.button("识别文字 (OCR)").clicked() {
                            pending_action = Some(PinAction::RunOcr(pin.image.clone()));
                            ui.close();
                        }
                        if ui.button("收纳为叠放卡片 (Ctrl+G)").clicked() {
                            pending_action = Some(PinAction::CollapseIntoGroup(pin.id));
                            ui.close();
                        }
                        if pin.group_id.is_some() && ui.button("移出当前分组").clicked() {
                            pending_action = Some(PinAction::Ungroup(pin.id));
                            ui.close();
                        }

                        ui.separator();

                        if ui.button("复制图像到剪贴板").clicked() {
                            match write_image_to_clipboard(&pin.image) {
                                Ok(()) => {
                                    pending_action =
                                        Some(PinAction::Toast("贴图已复制到剪贴板".into()))
                                }
                                Err(e) => pending_action = Some(PinAction::Toast(e)),
                            }
                            ui.close();
                        }

                        if ui.button("另存为图片...").clicked() {
                            let default_path = config.generate_save_path(None);
                            let mut dialog = rfd::FileDialog::new()
                                .add_filter("PNG 图片", &["png"])
                                .add_filter("JPG 图片", &["jpg", "jpeg"])
                                .add_filter("WebP 图片", &["webp"]);
                            if let Some(parent) = default_path.parent() {
                                dialog = dialog.set_directory(parent);
                            }
                            if let Some(name) = default_path.file_name().and_then(|n| n.to_str()) {
                                dialog = dialog.set_file_name(name);
                            }
                            if let Some(path) = dialog.save_file() {
                                let ext = path
                                    .extension()
                                    .and_then(|e| e.to_str())
                                    .unwrap_or("png")
                                    .to_ascii_lowercase();
                                let fmt = match ext.as_str() {
                                    "jpg" | "jpeg" => crate::core::config::ImageFormatConfig::Jpg,
                                    "webp" => crate::core::config::ImageFormatConfig::Webp,
                                    _ => crate::core::config::ImageFormatConfig::Png,
                                };
                                match save_image_to_file(
                                    &pin.image,
                                    &path,
                                    fmt,
                                    config.save.jpg_quality,
                                ) {
                                    Ok(()) => {
                                        pending_action = Some(PinAction::Toast(format!(
                                            "已保存: {}",
                                            path.display()
                                        )));
                                    }
                                    Err(e) => pending_action = Some(PinAction::Toast(e)),
                                }
                            }
                            ui.close();
                        }

                        if ui.button("恢复 1:1 原始尺寸 (Ctrl+0)").clicked() {
                            pin.zoom = 1.0;
                            pin.last_zoom_hud = Some(Instant::now());
                            ui.close();
                        }

                        ui.menu_button("透明度", |ui| {
                            for (label, val) in [
                                ("100% 不透明", 1.0_f32),
                                ("85%", 0.85),
                                ("60%", 0.60),
                                ("35%", 0.35),
                            ] {
                                if ui
                                    .selectable_label((pin.opacity - val).abs() < 0.05, label)
                                    .clicked()
                                {
                                    pin.opacity = val;
                                    ui.close();
                                }
                            }
                        });

                        if ui.checkbox(&mut pin.locked, "锁定位置").changed() {
                            ui.close();
                        }
                        if ui
                            .checkbox(&mut pin.click_through, "鼠标穿透（不拦截点击）")
                            .changed()
                        {
                            ui.close();
                        }

                        ui.separator();
                        if ui.button("关闭此贴图 (双击)").clicked() {
                            pending_action = Some(PinAction::Close(pin.id));
                            ui.close();
                        }
                        if ui.button("关闭全部贴图").clicked() {
                            pending_action = Some(PinAction::CloseAll);
                            ui.close();
                        }
                    });
                });
        });
    }

    // 2. 渲染已折叠贴图分组的「叠放卡片」窗口
    for grp in groups.iter_mut() {
        let vp_id = ViewportId::from_hash_of(("flashcap_pin_group", grp.id));
        // 展开态 / 空分组：本帧不渲染该视口，egui/eframe 会自动回收窗口；
        // 不再像以前那样每帧向已不存在的视口发送 Visible(false)。
        if !grp.collapsed {
            continue;
        }

        let member_indices: Vec<usize> = pins
            .iter()
            .enumerate()
            .filter(|(_, p)| p.group_id == Some(grp.id))
            .map(|(idx, _)| idx)
            .collect();
        if member_indices.is_empty() {
            continue;
        }

        grp.active_idx %= member_indices.len();
        let active_pin_idx = member_indices[grp.active_idx];
        let count = member_indices.len();

        // 尺寸 / 位置 / 置顶只在变化时由 ViewportBuilder::patch 下发一次；
        // 不再每帧发送 Visible(true) / InnerSize，也不再每帧回写 outer_rect → with_position。
        let mut builder = ViewportBuilder::default()
            .with_title(format!("FlashCap 叠放卡片 - {}", grp.name))
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_inner_size([GROUP_CARD_W, GROUP_CARD_H])
            .with_window_level(if grp.always_on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            });
        if let Some(pos) = grp.pos {
            builder = builder.with_position(pos);
        }

        ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
            let vp_ctx = vp_ui.ctx().clone();

            if vp_ctx.input(|i| i.viewport().close_requested()) {
                pending_action = Some(PinAction::CloseGroup(grp.id));
                return;
            }

            // 重命名 / 拖拽等纯交互状态放在 egui 临时数据里，无需给 PinGroup 增字段。
            let state_id = Id::unique(("flashcap_pin_group_card", grp.id));
            let mut state: GroupCardState = vp_ctx.data_mut(|d| {
                d.get_temp_mut_or_default::<GroupCardState>(state_id)
                    .clone()
            });
            // 本帧 UI 以进入本帧时的编辑态为准，避免“失焦提交”后同一帧内按钮布局跳变。
            let was_renaming = state.renaming;

            let active_pin = &mut pins[active_pin_idx];
            let tex = active_pin.texture.get_or_insert_with(|| {
                let size = [
                    active_pin.image.width() as usize,
                    active_pin.image.height() as usize,
                ];
                let ci = ColorImage::from_rgba_unmultiplied(size, active_pin.image.as_raw());
                vp_ctx.load_texture(
                    format!("pin_tex_{}", active_pin.id),
                    ci,
                    TextureOptions::LINEAR,
                )
            });
            let tex_id = tex.id();
            let img_w = active_pin.image.width() as f32;
            let img_h = active_pin.image.height() as f32;

            let frame = Frame::NONE
                .fill(theme::palette().bg_panel)
                .stroke(Stroke::new(1.0, theme::palette().accent_border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(10));

            let panel_resp = egui::CentralPanel::default()
                .frame(frame)
                .show(vp_ui, |ui| {
                    let p = ui.painter().clone();
                    let area = ui.max_rect();

                    // 纵向分区：标题栏 / 缩略图 / 底部操作栏
                    let header = Rect::from_min_max(
                        area.left_top(),
                        egui::pos2(area.right(), area.top() + GROUP_HEADER_H),
                    );
                    let footer = Rect::from_min_max(
                        egui::pos2(area.left(), area.bottom() - GROUP_FOOTER_H),
                        area.right_bottom(),
                    );
                    let thumb = Rect::from_min_max(
                        egui::pos2(area.left(), header.bottom() + GROUP_SECTION_GAP),
                        egui::pos2(area.right(), footer.top() - GROUP_SECTION_GAP),
                    );

                    // 右上角：编辑 / 关闭；编辑态下变成 保存 / 取消
                    let close_rect = Rect::from_center_size(
                        egui::pos2(area.right() - 12.0, header.center().y),
                        Vec2::splat(24.0),
                    );
                    let edit_rect = Rect::from_center_size(
                        egui::pos2(close_rect.left() - 14.0, header.center().y),
                        Vec2::splat(24.0),
                    );

                    // 数量徽标（仅非编辑态展示）
                    let badge_font = FontId::proportional(10.5);
                    let badge_text = format!("{count} 张");
                    let badge_w =
                        p.layout_no_wrap(
                            badge_text.clone(),
                            badge_font.clone(),
                            theme::palette().accent_hover,
                        )
                        .size()
                        .x + 14.0;
                    let badge_rect = Rect::from_center_size(
                        egui::pos2(edit_rect.left() - 6.0 - badge_w * 0.5, header.center().y),
                        Vec2::new(badge_w, 18.0),
                    );

                    // 左侧标题区即拖拽区；编辑时只留握把可拖，避免与文本选择冲突。
                    let grip_rect =
                        Rect::from_min_size(area.left_top(), Vec2::new(18.0, GROUP_HEADER_H));
                    let drag_rect = if was_renaming {
                        grip_rect
                    } else {
                        Rect::from_min_max(
                            area.left_top(),
                            egui::pos2(edit_rect.left() - 4.0, header.bottom()),
                        )
                    };
                    let drag_resp = ui.interact(
                        drag_rect,
                        ui.scope_id().with(("pin_group_drag", grp.id)),
                        Sense::drag(),
                    );
                    let drag_hovered = drag_resp.hovered();
                    if drag_resp.drag_started() {
                        // Windows 的 StartDrag 会进入系统移动循环（期间不跑 UI 帧），
                        // 下一帧再记录最终位置，避免每帧 outer_rect → with_position 反馈。
                        state.drag_pending = true;
                        vp_ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                        vp_ctx.request_repaint();
                    }
                    let _ = drag_resp
                        .on_hover_cursor(egui::CursorIcon::Grab)
                        .on_hover_text("按住拖拽移动叠放卡片");
                    draw_icon(
                        &p,
                        Rect::from_center_size(grip_rect.center(), Vec2::splat(14.0)),
                        Icon::Grip,
                        if drag_hovered && !was_renaming {
                            theme::palette().text_dim
                        } else {
                            theme::palette().text_faint
                        },
                        1.6,
                    );

                    let title_left = area.left() + 24.0;
                    let title_right = if was_renaming {
                        edit_rect.left() - 6.0
                    } else {
                        badge_rect.left() - 8.0
                    };
                    let title_rect = Rect::from_min_max(
                        egui::pos2(title_left, header.top() + 2.0),
                        egui::pos2(title_right.max(title_left + 32.0), header.bottom() - 2.0),
                    );

                    // 标题：默认是清晰的文字标题；只有点击「编辑」或右键「重命名」后才出现输入框。
                    let mut rename_handled = false;
                    if was_renaming {
                        let edit = ui.put(
                            Rect::from_center_size(
                                title_rect.center(),
                                Vec2::new(title_rect.width(), 26.0),
                            ),
                            egui::TextEdit::singleline(&mut state.draft)
                                .desired_width(title_rect.width())
                                .font(FontId::proportional(13.0))
                                .margin(Margin::symmetric(8, 4))
                                .char_limit(24)
                                .hint_text("分组名称"),
                        );
                        if state.focus_requested {
                            edit.request_focus();
                            state.focus_requested = false;
                        }
                        let esc = vp_ctx.input(|i| i.key_pressed(Key::Escape));
                        if esc {
                            // Esc：放弃修改，恢复原名。
                            grp.name = state.original.clone();
                            state.cancel_rename();
                            rename_handled = true;
                        } else if edit.lost_focus() {
                            // Enter / 点击别处：提交（空名称保留原名）。
                            if let Some(next) = state.commit_rename() {
                                grp.name = next;
                            }
                            rename_handled = true;
                        }
                    } else {
                        p.text(
                            egui::pos2(title_left, header.top() + 4.0),
                            Align2::LEFT_TOP,
                            "叠放卡片",
                            FontId::proportional(10.0),
                            theme::palette().text_muted,
                        );
                        let name_font = FontId::proportional(13.5);
                        let display_name =
                            truncate_to_width(&p, &grp.name, name_font.clone(), title_rect.width());
                        p.text(
                            egui::pos2(title_left, header.top() + 17.0),
                            Align2::LEFT_TOP,
                            display_name,
                            name_font,
                            theme::palette().text,
                        );
                        p.rect_filled(
                            badge_rect,
                            CornerRadius::same(9),
                            Color32::from_rgba_unmultiplied(59, 130, 246, 38),
                        );
                        p.rect_stroke(
                            badge_rect,
                            CornerRadius::same(9),
                            Stroke::new(1.0, theme::palette().accent_border),
                            egui::StrokeKind::Inside,
                        );
                        p.text(
                            badge_rect.center(),
                            Align2::CENTER_CENTER,
                            badge_text,
                            badge_font,
                            theme::palette().accent_hover,
                        );
                    }

                    // 右上角按钮
                    if was_renaming {
                        let save = card_icon_button(
                            ui,
                            edit_rect,
                            ui.scope_id().with(("pin_group_save", grp.id)),
                            Icon::Check,
                            "保存名称 (Enter)",
                            true,
                        );
                        if save.clicked() && !rename_handled {
                            if let Some(next) = state.commit_rename() {
                                grp.name = next;
                            }
                        }
                        let cancel = card_icon_button(
                            ui,
                            close_rect,
                            ui.scope_id().with(("pin_group_cancel", grp.id)),
                            Icon::Close,
                            "取消重命名 (Esc)",
                            true,
                        );
                        // 点击取消时 TextEdit 已先因失焦提交；这里以「恢复原名」覆盖。
                        if cancel.clicked() {
                            grp.name = state.original.clone();
                            state.cancel_rename();
                        }
                    } else {
                        let edit_btn = card_icon_button(
                            ui,
                            edit_rect,
                            ui.scope_id().with(("pin_group_edit", grp.id)),
                            Icon::Edit,
                            "重命名分组",
                            true,
                        );
                        if edit_btn.clicked() {
                            state.begin_rename(&grp.name);
                        }
                        let close_btn = card_icon_button(
                            ui,
                            close_rect,
                            ui.scope_id().with(("pin_group_close", grp.id)),
                            Icon::Close,
                            "关闭整组贴图",
                            true,
                        );
                        if close_btn.clicked() {
                            pending_action = Some(PinAction::CloseGroup(grp.id));
                        }
                    }

                    // 中部缩略图：单击展开；多图时左右两侧悬浮箭头切换。
                    let thumb_resp = ui.interact(
                        thumb,
                        ui.scope_id().with(("pin_group_thumb", grp.id)),
                        Sense::click(),
                    );
                    p.rect_filled(thumb, CornerRadius::same(8), theme::palette().bg_inset);
                    let pad = 6.0_f32;
                    let avail_w = (thumb.width() - pad * 2.0).max(1.0);
                    let avail_h = (thumb.height() - pad * 2.0).max(1.0);
                    let scale = (avail_w / img_w.max(1.0)).min(avail_h / img_h.max(1.0));
                    let draw_size = Vec2::new(
                        (img_w * scale).clamp(1.0, avail_w),
                        (img_h * scale).clamp(1.0, avail_h),
                    );
                    let centered = Rect::from_center_size(thumb.center(), draw_size);
                    p.image(
                        tex_id,
                        centered,
                        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    let thumb_hovered = thumb_resp.hovered();
                    p.rect_stroke(
                        thumb,
                        CornerRadius::same(8),
                        Stroke::new(
                            1.0,
                            if thumb_hovered {
                                theme::palette().accent_border
                            } else {
                                theme::palette().border_soft
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );

                    let mut nav_dir: Option<isize> = None;
                    if count > 1 {
                        let left_rect = Rect::from_center_size(
                            egui::pos2(thumb.left() + 20.0, thumb.center().y),
                            Vec2::splat(26.0),
                        );
                        let right_rect = Rect::from_center_size(
                            egui::pos2(thumb.right() - 20.0, thumb.center().y),
                            Vec2::splat(26.0),
                        );
                        if thumb_nav_button(
                            ui,
                            left_rect,
                            ui.scope_id().with(("pin_group_thumb_prev", grp.id)),
                            Icon::Collapse,
                            "上一张",
                        )
                        .clicked()
                        {
                            nav_dir = Some(-1);
                        }
                        if thumb_nav_button(
                            ui,
                            right_rect,
                            ui.scope_id().with(("pin_group_thumb_next", grp.id)),
                            Icon::Expand,
                            "下一张",
                        )
                        .clicked()
                        {
                            nav_dir = Some(1);
                        }
                    }

                    if thumb_hovered && nav_dir.is_none() {
                        // 悬停时提示可单击展开，让卡片用途一眼可辨。
                        let hint_font = FontId::proportional(10.5);
                        let hint = "单击展开";
                        let hint_w = p
                            .layout_no_wrap(hint.to_owned(), hint_font.clone(), Color32::WHITE)
                            .size()
                            .x
                            + 14.0;
                        let hint_rect = Rect::from_min_size(
                            egui::pos2(thumb.right() - 8.0 - hint_w, thumb.bottom() - 8.0 - 20.0),
                            Vec2::new(hint_w, 20.0),
                        );
                        p.rect_filled(
                            hint_rect,
                            CornerRadius::same(10),
                            Color32::from_rgba_unmultiplied(10, 12, 16, 200),
                        );
                        p.text(
                            hint_rect.center(),
                            Align2::CENTER_CENTER,
                            hint,
                            hint_font,
                            Color32::WHITE,
                        );
                    }

                    if let Some(dir) = nav_dir {
                        grp.active_idx = if dir < 0 {
                            (grp.active_idx + count - 1) % count
                        } else {
                            (grp.active_idx + 1) % count
                        };
                    } else if thumb_resp.clicked() {
                        grp.collapsed = false;
                    }

                    // 底部：上一张 / 页码 / 下一张 + 展开分组
                    let prev_rect = Rect::from_center_size(
                        egui::pos2(area.left() + 13.0, footer.center().y),
                        Vec2::splat(26.0),
                    );
                    let page_rect = Rect::from_center_size(
                        egui::pos2(area.left() + 53.0, footer.center().y),
                        Vec2::new(50.0, GROUP_FOOTER_H),
                    );
                    let next_rect = Rect::from_center_size(
                        egui::pos2(area.left() + 93.0, footer.center().y),
                        Vec2::splat(26.0),
                    );
                    let expand_rect = Rect::from_center_size(
                        egui::pos2(area.right() - 43.0, footer.center().y),
                        Vec2::new(86.0, 26.0),
                    );

                    let prev_resp = card_icon_button(
                        ui,
                        prev_rect,
                        ui.scope_id().with(("pin_group_prev", grp.id)),
                        Icon::Collapse,
                        "上一张",
                        count > 1,
                    );
                    let next_resp = card_icon_button(
                        ui,
                        next_rect,
                        ui.scope_id().with(("pin_group_next", grp.id)),
                        Icon::Expand,
                        "下一张",
                        count > 1,
                    );
                    if count > 1 {
                        if prev_resp.clicked() {
                            grp.active_idx = (grp.active_idx + count - 1) % count;
                        } else if next_resp.clicked() {
                            grp.active_idx = (grp.active_idx + 1) % count;
                        }
                    }
                    p.text(
                        page_rect.center(),
                        Align2::CENTER_CENTER,
                        format!("{} / {}", grp.active_idx + 1, count),
                        FontId::proportional(11.5),
                        if count > 1 {
                            theme::palette().text_dim
                        } else {
                            theme::palette().text_faint
                        },
                    );

                    let expand_resp = ui.interact(
                        expand_rect,
                        ui.scope_id().with(("pin_group_expand", grp.id)),
                        Sense::click(),
                    );
                    let expand_fill = if expand_resp.is_pointer_button_down_on() {
                        theme::palette().accent
                    } else if expand_resp.hovered() {
                        theme::palette().accent_action_hover
                    } else {
                        theme::palette().accent
                    };
                    p.rect_filled(expand_rect, CornerRadius::same(7), expand_fill);
                    p.text(
                        expand_rect.center(),
                        Align2::CENTER_CENTER,
                        "展开分组",
                        FontId::proportional(12.0),
                        Color32::WHITE,
                    );
                    if expand_resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("展开分组，恢复全部贴图")
                        .clicked()
                    {
                        grp.collapsed = false;
                    }
                });

            // 右键菜单：用 container_context_menu，右键落在缩略图/按钮上也能弹出。
            if !was_renaming {
                panel_resp.response.container_context_menu(|ui| {
                    ui.set_min_width(196.0);
                    ui.label(
                        egui::RichText::new(format!("{} · {} 张", grp.name, count))
                            .size(11.5)
                            .color(theme::palette().text_dim),
                    );
                    ui.separator();
                    if ui.button("重命名分组…").clicked() {
                        state.begin_rename(&grp.name);
                        ui.close();
                    }
                    if ui.button("展开全部贴图").clicked() {
                        grp.collapsed = false;
                        ui.close();
                    }
                    if ui
                        .checkbox(&mut grp.always_on_top, "保持分组置顶")
                        .changed()
                    {
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("解散分组（保留贴图）").clicked() {
                        pending_action = Some(PinAction::DisbandGroup(grp.id));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("关闭整组贴图").clicked() {
                        pending_action = Some(PinAction::CloseGroup(grp.id));
                        ui.close();
                    }
                });
            }

            // 首次显示时记下系统安排的落点（只写一次），之后只有用户拖拽结束才回写；
            // 其余时间不再读取 outer_rect 覆盖 grp.pos，从根上消除
            // outer_rect ↔ with_position 的每帧反馈。
            if grp.pos.is_none() {
                if let Some(outer) = vp_ctx.input(|i| i.viewport().outer_rect) {
                    grp.pos = Some([outer.min.x, outer.min.y]);
                }
            }
            if state.drag_pending {
                if let Some(outer) = vp_ctx.input(|i| i.viewport().outer_rect) {
                    let next = [outer.min.x, outer.min.y];
                    let moved = grp.pos.is_none_or(|cur| {
                        (cur[0] - next[0]).abs() > 0.5 || (cur[1] - next[1]).abs() > 0.5
                    });
                    if moved {
                        grp.pos = Some(next);
                    }
                }
                state.drag_pending = false;
            }

            vp_ctx.data_mut(|d| {
                *d.get_temp_mut_or_default::<GroupCardState>(state_id) = state;
            });
        });
    }

    pending_action
}

pub fn disable_all_click_through(pins: &mut [PinItem]) {
    for p in pins {
        p.click_through = false;
    }
}

#[cfg(test)]
mod tests {
    //! 无原生窗口的 egui 无头测试：在测试环境里 `show_viewport_immediate` 会退化为
    //! 内嵌 egui Window，因此可以直接渲染叠放卡片并模拟点击/键盘/右键菜单，
    //! 用于回归「默认不显示输入框、标题/数量展示、翻页、展开、重命名、右键菜单」等交互。
    use super::*;
    use egui::{
        Context, Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Shape, ViewportId,
    };

    struct Harness {
        ctx: Context,
        pins: Vec<PinItem>,
        groups: Vec<PinGroup>,
        config: AppConfig,
        time: f64,
    }

    fn grouped_fixture() -> (Vec<PinItem>, Vec<PinGroup>) {
        let mut a = PinItem::new(
            1,
            "贴图 #1",
            RgbaImage::from_pixel(120, 80, image::Rgba([40, 90, 160, 255])),
            None,
        );
        let mut b = PinItem::new(
            2,
            "贴图 #2",
            RgbaImage::from_pixel(90, 120, image::Rgba([160, 90, 40, 255])),
            None,
        );
        a.group_id = Some(1);
        b.group_id = Some(1);
        let groups = vec![PinGroup {
            id: 1,
            name: "贴图组 #1".to_owned(),
            collapsed: true,
            always_on_top: true,
            active_idx: 0,
            pos: None,
        }];
        (vec![a, b], groups)
    }

    impl Harness {
        fn new() -> Self {
            let (pins, groups) = grouped_fixture();
            Self {
                ctx: Context::default(),
                pins,
                groups,
                config: AppConfig::default(),
                time: 0.0,
            }
        }

        fn frame(&mut self, events: Vec<Event>) -> (FullOutput, Option<PinAction>) {
            self.time += 1.0 / 60.0;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                events,
                time: Some(self.time),
                focused: true,
                ..Default::default()
            };
            let mut action = None;
            let ctx = self.ctx.clone();
            let pins = &mut self.pins;
            let groups = &mut self.groups;
            let config = &self.config;
            let out = self.ctx.run_ui(input, |_ui| {
                action = render_pin_windows(&ctx, pins, groups, config, true);
            });
            (out, action)
        }

        fn idle(&mut self) -> FullOutput {
            self.frame(Vec::new()).0
        }

        /// 模拟一次主键点击（按下帧 → 抬起帧 → 稳定帧），返回抬起帧的 PinAction。
        fn click(&mut self, pos: Pos2) -> Option<PinAction> {
            self.click_button(pos, PointerButton::Primary);
            // 抬起帧可能触发状态变化，再跑一帧让标题/页码/输入框稳定。
            self.frame(Vec::new());
            self.last_action.clone()
        }

        fn click_button(&mut self, pos: Pos2, button: PointerButton) {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ]);
            let (_, action) = self.frame(vec![Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers: Modifiers::NONE,
            }]);
            self.last_action = action;
        }

        fn key(&mut self, key: Key) {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
        }
    }

    // 说明：PinAction 没有 Debug/PartialEq，用 matches! 断言。
    // `last_action` 记录最近一次点击帧的返回值。
    impl Harness {
        fn last_action(&self) -> Option<PinAction> {
            self.last_action.take()
        }
    }

    fn walk_shapes(shape: &Shape, f: &mut impl FnMut(&Shape)) {
        f(shape);
        if let Shape::Vec(v) = shape {
            for s in v {
                walk_shapes(s, f);
            }
        }
    }

    fn text_rects(out: &FullOutput, needle: &str) -> Vec<Rect> {
        let mut rects = Vec::new();
        for clipped in &out.shapes {
            walk_shapes(&clipped.shape, &mut |s| {
                if let Shape::Text(t) = s
                    && t.galley.text().contains(needle)
                {
                    rects.push(Rect::from_min_size(t.pos, t.galley.size()));
                }
            });
        }
        rects
    }

    fn text_center(out: &FullOutput, needle: &str) -> Option<Pos2> {
        text_rects(out, needle).first().map(|r| r.center())
    }

    /// 从卡片面板 Frame 的圆角矩形反推内容区（窗口 264×204，边框 1 + 内边距 10）。
    fn card_area(out: &FullOutput) -> Rect {
        let mut found = None;
        for clipped in &out.shapes {
            walk_shapes(&clipped.shape, &mut |s| {
                if let Shape::Rect(r) = s
                    && r.fill == theme::palette().bg_panel
                    && r.corner_radius == CornerRadius::same(12)
                    && r.rect.width() > 200.0
                {
                    found = Some(r.rect);
                }
            });
        }
        found
            .expect("group card frame should be painted")
            .shrink(11.0)
    }

    #[test]
    fn group_rename_state_helpers() {
        let mut state = GroupCardState::default();
        state.begin_rename("贴图组 #1");
        assert!(state.renaming && state.focus_requested);
        state.draft = "  新名字  ".to_owned();
        assert_eq!(state.commit_rename().as_deref(), Some("新名字"));
        assert!(!state.renaming && state.draft.is_empty());

        state.begin_rename("原名");
        state.draft = "   ".to_owned();
        assert_eq!(state.commit_rename(), None, "空名称应保留原名");

        state.begin_rename("原名");
        state.draft = "改名中".to_owned();
        assert_eq!(state.original, "原名");
        state.cancel_rename();
        assert!(!state.renaming && state.draft.is_empty());
    }

    #[test]
    fn group_card_defaults_to_clear_title_without_textedit() {
        let mut h = Harness::new();
        let out = h.idle();
        let area = card_area(&out);
        assert!(area.width() > 200.0 && area.height() > 150.0);

        for expected in ["叠放卡片", "贴图组 #1", "2 张", "1 / 2", "展开分组"] {
            assert!(
                !text_rects(&out, expected).is_empty(),
                "默认卡片应显示 `{expected}`"
            );
        }
        // 默认不渲染输入框（编辑态才有）：既没有占位提示，也没有「已进入编辑」的特征。
        assert!(
            text_rects(&out, "分组名称").is_empty(),
            "默认不应显示重命名输入框"
        );
        assert!(!h.groups[0].collapsed, false);
        assert_eq!(h.groups[0].active_idx, 0);
        assert!(
            text_rects(&out, "贴图组 #1").len() >= 1,
            "标题名称应直接可见"
        );
    }

    #[test]
    fn group_card_navigation_and_expand() {
        let mut h = Harness::new();
        let out = h.idle();
        let area = card_area(&out);
        let thumb_cy = area.top() + 96.0;

        // 缩略图右侧悬浮箭头 → 下一张
        assert!(h.click(Pos2::new(area.right() - 20.0, thumb_cy)).is_none());
        assert_eq!(h.groups[0].active_idx, 1);
        let out = h.idle();
        assert!(
            !text_rects(&out, "2 / 2").is_empty(),
            "点击缩略图下一张后页码应更新为 2 / 2"
        );

        // 底部「上一张」→ 回到第一张
        h.click(Pos2::new(area.left() + 13.0, area.bottom() - 14.0));
        assert_eq!(h.groups[0].active_idx, 0);
        // 底部「下一张」→ 第二张
        h.click(Pos2::new(area.left() + 93.0, area.bottom() - 14.0));
        assert_eq!(h.groups[0].active_idx, 1);

        // 点击「展开分组」→ 分组展开，卡片消失
        let out = h.idle();
        let expand = text_center(&out, "展开分组").expect("展开分组按钮");
        assert!(h.click(expand).is_none());
        assert!(!h.groups[0].collapsed, "点击展开后分组应展开");
        let out = h.idle();
        assert!(
            text_rects(&out, "展开分组").is_empty(),
            "展开后叠放卡片不应继续渲染"
        );
    }

    #[test]
    fn group_card_edit_rename_commit_and_escape() {
        let mut h = Harness::new();
        let out = h.idle();
        let area = card_area(&out);
        let edit_pos = Pos2::new(area.right() - 38.0, area.top() + 19.0);

        // 点击编辑按钮 → 下一帧出现输入框，分类标题/数量徽标隐藏
        assert!(h.click(edit_pos).is_none());
        let out = h.idle();
        assert!(
            text_rects(&out, "叠放卡片").is_empty(),
            "编辑态下顶部应切换为输入框"
        );
        assert!(
            text_rects(&out, "2 张").is_empty(),
            "编辑态下数量徽标应隐藏"
        );

        // 输入文字 + Enter 提交
        h.frame(vec![Event::Text("Alpha".to_owned())]);
        h.key(Key::Enter);
        let out = h.idle();
        assert!(
            h.groups[0].name.contains("Alpha"),
            "Enter 应提交重命名，实际名称: {}",
            h.groups[0].name
        );
        assert!(
            !text_rects(&out, "叠放卡片").is_empty(),
            "提交后应回到标题展示态"
        );
        let committed = h.groups[0].name.clone();

        // 再次编辑 → 输入 → Esc 取消，应恢复原名
        let out = h.idle();
        let area = card_area(&out);
        let edit_pos = Pos2::new(area.right() - 38.0, area.top() + 19.0);
        h.click(edit_pos);
        h.idle();
        h.frame(vec![Event::Text("ZZZ".to_owned())]);
        h.key(Key::Escape);
        h.idle();
        assert_eq!(h.groups[0].name, committed, "Esc 应放弃修改并恢复原名");
        assert!(!h.groups[0].name.contains("ZZZ"), "取消后不应保留草稿内容");
    }

    #[test]
    fn group_card_context_menu_rename_disband_and_close() {
        let mut h = Harness::new();
        let out = h.idle();
        let area = card_area(&out);
        let thumb_center = Pos2::new(area.center().x, area.top() + 96.0);

        // 右键缩略图 → 弹出菜单（用 container_context_menu，落在子控件上也能弹）
        h.click_button(thumb_center, PointerButton::Secondary);
        let out = h.idle();
        for expected in [
            "重命名分组…",
            "展开全部贴图",
            "保持分组置顶",
            "解散分组（保留贴图）",
            "关闭整组贴图",
        ] {
            assert!(
                !text_rects(&out, expected).is_empty(),
                "右键菜单应包含 `{expected}`"
            );
        }

        // 点击菜单「重命名分组…」→ 进入编辑态
        let rename_item = text_center(&out, "重命名分组…").expect("重命名菜单项");
        h.click(rename_item);
        let out = h.idle();
        assert!(
            text_rects(&out, "叠放卡片").is_empty(),
            "右键重命名应进入编辑态"
        );
        h.key(Key::Escape);
        h.idle();
        assert!(
            !text_rects(&h.idle(), "叠放卡片").is_empty(),
            "Esc 后应退出编辑态"
        );

        // 再次右键 → 解散分组
        h.click_button(thumb_center, PointerButton::Secondary);
        let out = h.idle();
        let disband_item = text_center(&out, "解散分组（保留贴图）").expect("解散菜单项");
        let action = h.click(disband_item);
        assert!(
            matches!(action, Some(PinAction::DisbandGroup(1))),
            "点击解散应返回 DisbandGroup(1)"
        );

        // 再次右键 → 关闭整组
        h.click_button(thumb_center, PointerButton::Secondary);
        let out = h.idle();
        let close_item = text_center(&out, "关闭整组贴图").expect("关闭菜单项");
        let action = h.click(close_item);
        assert!(
            matches!(action, Some(PinAction::CloseGroup(1))),
            "点击关闭整组应返回 CloseGroup(1)"
        );
        // 菜单交互不应意外改动分组状态
        assert!(h.groups[0].collapsed);
    }

    #[test]
    fn group_card_close_button_and_single_pin_render() {
        let mut h = Harness::new();
        let out = h.idle();
        let area = card_area(&out);
        let close_pos = Pos2::new(area.right() - 12.0, area.top() + 19.0);
        let action = h.click(close_pos);
        assert!(
            matches!(action, Some(PinAction::CloseGroup(1))),
            "点击 × 应返回 CloseGroup(1)"
        );

        // 单张未分组贴图：不应渲染叠放卡片，也不应 panic。
        let mut solo = PinItem::new(
            7,
            "单张贴图",
            RgbaImage::from_pixel(64, 48, image::Rgba([10, 20, 30, 255])),
            Some([100.0, 100.0]),
        );
        solo.group_id = None;
        let mut pins = vec![solo];
        let mut groups = Vec::new();
        let config = AppConfig::default();
        let ctx = Context::default();
        let mut action = None;
        let out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                ..Default::default()
            },
            |ui| {
                action = render_pin_windows(ui.ctx(), &mut pins, &mut groups, &config, true);
            },
        );
        assert!(action.is_none());
        assert!(text_rects(&out, "展开分组").is_empty());
        // 隐藏状态（截图/录制期间）不应渲染任何贴图/卡片，也不应产生动作。
        let mut action = None;
        let out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                ..Default::default()
            },
            |ui| {
                action = render_pin_windows(ui.ctx(), &mut pins, &mut groups, &config, false);
            },
        );
        assert!(action.is_none());
        assert!(text_rects(&out, "展开分组").is_empty());
        assert!(text_rects(&out, "贴图").is_empty());
    }
}
