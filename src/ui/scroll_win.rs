use crate::core::annotation::PixelRect;
use crate::core::scroll_stitch::{MAX_SCROLL_STITCH_HEIGHT, ScrollStitcher, StitchPushResult};
use crate::platform::windows_util::{capture_screen_region_rgba, send_mouse_wheel_at};
use crate::ui::icons::{Icon, draw_icon, icon_button, icon_text_button};
use crate::ui::theme;
use egui::{
    Color32, ColorImage, CornerRadius, Margin, Rect, ScrollArea, Sense, TextureHandle,
    TextureOptions, Vec2, ViewportBuilder, ViewportId,
};
use image::RgbaImage;
use std::time::{Duration, Instant};

pub enum ScrollPhase {
    Capturing {
        /// 目标滚动区域的虚拟屏幕物理坐标
        phys_x: i32,
        phys_y: i32,
        phys_w: u32,
        phys_h: u32,
        paused: bool,
        stitcher: ScrollStitcher,
        next_step_at: Instant,
        no_change_streak: u32,
        status_note: String,
        /// 为本帧注入的滚轮格数，供拼接器按 px_per_notch 推算滚动量
        last_notches: u32,
    },
    Calibrating {
        stitcher: ScrollStitcher,
        selected_seam: usize,
        seam_offset: i32,
        preview_img: RgbaImage,
        preview_tex: Option<TextureHandle>,
        status_note: String,
    },
}

pub struct ScrollCaptureSession {
    pub phase: ScrollPhase,
}

impl ScrollCaptureSession {
    pub fn start_new(virtual_origin: PixelRect, local_sel: PixelRect) -> Self {
        let phys_x = (virtual_origin.x + local_sel.x).round() as i32;
        let phys_y = (virtual_origin.y + local_sel.y).round() as i32;
        let phys_w = (local_sel.w.round() as u32).max(32);
        let phys_h = (local_sel.h.round() as u32).max(32);

        Self {
            phase: ScrollPhase::Capturing {
                phys_x,
                phys_y,
                phys_w,
                phys_h,
                paused: false,
                stitcher: ScrollStitcher::new(),
                // 延迟 160ms 启动首帧抓屏，确保原全屏遮罩完全消失
                next_step_at: Instant::now() + Duration::from_millis(160),
                no_change_streak: 0,
                status_note: "正在初始化滚动长截图...".to_string(),
                last_notches: 0,
            },
        }
    }
}

pub enum ScrollAction {
    Cancel,
    FinishToEditor(RgbaImage),
    FinishCopy(RgbaImage),
}

/// 依选区高度换算每步滚轮量：目标每步滚动约 1/3 选区高度，
/// 保证相邻帧有足够重叠供匹配。按「一格滚轮 ≈ 100 物理像素」估算，限 1~6 格。
fn wheel_notches(phys_h: u32) -> u32 {
    let _ = phys_h;
    // 固定 1 格/步：滚动量小且稳定（约 100px），保证相邻帧充足重叠，
    // 让基于滚轮量的拼接预测可靠，避免快速滚动导致的错位长图。
    1
}

fn wheel_delta(phys_h: u32) -> i32 {
    -(120 * wheel_notches(phys_h) as i32)
}

pub fn step_scroll_capture_logic(ctx: &egui::Context, session: &mut ScrollCaptureSession) {
    let ScrollPhase::Capturing {
        phys_x,
        phys_y,
        phys_w,
        phys_h,
        paused,
        stitcher,
        next_step_at,
        no_change_streak,
        status_note,
        last_notches,
    } = &mut session.phase
    else {
        return;
    };

    if *paused {
        return;
    }

    let now = Instant::now();
    if now < *next_step_at {
        ctx.request_repaint_after(*next_step_at - now);
        return;
    }

    // 捕获当前区域画面
    match capture_screen_region_rgba(*phys_x, *phys_y, *phys_w, *phys_h) {
        Ok(frame) => {
            let push_res = stitcher.push_frame_with_hint(frame, Some(*last_notches), None);
            match push_res {
                StitchPushResult::Appended => {
                    *no_change_streak = 0;
                    *status_note = format!(
                        "已采集 {} 帧 · 高度 {} px",
                        stitcher.frame_count(),
                        stitcher.total_height
                    );
                    // 向下注入鼠标滚轮事件，等待目标窗口滚动并重绘
                    let cx = *phys_x + (*phys_w as i32 / 2);
                    let cy = *phys_y + (*phys_h as i32 / 2);
                    *last_notches = wheel_notches(*phys_h);
                    let wheel = wheel_delta(*phys_h);
                    send_mouse_wheel_at(cx, cy, wheel);
                    *next_step_at = Instant::now() + Duration::from_millis(280);
                    ctx.request_repaint_after(Duration::from_millis(285));
                }
                StitchPushResult::NoChange => {
                    *no_change_streak += 1;
                    if *no_change_streak >= 2 {
                        let note = if stitcher.frame_count() <= 1 {
                            "未检测到可滚动内容，已停止".to_string()
                        } else {
                            "已滚动到底部，自动完成拼接".to_string()
                        };
                        transition_to_calibrating(session, note);
                        return;
                    }
                    *status_note = "未检测到变化，再次尝试滚动...".to_string();
                    let cx = *phys_x + (*phys_w as i32 / 2);
                    let cy = *phys_y + (*phys_h as i32 / 2);
                    *last_notches = wheel_notches(*phys_h);
                    send_mouse_wheel_at(cx, cy, wheel_delta(*phys_h));
                    *next_step_at = Instant::now() + Duration::from_millis(320);
                    ctx.request_repaint_after(Duration::from_millis(325));
                }
                StitchPushResult::MaxHeightReached => {
                    transition_to_calibrating(
                        session,
                        format!("已达到单图高度上限 {} px", MAX_SCROLL_STITCH_HEIGHT),
                    );
                }
                StitchPushResult::UnreliableMatch => {
                    // 连续两次无法可靠对齐则停止，保留已拼好的部分并提示放慢滚动。
                    *no_change_streak += 1;
                    if *no_change_streak >= 2 {
                        transition_to_calibrating(
                            session,
                            "画面滚动过快无法对齐，已保留已采集部分（可放慢滚动重试）".to_string(),
                        );
                    } else {
                        *status_note = "画面变化过快，正在重新对齐...".to_string();
                        *next_step_at = Instant::now() + Duration::from_millis(200);
                        ctx.request_repaint_after(Duration::from_millis(205));
                    }
                }
            }
        }
        Err(e) => {
            *paused = true;
            *status_note = format!("采集出错已暂停: {e}");
        }
    }
}

fn transition_to_calibrating(session: &mut ScrollCaptureSession, note: String) {
    let old = std::mem::replace(
        &mut session.phase,
        ScrollPhase::Calibrating {
            stitcher: ScrollStitcher::new(),
            selected_seam: 0,
            seam_offset: 0,
            preview_img: RgbaImage::new(1, 1),
            preview_tex: None,
            status_note: String::new(),
        },
    );
    if let ScrollPhase::Capturing { stitcher, .. } = old {
        let preview_img = stitcher
            .current_image()
            .cloned()
            .unwrap_or_else(|| RgbaImage::new(1, 1));
        session.phase = ScrollPhase::Calibrating {
            stitcher,
            selected_seam: 0,
            seam_offset: 0,
            preview_img,
            preview_tex: None,
            status_note: note,
        };
    }
}

pub fn render_scroll_capture_ui(
    ctx: &egui::Context,
    session: &mut ScrollCaptureSession,
) -> Option<ScrollAction> {
    let mut action: Option<ScrollAction> = None;

    match &mut session.phase {
        ScrollPhase::Capturing {
            phys_x,
            phys_y,
            phys_w,
            paused,
            stitcher,
            status_note,
            ..
        } => {
            let ppp = ctx.pixels_per_point().max(1.0);
            let bar_w = 390.0_f32;
            let bar_h = 56.0_f32;
            // 放置在滚动选区外部上方（避免遮挡截图区域）
            let pos_x = (*phys_x as f32 / ppp).max(8.0);
            let pos_y = ((*phys_y as f32 / ppp) - bar_h - 10.0).max(8.0);
            let _ = phys_w;

            let vp_id = ViewportId::from_hash_of("flashcap_scroll_bar");
            let builder = ViewportBuilder::default()
                .with_title("FlashCap 滚动长截图")
                .with_decorations(false)
                .with_transparent(true)
                .with_always_on_top()
                .with_taskbar(false)
                .with_position([pos_x, pos_y])
                .with_inner_size([bar_w, bar_h]);

            let mut finish_now = false;
            ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
                let frame = theme::overlay_frame(244, theme::palette().accent_border)
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(10, 6));

                egui::CentralPanel::default()
                    .frame(frame)
                    .show(vp_ui, |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                            draw_icon(
                                ui.painter(),
                                Rect::from_center_size(r.center(), Vec2::splat(18.0)),
                                if *paused { Icon::Pause } else { Icon::Scroll },
                                if *paused {
                                    theme::palette().warning
                                } else {
                                    theme::palette().accent_hover
                                },
                                1.8,
                            );
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} ({}帧/{}px)",
                                    status_note,
                                    stitcher.frame_count(),
                                    stitcher.total_height
                                ))
                                .size(12.0)
                                .color(theme::palette().text),
                            );

                            if icon_text_button(
                                ui,
                                if *paused { Icon::Play } else { Icon::Pause },
                                if *paused { "继续" } else { "暂停" },
                                false,
                            )
                            .clicked()
                            {
                                *paused = !*paused;
                            }
                            if icon_text_button(ui, Icon::Check, "完成", true).clicked() {
                                finish_now = true;
                            }
                            if icon_button(ui, Icon::Close, "取消滚动截图", false).clicked() {
                                action = Some(ScrollAction::Cancel);
                            }
                        });
                    });
            });

            if finish_now {
                transition_to_calibrating(session, "已手动结束滚动采集".to_string());
            }
        }
        ScrollPhase::Calibrating {
            stitcher,
            selected_seam,
            seam_offset,
            preview_img,
            preview_tex,
            status_note,
        } => {
            let vp_id = ViewportId::from_hash_of("flashcap_scroll_preview");
            let builder = ViewportBuilder::default()
                .with_title("FlashCap 滚动长截图预览与接缝校准")
                .with_inner_size([660.0, 620.0])
                .with_min_inner_size([520.0, 440.0])
                .with_always_on_top()
                .with_resizable(true);

            ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
                let vp_ctx = vp_ui.ctx().clone();
                if vp_ctx.input(|i| i.viewport().close_requested()) {
                    action = Some(ScrollAction::Cancel);
                    return;
                }

                egui::CentralPanel::default().show(vp_ui, |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                        draw_icon(
                            ui.painter(),
                            Rect::from_center_size(r.center(), Vec2::splat(20.0)),
                            Icon::Scroll,
                            theme::palette().accent_hover,
                            2.0,
                        );
                        ui.label(
                            egui::RichText::new("长截图拼接结果")
                                .size(18.0)
                                .strong()
                                .color(theme::palette().text),
                        );
                        ui.separator();
                        ui.label(format!(
                            "{} × {} px · 共 {} 帧",
                            preview_img.width(),
                            preview_img.height(),
                            stitcher.frame_count()
                        ));
                        if stitcher.has_low_confidence_seams() {
                            ui.label(
                                egui::RichText::new("存在低置信度接缝，可选择接缝微调")
                                    .color(Color32::from_rgb(251, 191, 36)),
                            );
                        }
                    });
                    ui.label(
                        egui::RichText::new(status_note.as_str())
                            .size(12.0)
                            .color(Color32::GRAY),
                    );

                    // 接缝微调控制条
                    if !stitcher.seams().is_empty() {
                        ui.horizontal(|ui| {
                            ui.label("接缝选择:");
                            let seams = stitcher.seams();
                            *selected_seam = (*selected_seam).min(seams.len() - 1);
                            egui::ComboBox::from_id_salt("seam_combo")
                                .selected_text(format!(
                                    "接缝 #{} (y={}px{})",
                                    *selected_seam + 1,
                                    seams[*selected_seam].y_pos,
                                    if seams[*selected_seam].low_confidence {
                                        "（低置信）"
                                    } else {
                                        ""
                                    }
                                ))
                                .show_ui(ui, |ui| {
                                    for (idx, s) in seams.iter().enumerate() {
                                        let tag = if s.low_confidence {
                                            "（低置信）"
                                        } else {
                                            ""
                                        };
                                        if ui
                                            .selectable_label(
                                                *selected_seam == idx,
                                                format!(
                                                    "接缝 #{} (y={}px, mae={:.1}){tag}",
                                                    idx + 1,
                                                    s.y_pos,
                                                    s.mae
                                                ),
                                            )
                                            .clicked()
                                        {
                                            *selected_seam = idx;
                                        }
                                    }
                                });

                            ui.label("接缝重叠裁剪(px):");
                            let mut off = *seam_offset;
                            if ui.add(egui::Slider::new(&mut off, -120..=0)).changed() {
                                *seam_offset = off;
                                if let Some(rebuilt) =
                                    stitcher.rebuild_with_seam_offset(*selected_seam, *seam_offset)
                                {
                                    *preview_img = rebuilt;
                                    *preview_tex = None;
                                }
                            }
                        });
                    }

                    ui.separator();

                    let avail_h = (ui.available_height() - 48.0).max(200.0);
                    ScrollArea::both().max_height(avail_h).show(ui, |ui| {
                        let tex = preview_tex.get_or_insert_with(|| {
                            let size =
                                [preview_img.width() as usize, preview_img.height() as usize];
                            let ci = ColorImage::from_rgba_unmultiplied(size, preview_img.as_raw());
                            vp_ctx.load_texture("scroll_stitch_tex", ci, TextureOptions::LINEAR)
                        });
                        let max_w = ui.available_width().max(260.0);
                        let scale = (max_w / preview_img.width().max(1) as f32).min(1.0);
                        let sz = Vec2::new(
                            preview_img.width() as f32 * scale,
                            preview_img.height() as f32 * scale,
                        );
                        ui.image((tex.id(), sz));
                    });

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if icon_text_button(ui, Icon::Edit, "进入标注 / 导出", true).clicked()
                        {
                            action = Some(ScrollAction::FinishToEditor(preview_img.clone()));
                        }
                        if icon_text_button(ui, Icon::Copy, "直接复制到剪贴板", false).clicked()
                        {
                            action = Some(ScrollAction::FinishCopy(preview_img.clone()));
                        }
                        if ui.button("取消").clicked() {
                            action = Some(ScrollAction::Cancel);
                        }
                    });
                });
            });
        }
    }

    action
}
