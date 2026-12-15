use crate::core::config::AppConfig;
use crate::core::rasterizer::save_image_to_file;
use crate::platform::clipboard::write_image_to_clipboard;
use crate::ui::icons::{Icon, draw_icon, icon_button};
use crate::ui::theme;
use egui::{
    Color32, ColorImage, CornerRadius, Frame, Margin, Stroke, TextureHandle, TextureOptions, Vec2,
    ViewportBuilder, ViewportCommand, ViewportId,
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

pub fn render_pin_windows(
    ctx: &egui::Context,
    pins: &mut Vec<PinItem>,
    groups: &mut Vec<PinGroup>,
    config: &AppConfig,
    visible: bool,
) -> Option<PinAction> {
    if !visible {
        for pin in pins.iter() {
            let vp_id = ViewportId::from_hash_of(("flashcap_pin", pin.id));
            ctx.send_viewport_cmd_to(vp_id, ViewportCommand::Visible(false));
        }
        for grp in groups.iter() {
            let vp_id = ViewportId::from_hash_of(("flashcap_pin_group", grp.id));
            ctx.send_viewport_cmd_to(vp_id, ViewportCommand::Visible(false));
        }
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
            ctx.send_viewport_cmd_to(vp_id, ViewportCommand::Visible(false));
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
            .with_inner_size([target_w, target_h]);
        if group_always_on_top {
            builder = builder.with_always_on_top();
        }
        if let Some(pos) = pin.initial_pos {
            builder = builder.with_position(pos);
        }

        ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
            let vp_ctx = vp_ui.ctx().clone();
            vp_ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            vp_ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(target_w, target_h)));
            vp_ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(pin.click_through));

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
            egui::CentralPanel::default().frame(frame).show(vp_ui, |ui| {
                let rect = ui.max_rect();
                let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());

                let tint = Color32::from_white_alpha((pin.opacity.clamp(0.15, 1.0) * 255.0) as u8);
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
                            Ok(()) => pending_action = Some(PinAction::Toast("贴图已复制到剪贴板".into())),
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
                            match save_image_to_file(&pin.image, &path, fmt, config.save.jpg_quality) {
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
                            if ui.selectable_label((pin.opacity - val).abs() < 0.05, label).clicked() {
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
        if !grp.collapsed {
            ctx.send_viewport_cmd_to(vp_id, ViewportCommand::Visible(false));
            continue;
        }

        let member_indices: Vec<usize> = pins
            .iter()
            .enumerate()
            .filter(|(_, p)| p.group_id == Some(grp.id))
            .map(|(idx, _)| idx)
            .collect();

        if member_indices.is_empty() {
            ctx.send_viewport_cmd_to(vp_id, ViewportCommand::Visible(false));
            continue;
        }

        grp.active_idx %= member_indices.len();
        let active_pin_idx = member_indices[grp.active_idx];
        let count = member_indices.len();

        let card_w = 246.0_f32;
        let card_h = 186.0_f32;
        let mut builder = ViewportBuilder::default()
            .with_title(format!("FlashCap 叠放卡片 - {}", grp.name))
            .with_decorations(false)
            .with_transparent(true)
            .with_taskbar(false)
            .with_inner_size([card_w, card_h]);
        if grp.always_on_top {
            builder = builder.with_always_on_top();
        }
        if let Some(pos) = grp.pos {
            builder = builder.with_position(pos);
        }

        ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
            let vp_ctx = vp_ui.ctx().clone();
            vp_ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            vp_ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(card_w, card_h)));

            let active_pin = &mut pins[active_pin_idx];
            let tex = active_pin.texture.get_or_insert_with(|| {
                let size = [active_pin.image.width() as usize, active_pin.image.height() as usize];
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
                .fill(Color32::from_rgba_unmultiplied(24, 26, 33, 245))
                .stroke(Stroke::new(1.5, Color32::from_rgb(59, 130, 246)))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(8));

            let panel_resp = egui::CentralPanel::default().frame(frame).show(vp_ui, |ui| {
                // 顶部标题与数量徽标（可拖拽）
                ui.horizontal(|ui| {
                    let (drag_rect, drag) =
                        ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::drag());
                    draw_icon(
                        ui.painter(),
                        egui::Rect::from_center_size(drag_rect.center(), Vec2::splat(18.0)),
                        Icon::Copy,
                        theme::TEXT_DIM,
                        1.6,
                    );
                    let drag = drag.on_hover_text("拖拽移动叠放卡片");
                    if drag.drag_started() {
                        vp_ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    }

                    ui.add(
                        egui::TextEdit::singleline(&mut grp.name)
                            .desired_width(110.0)
                            .font(egui::FontId::proportional(12.5)),
                    );

                    ui.label(
                        egui::RichText::new(format!("{count}张"))
                            .size(11.5)
                            .color(Color32::from_rgb(96, 165, 250)),
                    );

                    if ui.button("×").on_hover_text("关闭整组贴图").clicked() {
                        pending_action = Some(PinAction::CloseGroup(grp.id));
                    }
                });

                ui.add_space(4.0);

                // 中间缩略图区域（单击展开）
                let thumb_avail = Vec2::new(card_w - 20.0, 108.0);
                let scale = (thumb_avail.x / img_w.max(1.0)).min(thumb_avail.y / img_h.max(1.0));
                let draw_size = Vec2::new(img_w * scale, img_h * scale);
                let (thumb_rect, thumb_resp) =
                    ui.allocate_exact_size(thumb_avail, egui::Sense::click());
                let centered = egui::Rect::from_center_size(thumb_rect.center(), draw_size);
                ui.painter().rect_filled(
                    thumb_rect,
                    CornerRadius::same(6),
                    Color32::from_rgb(16, 18, 22),
                );
                ui.painter().image(
                    tex_id,
                    centered,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                if thumb_resp.on_hover_text("单击展开全部贴图").clicked() {
                    grp.collapsed = false;
                }

                ui.add_space(4.0);

                // 底部切换与展开栏
                ui.horizontal(|ui| {
                    if icon_button(ui, Icon::Collapse, "上一张", false).clicked() {
                        grp.active_idx = (grp.active_idx + count - 1) % count;
                    }
                    ui.label(
                        egui::RichText::new(format!("{}/{}", grp.active_idx + 1, count))
                            .size(11.5)
                            .color(Color32::GRAY),
                    );
                    if icon_button(ui, Icon::Expand, "下一张", false).clicked() {
                        grp.active_idx = (grp.active_idx + 1) % count;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("展开分组").color(Color32::WHITE).size(12.0),
                                )
                                .fill(Color32::from_rgb(37, 99, 235)),
                            )
                            .clicked()
                        {
                            grp.collapsed = false;
                        }
                    });
                });
            });

            panel_resp.response.context_menu(|ui| {
                if ui.button("展开全部贴图").clicked() {
                    grp.collapsed = false;
                    ui.close();
                }
                ui.checkbox(&mut grp.always_on_top, "保持分组置顶");
                if ui.button("解散分组（保留贴图）").clicked() {
                    pending_action = Some(PinAction::DisbandGroup(grp.id));
                    ui.close();
                }
                ui.separator();
                if ui.button("一键关闭全部贴图").clicked() {
                    pending_action = Some(PinAction::CloseGroup(grp.id));
                    ui.close();
                }
            });

            if let Some(outer) = vp_ctx.input(|i| i.viewport().outer_rect) {
                grp.pos = Some([outer.min.x, outer.min.y]);
            }
        });
    }

    pending_action
}

pub fn disable_all_click_through(pins: &mut [PinItem]) {
    for p in pins {
        p.click_through = false;
    }
}
