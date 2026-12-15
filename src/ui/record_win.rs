//! 录制交互界面（v1.2 / F-REC-01）
//! - 录制范围选择面板（取消 / 全屏当前屏 / 全部显示器 / 框选区域 / 窗口）
//! - 3 秒倒计时提示
//! - 录制中悬浮控制条（暂停/继续、结束）

use crate::core::recorder::RecordRegion;
use crate::ui::icons::{
    Icon, danger_icon_text_button, draw_icon, icon_heading, icon_text_button,
};
use crate::ui::theme;
use egui::{
    CornerRadius, Margin, Rect, Sense, Vec2, ViewportBuilder, ViewportId, ViewportCommand,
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
        .with_inner_size([360.0, 250.0])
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
            icon_heading(ui, Icon::Record, "屏幕录制");
            ui.label(
                egui::RichText::new(format!("{format_label} · {fps} fps · 全程本地处理"))
                    .size(12.0)
                    .color(theme::TEXT_DIM),
            );
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new("选择录制范围")
                    .size(12.5)
                    .color(theme::TEXT_DIM),
            );

            if icon_text_button(ui, Icon::Region, "自定义区域 / 窗口", false)
                .on_hover_text("进入框选，可悬停窗口自动识别边界")
                .clicked()
            {
                action = Some(RecordSetupAction::Start(RecordScopeChoice::Selection));
                should_close = true;
            }
            if icon_text_button(ui, Icon::Monitor, "当前屏幕（全屏）", false).clicked() {
                action = Some(RecordSetupAction::Start(RecordScopeChoice::CurrentMonitor));
                should_close = true;
            }
            if icon_text_button(ui, Icon::Monitors, "所有显示器", false).clicked() {
                action = Some(RecordSetupAction::Start(RecordScopeChoice::AllMonitors));
                should_close = true;
            }

            ui.add_space(8.0);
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
        .with_inner_size([260.0, 124.0])
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false);

    let mut cancelled = false;
    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let frame = theme::overlay_frame(244, theme::DANGER)
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(18, 10));
        egui::CentralPanel::default().frame(frame).show(vp_ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    draw_icon(
                        ui.painter(),
                        Rect::from_center_size(r.center(), Vec2::splat(18.0)),
                        Icon::Record,
                        theme::DANGER,
                        1.8,
                    );
                    ui.label(
                        egui::RichText::new(format!("{} 秒后开始录制", secs_left.ceil() as i32))
                            .size(16.0)
                            .color(theme::TEXT),
                    );
                });
                ui.add_space(6.0);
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
    let bar_w = 440.0_f32;
    let bar_h = 50.0_f32;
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
        let frame = theme::overlay_frame(244, theme::DANGER)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(10, 6));
        egui::CentralPanel::default().frame(frame).show(vp_ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(r.center(), Vec2::splat(18.0)),
                    if paused { Icon::Pause } else { Icon::Record },
                    if paused { theme::WARNING } else { theme::DANGER },
                    1.8,
                );
                ui.label(
                    egui::RichText::new(format!(
                        "{} · {:.0}s · {}帧 · .{}",
                        if paused { "已暂停" } else { "录制中" },
                        elapsed_secs,
                        frames,
                        format_ext
                    ))
                    .size(12.0)
                    .color(theme::TEXT),
                );
                if icon_text_button(
                    ui,
                    if paused { Icon::Play } else { Icon::Pause },
                    if paused { "继续" } else { "暂停" },
                    false,
                )
                .clicked()
                {
                    action = Some(RecordControlAction::TogglePause);
                }
                if danger_icon_text_button(ui, Icon::Stop, "结束").clicked() {
                    action = Some(RecordControlAction::Stop);
                }
            });
        });
    });
    action
}
