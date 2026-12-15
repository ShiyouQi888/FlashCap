//! 录制交互界面（v1.2 / F-REC-01）
//! - 录制范围选择面板（取消 / 全屏当前屏 / 全部显示器 / 框选区域 / 窗口）
//! - 3 秒倒计时提示
//! - 录制中悬浮控制条（暂停/继续、结束）

use crate::core::recorder::RecordRegion;
use egui::{
    Color32, CornerRadius, Frame, Margin, Stroke, ViewportBuilder, ViewportId, ViewportCommand,
};

/// 用户选择的录制范围来源
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordScopeChoice {
    /// 使用当前捕获会话的选区（框选/悬停窗口确认后）
    Selection,
    /// 光标所在显示器全屏
    CurrentMonitor,
    /// 所有显示器拼接的虚拟桌面
    AllMonitors,
}

pub enum RecordSetupAction {
    /// 用户从工具条直接发起某类录制
    Start(RecordScopeChoice),
    Cancel,
}

/// 录制启动前的范围选择面板（独立小窗）。
/// 返回 Some(action) 表示用户已做出决定。
pub fn render_record_setup(
    ctx: &egui::Context,
    open: &mut bool,
    fps: u32,
    format_label: &str,
) -> Option<RecordSetupAction> {
    if !*open {
        return None;
    }

    let vp_id = ViewportId::from_hash_of("flashcap_record_setup");
    let builder = ViewportBuilder::default()
        .with_title("FlashCap 屏幕录制")
        .with_inner_size([360.0, 232.0])
        .with_resizable(false)
        .with_always_on_top();

    let mut action = None;
    let mut should_close = false;

    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let vp_ctx = vp_ui.ctx().clone();
        if vp_ctx.input(|i| i.viewport().close_requested()) {
            should_close = true;
            return;
        }

        egui::CentralPanel::default().show(vp_ui, |ui| {
            ui.heading("🔴 屏幕录制");
            ui.label(
                egui::RichText::new(format!("{format_label} · {fps} fps · 全程本地处理"))
                    .size(12.0)
                    .color(Color32::from_rgb(150, 160, 180)),
            );
            ui.add_space(8.0);
            ui.label("选择录制范围：");

            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new("▣  自定义区域 / 窗口").size(13.0),
                    )
                    .min_size(egui::vec2(200.0, 30.0)),
                )
                .on_hover_text("进入框选，可悬停窗口自动识别边界")
                .clicked()
            {
                action = Some(RecordSetupAction::Start(RecordScopeChoice::Selection));
                should_close = true;
            }
            if ui
                .add(
                    egui::Button::new(egui::RichText::new("▢  当前屏幕（全屏）").size(13.0))
                        .min_size(egui::vec2(200.0, 30.0)),
                )
                .clicked()
            {
                action = Some(RecordSetupAction::Start(RecordScopeChoice::CurrentMonitor));
                should_close = true;
            }
            if ui
                .add(
                    egui::Button::new(egui::RichText::new("⊞  所有显示器").size(13.0))
                        .min_size(egui::vec2(200.0, 30.0)),
                )
                .clicked()
            {
                action = Some(RecordSetupAction::Start(RecordScopeChoice::AllMonitors));
                should_close = true;
            }

            ui.add_space(6.0);
            if ui.button("取消").clicked() {
                action = Some(RecordSetupAction::Cancel);
                should_close = true;
            }
        });
    });

    if should_close {
        *open = false;
    }
    action
}

/// 3 秒倒计时浮层（独立小窗，用户可点击取消）。返回 true 表示取消录制。
pub fn render_record_countdown(ctx: &egui::Context, secs_left: f32) -> bool {
    let vp_id = ViewportId::from_hash_of("flashcap_record_countdown");
    let builder = ViewportBuilder::default()
        .with_title("FlashCap 录制倒计时")
        .with_inner_size([260.0, 120.0])
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false);

    let mut cancelled = false;
    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let frame = Frame::NONE
            .fill(Color32::from_rgba_unmultiplied(24, 26, 33, 244))
            .stroke(Stroke::new(1.5, Color32::from_rgb(239, 68, 68)))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(18, 10));
        egui::CentralPanel::default().frame(frame).show(vp_ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(format!("{} 秒后开始录制", secs_left.ceil() as i32))
                        .size(16.0)
                        .color(Color32::WHITE),
                );
                ui.add_space(4.0);
                if ui.button("取消").clicked() {
                    cancelled = true;
                }
            });
        });
    });
    cancelled
}

pub enum RecordControlAction {
    TogglePause,
    Stop,
}

/// 录制中悬浮控制条。显示在录制区域上方，支持暂停/继续与结束。
pub fn render_record_control_bar(
    ctx: &egui::Context,
    region: RecordRegion,
    paused: bool,
    frames: u64,
    elapsed_secs: f32,
    format_ext: &str,
) -> Option<RecordControlAction> {
    let vp_id = ViewportId::from_hash_of("flashcap_record_bar");
    let ppp = ctx.pixels_per_point().max(1.0);
    let bar_w = 430.0_f32;
    let bar_h = 52.0_f32;
    let pos_x = (region.x as f32 / ppp + region.width as f32 / ppp / 2.0 - bar_w / 2.0).max(8.0);
    let pos_y = ((region.y as f32 / ppp) - bar_h - 10.0).max(8.0);

    let builder = ViewportBuilder::default()
        .with_title("FlashCap 录制控制")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_position([pos_x, pos_y])
        .with_inner_size([bar_w, bar_h]);

    let mut action = None;
    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        vp_ui.ctx().send_viewport_cmd(ViewportCommand::Visible(true));
        let frame = Frame::NONE
            .fill(Color32::from_rgba_unmultiplied(24, 26, 33, 244))
            .stroke(Stroke::new(1.0, Color32::from_rgb(239, 68, 68)))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(10, 6));
        egui::CentralPanel::default().frame(frame).show(vp_ui, |ui| {
            ui.horizontal_centered(|ui| {
                let dot = if paused { "⏸" } else { "🔴" };
                ui.label(
                    egui::RichText::new(format!(
                        "{dot} {} · {:.0}s · {}帧 · .{}",
                        if paused { "已暂停" } else { "录制中" },
                        elapsed_secs,
                        frames,
                        format_ext
                    ))
                    .size(12.0)
                    .color(Color32::WHITE),
                );
                if ui.button(if paused { "继续" } else { "暂停" }).clicked() {
                    action = Some(RecordControlAction::TogglePause);
                }
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("结束").color(Color32::WHITE),
                        )
                        .fill(Color32::from_rgb(220, 38, 38)),
                    )
                    .clicked()
                {
                    action = Some(RecordControlAction::Stop);
                }
            });
        });
    });
    action
}
