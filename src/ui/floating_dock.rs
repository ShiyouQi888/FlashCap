use crate::core::config::AppConfig;
use crate::core::state::{AppCommand, CaptureMode};
use crate::ui::icons::{Icon, draw_icon, icon_button, icon_text_button, primary_icon_button};
use crate::ui::theme;
use egui::{Id, Rect, Sense, Vec2, ViewportCommand};
use std::sync::mpsc::Sender;

pub const DOCK_EXPANDED_SIZE: [f32; 2] = [446.0, 48.0];
pub const DOCK_COLLAPSED_SIZE: [f32; 2] = [150.0, 50.0];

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
        return;
    }

    let target_size = if config.ui.dock_collapsed {
        Vec2::from(DOCK_COLLAPSED_SIZE)
    } else {
        Vec2::from(DOCK_EXPANDED_SIZE)
    };
    // 仅在尺寸变化时发送 InnerSize：每帧发送会让 winit 反复 SetWindowPos/InvalidateRgn，
    // 造成整窗持续重绘、闪烁和空转占 CPU。显示/隐藏由 App 层按状态变化统一控制。
    let size_id = Id::unique("flashcap_dock_inner_size");
    let last_size = ctx.data(|d| d.get_temp::<Vec2>(size_id));
    if last_size != Some(target_size) {
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(target_size));
        ctx.data_mut(|d| d.insert_temp(size_id, target_size));
    }

    let alpha = (config.ui.dock_opacity.clamp(0.35, 1.0) * 245.0) as u8;
    let frame = theme::overlay_frame(alpha, theme::palette().dock_border)
        .stroke(egui::Stroke::new(1.2, theme::palette().dock_border))
        .corner_radius(egui::CornerRadius::same(theme::RADIUS_PILL))
        .inner_margin(egui::Margin::symmetric(8, 5));

    egui::CentralPanel::default().frame(frame).show(ui, |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = if config.ui.dock_collapsed { 5.0 } else { 3.0 };

            // 拖拽手柄
            let (grip_rect, grip_resp) =
                ui.allocate_exact_size(Vec2::new(18.0, 30.0), Sense::drag());
            draw_icon(
                ui.painter(),
                Rect::from_center_size(grip_rect.center(), Vec2::splat(18.0)),
                Icon::Grip,
                theme::palette().text_faint,
                1.4,
            );
            let grip_resp = grip_resp.on_hover_text("拖拽移动小窗口");
            if grip_resp.drag_started() {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }

            if config.ui.dock_collapsed {
                if primary_icon_button(ui, Icon::Capture, "快速区域/窗口截图").clicked() {
                    let _ = cmd_tx.send(AppCommand::TriggerCapture(CaptureMode::RegionOrWindow));
                }
                let rec = icon_button(
                    ui,
                    Icon::Record,
                    "屏幕录制：打开选项，选择范围或尺寸后开始",
                    false,
                );
                if rec.clicked() {
                    let _ = cmd_tx.send(AppCommand::StartRecording);
                }
                if rec.secondary_clicked() {
                    let _ = cmd_tx.send(AppCommand::OpenRecordSetup);
                }
                if icon_button(ui, Icon::Expand, "展开 FlashCap 工具条", false).clicked() {
                    config.ui.dock_collapsed = false;
                    let _ = config.save();
                }
            } else {
                if icon_text_button(
                    ui,
                    Icon::Capture,
                    &format!("截图 {}", config.hotkeys.region_capture),
                    true,
                )
                .clicked()
                {
                    let _ = cmd_tx.send(AppCommand::TriggerCapture(CaptureMode::RegionOrWindow));
                }
                if icon_button(
                    ui,
                    Icon::Fullscreen,
                    &format!("全屏截图 ({})", config.hotkeys.fullscreen_capture),
                    false,
                )
                .clicked()
                {
                    let _ = cmd_tx.send(AppCommand::TriggerCapture(CaptureMode::FullScreen));
                }
                if icon_button(
                    ui,
                    Icon::Pin,
                    &format!("钉图：将剪贴板图像置顶 ({})", config.hotkeys.pin_clipboard),
                    false,
                )
                .clicked()
                {
                    let _ = cmd_tx.send(AppCommand::PinFromClipboard);
                }
                if icon_button(ui, Icon::Paste, "从剪贴板粘贴图像并进入编辑", false).clicked()
                {
                    let _ = cmd_tx.send(AppCommand::PasteToEditor);
                }
                let rec = icon_button(
                    ui,
                    Icon::Record,
                    &format!(
                        "屏幕录制 ({})：打开选项，选择范围或尺寸后开始",
                        config.hotkeys.screen_record
                    ),
                    false,
                );
                if rec.clicked() {
                    let _ = cmd_tx.send(AppCommand::StartRecording);
                }
                if rec.secondary_clicked() {
                    let _ = cmd_tx.send(AppCommand::OpenRecordSetup);
                }
                if icon_button(ui, Icon::Folder, "文件管理与回收站", false).clicked() {
                    let _ = cmd_tx.send(AppCommand::OpenFiles);
                }

                let gear_tip = if has_hotkey_conflict {
                    "存在全局快捷键冲突，点击前往设置修复"
                } else {
                    "打开设置中心"
                };
                if icon_button(ui, Icon::Settings, gear_tip, has_hotkey_conflict).clicked() {
                    let _ = cmd_tx.send(AppCommand::OpenSettings);
                }

                ui.separator();

                if icon_button(ui, Icon::Collapse, "折叠小窗口", false).clicked() {
                    config.ui.dock_collapsed = true;
                    let _ = config.save();
                }
                if icon_button(ui, Icon::Close, "隐藏到系统托盘", false).clicked() {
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
