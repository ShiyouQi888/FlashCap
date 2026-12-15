use crate::core::config::AppConfig;
use crate::core::state::{AppCommand, CaptureMode};
use egui::{Color32, CornerRadius, Frame, Margin, Stroke, Vec2, ViewportCommand};
use std::sync::mpsc::Sender;

pub const DOCK_EXPANDED_SIZE: [f32; 2] = [502.0, 44.0];
pub const DOCK_COLLAPSED_SIZE: [f32; 2] = [132.0, 40.0];

pub fn render_floating_dock(
    ui: &mut egui::Ui,
    config: &mut AppConfig,
    dock_visible: &mut bool,
    has_hotkey_conflict: bool,
    status_message: Option<&str>,
    cmd_tx: &Sender<AppCommand>,
) {
    let ctx = ui.ctx().clone();
    if !*dock_visible {
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        return;
    }

    let target_size = if config.ui.dock_collapsed {
        Vec2::from(DOCK_COLLAPSED_SIZE)
    } else {
        Vec2::from(DOCK_EXPANDED_SIZE)
    };
    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(ViewportCommand::InnerSize(target_size));

    let alpha = (config.ui.dock_opacity.clamp(0.35, 1.0) * 245.0) as u8;
    let frame = Frame::NONE
        .fill(Color32::from_rgba_unmultiplied(24, 26, 32, alpha))
        .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(82, 90, 110, 220)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(8, 6));

    egui::CentralPanel::default().frame(frame).show(ui, |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;

            // 拖拽手柄区域
            let drag_lbl = ui
                .add(
                    egui::Label::new(
                        egui::RichText::new("⋮⋮")
                            .color(Color32::from_rgb(130, 140, 160))
                            .size(14.0),
                    )
                    .sense(egui::Sense::drag()),
                )
                .on_hover_text("拖拽移动小窗口");
            if drag_lbl.drag_started() {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }

            if config.ui.dock_collapsed {
                let cap_btn = ui
                    .add(
                        egui::Button::new(egui::RichText::new("⚡").size(15.0))
                            .fill(Color32::from_rgb(37, 99, 235)),
                    )
                    .on_hover_text("快速区域/窗口截图");
                if cap_btn.clicked() {
                    let _ = cmd_tx.send(AppCommand::TriggerCapture(CaptureMode::RegionOrWindow));
                }

                if ui
                    .add(egui::Button::new(egui::RichText::new("🔴").size(14.0)))
                    .on_hover_text("屏幕录制")
                    .clicked()
                {
                    let _ = cmd_tx.send(AppCommand::StartRecording);
                }

                if ui
                    .button("»")
                    .on_hover_text("展开 FlashCap 工具条")
                    .clicked()
                {
                    config.ui.dock_collapsed = false;
                    let _ = config.save();
                }
            } else {
                let cap_btn = ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("⚡ 截图")
                                .color(Color32::WHITE)
                                .size(13.0),
                        )
                        .fill(Color32::from_rgb(37, 99, 235)),
                    )
                    .on_hover_text(format!(
                        "区域/窗口截图 ({})",
                        config.hotkeys.region_capture
                    ));
                if cap_btn.clicked() {
                    let _ = cmd_tx.send(AppCommand::TriggerCapture(CaptureMode::RegionOrWindow));
                }

                if ui
                    .button("全屏")
                    .on_hover_text(format!("全屏截图 ({})", config.hotkeys.fullscreen_capture))
                    .clicked()
                {
                    let _ = cmd_tx.send(AppCommand::TriggerCapture(CaptureMode::FullScreen));
                }

                if ui
                    .button("贴图")
                    .on_hover_text(format!("剪贴板图像置顶 ({})", config.hotkeys.pin_clipboard))
                    .clicked()
                {
                    let _ = cmd_tx.send(AppCommand::PinFromClipboard);
                }

                if ui
                    .button("🔴录制")
                    .on_hover_text(format!("屏幕录制 ({})", config.hotkeys.screen_record))
                    .clicked()
                {
                    let _ = cmd_tx.send(AppCommand::StartRecording);
                }

                if ui
                    .button("历史")
                    .on_hover_text("打开历史记录与回收站")
                    .clicked()
                {
                    let _ = cmd_tx.send(AppCommand::OpenHistory);
                }

                let gear_text = if has_hotkey_conflict {
                    egui::RichText::new("⚙!").color(Color32::from_rgb(251, 191, 36))
                } else {
                    egui::RichText::new("⚙")
                };
                let gear_tip = if has_hotkey_conflict {
                    "存在全局快捷键冲突，点击前往设置修复"
                } else {
                    "打开设置中心"
                };
                if ui.button(gear_text).on_hover_text(gear_tip).clicked() {
                    let _ = cmd_tx.send(AppCommand::OpenSettings);
                }

                if ui
                    .button("«")
                    .on_hover_text("折叠小窗口")
                    .clicked()
                {
                    config.ui.dock_collapsed = true;
                    let _ = config.save();
                }

                if ui
                    .button("×")
                    .on_hover_text("隐藏到系统托盘（可从托盘重新呼出）")
                    .clicked()
                {
                    *dock_visible = false;
                }
            }
        });

        // 记录窗口最新位置
        if let Some(outer) = ui.ctx().input(|i| i.viewport().outer_rect) {
            config.ui.dock_pos = Some([outer.min.x, outer.min.y]);
        }

        if let Some(msg) = status_message {
            let _ = msg;
        }
    });
}
