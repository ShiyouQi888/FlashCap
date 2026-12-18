//! 设置中心「屏幕录制」页
//!
//! 自包含的录屏配置页面：当前配置摘要、输出格式（MP4 / GIF 双卡片）、帧率与时长
//! （各自保留上限 + 常用预设 + GIF 20 fps 收敛提示）、保存位置（截断路径 + 文件管理入口
//! 与目录选择）以及录制流程 / 音频采集开关。
//!
//! 约定：`render_record_page` 在配置发生变化时返回 `true`，由设置中心统一落盘。
//! 本页不提供「立即开始录制」入口，录制仍由托盘 / 热键 / 悬浮条触发，避免设置窗口被录入画面。

use std::sync::mpsc::Sender;

use crate::core::config::{AppConfig, RecordFormat};
use crate::core::state::AppCommand;
use crate::ui::icons::{Icon, draw_icon, icon_text_button_sized};
use crate::ui::theme;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Label, Margin, Pos2, Rect, Response,
    RichText, Sense, Stroke, Ui, Vec2,
};

// ───────────────────────── 页面入口 ─────────────────────────

/// 渲染「屏幕录制」设置页；返回 true 表示配置有改动（设置中心负责保存）。
pub fn render_record_page(
    ui: &mut egui::Ui,
    config: &mut AppConfig,
    cmd_tx: &Sender<AppCommand>,
) -> bool {
    // 用页面关心的字段做前后快照，任何控件改动都会体现在返回值里，避免漏置 changed。
    let before = RecordPageSnapshot::capture(config);

    summary_card(ui, config);
    format_card(ui, config);
    audio_card(ui, config);
    params_card(ui, config);
    output_card(ui, config, cmd_tx);
    callout(
        ui,
        Icon::Shield,
        "音频来源由你控制",
        "系统声音通过 WASAPI 回环采集，麦克风使用 Windows 默认输入设备；麦克风默认关闭。录制全程在本机处理，不上传数据。音轨仅支持 MP4，GIF 始终为无声动图。",
        theme::palette().success,
    );

    before != RecordPageSnapshot::capture(config)
}

#[derive(PartialEq, Eq)]
struct RecordPageSnapshot {
    format: RecordFormat,
    fps: u32,
    max_duration_secs: u32,
    gif_max_duration_secs: u32,
    capture_system_audio: bool,
    capture_microphone: bool,
    save_dir: std::path::PathBuf,
}

impl RecordPageSnapshot {
    fn capture(config: &AppConfig) -> Self {
        Self {
            format: config.record.format,
            fps: config.record.fps,
            max_duration_secs: config.record.max_duration_secs,
            gif_max_duration_secs: config.record.gif_max_duration_secs,
            capture_system_audio: config.record.capture_system_audio,
            capture_microphone: config.record.capture_microphone,
            save_dir: config.save.default_dir.clone(),
        }
    }
}

fn audio_card(ui: &mut Ui, config: &mut AppConfig) {
    let gif = config.record.format == RecordFormat::Gif;
    card(
        ui,
        Icon::Volume,
        "音频来源",
        "系统声音和麦克风可独立开关；音频会与画面合并为 MP4 文件。",
        |ui| {
            if gif {
                inline_note(
                    ui,
                    Icon::Info,
                    "当前格式为 GIF，音频开关只对 MP4 生效；切换格式后会保留此设置。",
                    theme::palette().text_muted,
                );
                ui.add_space(4.0);
            }
            crate::ui::settings_win::toggle_row(
                ui,
                "系统声音",
                "采集当前默认播放设备的声音，使用 Windows WASAPI 回环接口",
                &mut config.record.capture_system_audio,
            );
            crate::ui::settings_win::toggle_row(
                ui,
                "麦克风",
                "采集 Windows 默认输入设备；若无法启动，请检查麦克风隐私权限",
                &mut config.record.capture_microphone,
            );
        },
    );
}

// ───────────────────────── 摘要卡 ─────────────────────────

fn summary_card(ui: &mut Ui, config: &AppConfig) {
    let format = config.record.format;
    let gif = format == RecordFormat::Gif;
    let raw_fps = config.record.fps;
    let effective_fps = if gif { raw_fps.min(20) } else { raw_fps };
    let max_secs = if gif {
        config.record.gif_max_duration_secs
    } else {
        config.record.max_duration_secs
    };

    let format_short = if gif { "GIF" } else { "MP4" };
    let format_sub = if gif { "GIF 动图" } else { "H.264 视频" };
    let fps_value = format!("{effective_fps} fps");
    let fps_sub = if gif {
        if raw_fps > 20 {
            "GIF 上限 20"
        } else {
            "实际生效"
        }
    } else {
        "实际生效"
    };
    let fps_tone = if gif && raw_fps > 20 {
        theme::palette().warning
    } else {
        theme::palette().text_dim
    };
    let duration_value = duration_text(max_secs);
    let ext_value = format!(".{}", format.extension());

    card(
        ui,
        Icon::Record,
        "当前录制配置",
        "以下参数将在下一次开始录制时生效；修改会即时保存",
        |ui| {
            let tiles = [
                (
                    "录制格式",
                    format_short,
                    format_sub,
                    theme::palette().text_dim,
                ),
                ("帧率", fps_value.as_str(), fps_sub, fps_tone),
                (
                    "时长上限",
                    duration_value.as_str(),
                    "到点自动结束",
                    theme::palette().text_dim,
                ),
                (
                    "输出",
                    ext_value.as_str(),
                    "自动加入文件管理",
                    theme::palette().success,
                ),
            ];
            stat_tiles(ui, &tiles);
            ui.add_space(10.0);
            hrule(ui, theme::palette().border_soft);
            ui.add_space(8.0);
            flow_row(ui, &config.hotkeys.screen_record);
        },
    );
}

/// 四格配置摘要：小标题 + 大号值 + 辅助说明。
fn stat_tiles(ui: &mut Ui, tiles: &[(&str, &str, &str, Color32)]) {
    let count = tiles.len().max(1);
    let gap = theme::SPACE_4 * 2.0;
    let avail = ui.available_width();
    let tile_w = ((avail - gap * (count as f32 - 1.0)) / count as f32).max(80.0);
    let tile_h = 66.0_f32;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(gap, 0.0);
        for (label, value, sub, tone) in tiles {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(tile_w, tile_h), Sense::hover());
            let p = ui.painter();
            p.rect_filled(
                rect,
                CornerRadius::same(theme::RADIUS_CONTROL),
                theme::palette().bg_inset,
            );
            p.rect_stroke(
                rect,
                CornerRadius::same(theme::RADIUS_CONTROL),
                Stroke::new(1.0, theme::palette().border_soft),
                egui::StrokeKind::Inside,
            );
            let x = rect.min.x + 10.0;
            p.text(
                Pos2::new(x, rect.min.y + 9.0),
                Align2::LEFT_TOP,
                *label,
                FontId::proportional(10.2),
                theme::palette().text_muted,
            );
            p.text(
                Pos2::new(x, rect.min.y + 24.0),
                Align2::LEFT_TOP,
                *value,
                FontId::proportional(17.5),
                theme::palette().text,
            );
            p.text(
                Pos2::new(x, rect.min.y + 47.0),
                Align2::LEFT_TOP,
                *sub,
                FontId::proportional(10.0),
                *tone,
            );
        }
    });
}

/// 录制流程一行提示（含当前热键）。
fn flow_row(ui: &mut Ui, hotkey: &str) {
    let hotkey = hotkey.trim();
    let text = if hotkey.is_empty() {
        "从托盘或悬浮条打开选项 → 选择范围或尺寸 → 3 秒倒计时 → 录制中可暂停 / 结束 → 自动保存并加入「文件管理」"
            .to_string()
    } else {
        format!(
            "按 {hotkey} 或从托盘打开选项 → 选择范围或尺寸 → 3 秒倒计时 → 录制中可暂停 / 结束 → 自动保存并加入「文件管理」"
        )
    };
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
        draw_icon(
            ui.painter(),
            Rect::from_center_size(r.center(), Vec2::splat(13.0)),
            Icon::Info,
            theme::palette().accent_hover,
            1.5,
        );
        ui.add(
            Label::new(
                RichText::new(text)
                    .size(11.3)
                    .color(theme::palette().text_dim),
            )
            .wrap()
            .selectable(false),
        );
    });
}

// ───────────────────────── 输出格式 ─────────────────────────

fn format_card(ui: &mut Ui, config: &mut AppConfig) {
    let current = config.record.format;
    let mp4_meta = format!(
        "时长上限 {} · 推荐",
        duration_text(config.record.max_duration_secs)
    );
    let gif_meta = format!(
        "时长上限 {} · 短动图",
        duration_text(config.record.gif_max_duration_secs)
    );

    card(
        ui,
        Icon::Play,
        "输出格式",
        "MP4 适合较长视频；GIF 适合短动图。两种格式各自保留时长上限，切换后分别调整。",
        |ui| {
            let avail = ui.available_width();
            let gap = 10.0_f32;
            let card_w = ((avail - gap) * 0.5).max(140.0);
            let mut picked: Option<RecordFormat> = None;

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(gap, 0.0);
                if format_option_card(
                    ui,
                    "mp4",
                    card_w,
                    Icon::Play,
                    "MP4 视频",
                    "H.264 编码 · 清晰省空间",
                    &mp4_meta,
                    current == RecordFormat::Mp4,
                    "切换为 MP4 视频（H.264）：适合较长录制，体积更小",
                )
                .clicked()
                {
                    picked = Some(RecordFormat::Mp4);
                }
                if format_option_card(
                    ui,
                    "gif",
                    card_w,
                    Icon::Image,
                    "GIF 动图",
                    "无需播放器 · 适合短片段",
                    &gif_meta,
                    current == RecordFormat::Gif,
                    "切换为 GIF 动图：无需播放器即可查看，适合短片段分享",
                )
                .clicked()
                {
                    picked = Some(RecordFormat::Gif);
                }
            });

            if let Some(fmt) = picked {
                config.record.format = fmt;
            }
        },
    );
}

/// 单张格式卡片（单选样式：左侧图标 + 标题/说明/上限，右上角单选圆点）。
#[allow(clippy::too_many_arguments)]
fn format_option_card(
    ui: &mut Ui,
    key: &'static str,
    width: f32,
    icon: Icon,
    title: &str,
    desc: &str,
    meta: &str,
    selected: bool,
    tooltip: &str,
) -> Response {
    let (_, rect) = ui.allocate_space(Vec2::new(width, 78.0));
    let id = ui.make_persistent_id(("flashcap_record_format", key));
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let focused = resp.has_focus();

    {
        let p = ui.painter();
        let fill = if selected {
            blend(
                theme::palette().bg_surface,
                theme::palette().accent,
                if hovered { 0.20 } else { 0.14 },
            )
        } else if pressed {
            theme::palette().bg_pressed
        } else if hovered {
            theme::palette().bg_surface_hover
        } else {
            theme::palette().bg_inset
        };
        p.rect_filled(rect, CornerRadius::same(theme::RADIUS_CARD), fill);
        let border = if selected {
            if hovered {
                theme::palette().accent_hover
            } else {
                theme::palette().accent_border
            }
        } else if hovered || focused {
            theme::palette().border
        } else {
            theme::palette().border_soft
        };
        p.rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS_CARD),
            Stroke::new(if selected { 1.5 } else { 1.0 }, border),
            egui::StrokeKind::Inside,
        );
        if focused {
            p.rect_stroke(
                rect.shrink(1.5),
                CornerRadius::same(theme::RADIUS_CARD),
                Stroke::new(2.0, theme::palette().accent_focus),
                egui::StrokeKind::Inside,
            );
        }

        // 图标徽标
        let badge = Rect::from_min_size(
            Pos2::new(rect.min.x + 12.0, rect.min.y + 12.0),
            Vec2::splat(32.0),
        );
        p.rect_filled(
            badge,
            CornerRadius::same(theme::RADIUS_CONTROL),
            blend(
                fill,
                theme::palette().accent,
                if selected {
                    0.26
                } else if hovered {
                    0.16
                } else {
                    0.10
                },
            ),
        );
        draw_icon(
            p,
            Rect::from_center_size(badge.center(), Vec2::splat(18.0)),
            icon,
            if selected {
                theme::palette().accent_hover
            } else if hovered {
                theme::palette().text
            } else {
                theme::palette().text_dim
            },
            1.8,
        );

        // 标题 / 说明 / 上限
        let text_x = rect.min.x + 54.0;
        p.text(
            Pos2::new(text_x, rect.min.y + 12.0),
            Align2::LEFT_TOP,
            title,
            FontId::proportional(13.4),
            theme::palette().text,
        );
        p.text(
            Pos2::new(text_x, rect.min.y + 32.0),
            Align2::LEFT_TOP,
            desc,
            FontId::proportional(11.2),
            theme::palette().text_dim,
        );
        p.text(
            Pos2::new(text_x, rect.min.y + 51.0),
            Align2::LEFT_TOP,
            meta,
            FontId::proportional(10.4),
            if selected {
                theme::palette().accent_hover
            } else {
                theme::palette().text_muted
            },
        );

        // 单选圆点 / 勾选
        let c = Pos2::new(rect.max.x - 20.0, rect.min.y + 21.0);
        if selected {
            p.circle_filled(c, 8.0, theme::palette().accent);
            draw_icon(
                p,
                Rect::from_center_size(c, Vec2::splat(11.0)),
                Icon::Check,
                Color32::WHITE,
                2.0,
            );
        } else {
            p.circle_filled(c, 7.5, theme::palette().bg_inset);
            p.circle_stroke(
                c,
                7.0,
                Stroke::new(
                    1.2,
                    if hovered {
                        theme::palette().border
                    } else {
                        theme::palette().border_soft
                    },
                ),
            );
        }
    }

    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip)
}

// ───────────────────────── 帧率与时长 ─────────────────────────

fn params_card(ui: &mut Ui, config: &mut AppConfig) {
    let gif = config.record.format == RecordFormat::Gif;

    card(
        ui,
        Icon::Sliders,
        "帧率与时长",
        "帧率越高越流畅、文件越大；到达时长上限会自动结束并保存",
        |ui| {
            // 帧率：滑杆 + 常用预设；GIF 超过 20 fps 时提示实际生效值
            setting_row(
                ui,
                "帧率",
                "5 – 30 fps；GIF 上限 20 fps",
                |ui, control_w| {
                    let mut fps = config.record.fps.clamp(5, 30) as i32;
                    ui.spacing_mut().slider_width = (control_w - 92.0).clamp(150.0, 326.0);
                    if ui
                        .add(
                            egui::Slider::new(&mut fps, 5..=30)
                                .suffix(" fps")
                                .step_by(1.0)
                                .trailing_fill(true),
                        )
                        .changed()
                    {
                        config.record.fps = fps as u32;
                    }
                    if gif && config.record.fps > 20 {
                        ui.add_space(5.0);
                        inline_note(
                            ui,
                            Icon::Warning,
                            &format!(
                                "当前 {} fps 超出 GIF 上限，实际按 20 fps 录制",
                                config.record.fps
                            ),
                            theme::palette().warning,
                        );
                    }
                    ui.add_space(7.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                        ui.label(
                            RichText::new("常用")
                                .size(10.8)
                                .color(theme::palette().text_muted),
                        );
                        for v in [10u32, 15, 20, 24, 30] {
                            let label = v.to_string();
                            if preset_chip(
                                ui,
                                "fps",
                                v,
                                &label,
                                config.record.fps == v,
                                &format!("将帧率设为 {v} fps"),
                            )
                            .clicked()
                            {
                                config.record.fps = v;
                            }
                        }
                    });
                },
            );

            ui.add_space(2.0);
            hrule(ui, theme::palette().border_soft);
            ui.add_space(10.0);

            // 时长上限：仅显示当前格式，另一格式的上限保留并提示
            let (label, desc, min_secs, max_secs) = if gif {
                (
                    "时长上限",
                    "GIF 建议 30 秒内；过长会显著增大体积",
                    5i32,
                    60i32,
                )
            } else {
                ("时长上限", "到达上限后自动结束并保存", 30i32, 3600i32)
            };
            setting_row(ui, label, desc, |ui, control_w| {
                let raw = if gif {
                    config.record.gif_max_duration_secs
                } else {
                    config.record.max_duration_secs
                };
                let mut secs = raw.clamp(min_secs as u32, max_secs as u32) as i32;
                ui.spacing_mut().slider_width = (control_w - 96.0).clamp(150.0, 322.0);
                if ui
                    .add(
                        egui::Slider::new(&mut secs, min_secs..=max_secs)
                            .suffix(" 秒")
                            .step_by(1.0)
                            .trailing_fill(true),
                    )
                    .changed()
                {
                    if gif {
                        config.record.gif_max_duration_secs = secs as u32;
                    } else {
                        config.record.max_duration_secs = secs as u32;
                    }
                }

                ui.add_space(7.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    ui.label(
                        RichText::new("常用")
                            .size(10.8)
                            .color(theme::palette().text_muted),
                    );
                    let presets: &[(u32, &str)] = if gif {
                        &[
                            (10, "10 秒"),
                            (15, "15 秒"),
                            (20, "20 秒"),
                            (30, "30 秒"),
                            (60, "1 分钟"),
                        ]
                    } else {
                        &[
                            (60, "1 分钟"),
                            (180, "3 分钟"),
                            (300, "5 分钟"),
                            (600, "10 分钟"),
                            (900, "15 分钟"),
                            (1800, "30 分钟"),
                            (3600, "60 分钟"),
                        ]
                    };
                    let current = secs as u32;
                    for (value, text) in presets {
                        if preset_chip(
                            ui,
                            "duration",
                            *value,
                            text,
                            current == *value,
                            &format!("将时长上限设为 {text}"),
                        )
                        .clicked()
                        {
                            if gif {
                                config.record.gif_max_duration_secs = *value;
                            } else {
                                config.record.max_duration_secs = *value;
                            }
                        }
                    }
                });

                ui.add_space(6.0);
                let cur = if gif {
                    config.record.gif_max_duration_secs
                } else {
                    config.record.max_duration_secs
                };
                let other = if gif {
                    config.record.max_duration_secs
                } else {
                    config.record.gif_max_duration_secs
                };
                let other_name = if gif { "MP4" } else { "GIF" };
                inline_note(
                    ui,
                    Icon::Info,
                    &format!(
                        "当前上限 {}；另一格式 {other_name} 上限 {}，切换格式后可单独调整",
                        duration_text(cur),
                        duration_text(other)
                    ),
                    theme::palette().text_muted,
                );
            });
        },
    );
}

// ───────────────────────── 保存位置 ─────────────────────────

fn output_card(ui: &mut Ui, config: &mut AppConfig, cmd_tx: &Sender<AppCommand>) {
    card(
        ui,
        Icon::Folder,
        "保存位置",
        "录制完成后自动写入默认保存目录，并加入「文件管理」。目录与「保存与导出」页共用。",
        |ui| {
            setting_row(
                ui,
                "默认保存目录",
                "录制输出与快速保存共用；路径过长时悬停可查看完整路径",
                |ui, control_w| {
                    path_chip(ui, &config.save.default_dir, control_w);
                    ui.add_space(8.0);

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if icon_text_button_sized(
                            ui,
                            Icon::Folder,
                            "打开文件管理",
                            true,
                            128.0,
                            32.0,
                        )
                        .on_hover_text("打开设置中心「文件管理」页，播放、整理录屏文件")
                        .clicked()
                        {
                            let _ = cmd_tx.send(AppCommand::OpenFiles);
                        }
                        if icon_text_button_sized(ui, Icon::Edit, "更改目录", false, 98.0, 32.0)
                            .on_hover_text("选择其他默认保存目录（与「保存与导出」共用）")
                            .clicked()
                            && let Some(folder) = rfd::FileDialog::new().pick_folder()
                        {
                            config.save.default_dir = folder;
                        }
                    });

                    ui.add_space(7.0);
                    inline_note(
                        ui,
                        Icon::Check,
                        "录制完成后自动加入「文件管理」，可在其中播放或打开所在文件夹",
                        theme::palette().success,
                    );

                    if config
                        .save
                        .default_dir
                        .display()
                        .to_string()
                        .trim()
                        .is_empty()
                    {
                        ui.add_space(5.0);
                        inline_note(
                            ui,
                            Icon::Warning,
                            "目录为空，将回退到程序当前工作目录",
                            theme::palette().warning,
                        );
                    }
                },
            );
        },
    );
}

/// 保存目录展示条：固定宽度、自动截断、悬停显示完整路径。
fn path_chip(ui: &mut Ui, path: &std::path::Path, width: f32) -> Response {
    let width = width.max(120.0);
    let full = path.display().to_string();
    let empty = full.trim().is_empty();
    let shown = if empty {
        "未设置，将回退到程序当前工作目录".to_string()
    } else {
        full.clone()
    };
    let color = if empty {
        theme::palette().warning
    } else {
        theme::palette().text
    };

    let inner = Frame::NONE
        .fill(theme::palette().bg_inset)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width((width - 20.0).max(60.0));
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(r.center(), Vec2::splat(13.0)),
                    Icon::Folder,
                    theme::palette().accent_hover,
                    1.5,
                );
                ui.add_space(6.0);
                ui.add(
                    Label::new(RichText::new(shown.as_str()).size(11.6).color(color))
                        .truncate()
                        .selectable(false),
                )
            })
            .inner
        });

    inner.inner.on_hover_text(if empty {
        "默认保存目录为空，将回退到程序当前工作目录；可在「保存与导出」中修改".to_string()
    } else {
        full
    })
}

// ───────────────────────── 通用组件 ─────────────────────────

fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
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

fn duration_text(secs: u32) -> String {
    let s = secs.min(359_999);
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn hrule(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(0), color);
}

/// 卡片容器：图标 + 标题 + 说明，内容由调用方提供（与设置中心其他页风格一致）。
fn card(ui: &mut Ui, icon: Icon, title: &str, desc: &str, add: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(Margin::symmetric(18, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(rect.center(), Vec2::splat(16.0)),
                    icon,
                    theme::palette().accent_hover,
                    1.8,
                );
                ui.add_space(5.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        RichText::new(title)
                            .size(13.2)
                            .strong()
                            .color(theme::palette().text),
                    );
                    if !desc.is_empty() {
                        ui.add(
                            Label::new(
                                RichText::new(desc)
                                    .size(11.4)
                                    .color(theme::palette().text_dim),
                            )
                            .wrap(),
                        );
                    }
                });
            });
            ui.add_space(6.0);
            add(ui);
        });
    ui.add_space(12.0);
}

/// 提示 / 警语卡片（弱色底 + 图标 + 标题 + 自动换行说明）。
fn callout(ui: &mut Ui, icon: Icon, title: &str, text: &str, tone: Color32) {
    let fill = blend(theme::palette().bg_surface, tone, 0.07);
    let border = blend(theme::palette().border_soft, tone, 0.32);
    Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(theme::RADIUS_CONTROL))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let (r, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                ui.painter().rect_filled(
                    r,
                    CornerRadius::same(theme::RADIUS_CONTROL),
                    blend(theme::palette().bg_surface, tone, 0.17),
                );
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(r.center(), Vec2::splat(15.0)),
                    icon,
                    tone,
                    1.7,
                );
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    if !title.is_empty() {
                        ui.label(
                            RichText::new(title)
                                .size(12.3)
                                .strong()
                                .color(theme::palette().text),
                        );
                    }
                    ui.add(
                        Label::new(
                            RichText::new(text)
                                .size(11.5)
                                .color(theme::palette().text_dim),
                        )
                        .wrap(),
                    );
                });
            });
        });
    ui.add_space(12.0);
}

/// 标准设置行：左列标题/说明，右列控件；`add` 接收右列可用宽度。
fn setting_row(ui: &mut Ui, label: &str, desc: &str, add: impl FnOnce(&mut Ui, f32)) {
    let avail = ui.available_width();
    let label_w = 160.0_f32.min((avail * 0.34).max(112.0));
    let control_w = (avail - label_w - 20.0).max(150.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.vertical(|ui| {
            ui.set_width(label_w);
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.add_space(0.5);
            ui.label(RichText::new(label).size(13.0).color(theme::palette().text));
            if !desc.is_empty() {
                ui.add(
                    Label::new(
                        RichText::new(desc)
                            .size(11.3)
                            .color(theme::palette().text_dim),
                    )
                    .wrap(),
                );
            }
        });
        ui.add_space(20.0);
        ui.vertical(|ui| {
            ui.set_width(control_w);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            add(ui, control_w);
        });
    });
    ui.add_space(8.0);
}

/// 行内说明：小图标 + 自动换行文字（用于提示、校验与当前生效值说明）。
fn inline_note(ui: &mut Ui, icon: Icon, text: &str, tone: Color32) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
        draw_icon(
            ui.painter(),
            Rect::from_center_size(r.center(), Vec2::splat(12.0)),
            icon,
            tone,
            1.5,
        );
        ui.add(
            Label::new(RichText::new(text).size(11.0).color(tone))
                .wrap()
                .selectable(false),
        );
    });
}

/// 紧凑预设胶囊（帧率 / 时长快捷值）；返回 Response 供调用方处理点击。
fn preset_chip(
    ui: &mut Ui,
    salt: &'static str,
    value: u32,
    label: &str,
    selected: bool,
    tooltip: &str,
) -> Response {
    let font = FontId::proportional(11.2);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, theme::palette().text);
    let chip_w = galley.size().x + 20.0;
    let (_, rect) = ui.allocate_space(Vec2::new(chip_w, 24.0));
    let id = ui.make_persistent_id(("flashcap_record_preset", salt, value));
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let focused = resp.has_focus();

    {
        let p = ui.painter();
        let fill = if selected {
            blend(theme::palette().bg_surface, theme::palette().accent, 0.18)
        } else if pressed {
            theme::palette().bg_pressed
        } else if hovered {
            theme::palette().bg_hover
        } else {
            theme::palette().bg_inset
        };
        let border = if selected {
            theme::palette().accent_border
        } else if hovered || focused {
            theme::palette().border
        } else {
            theme::palette().border_soft
        };
        p.rect_filled(rect, CornerRadius::same(6), fill);
        p.rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        if focused {
            p.rect_stroke(
                rect.shrink(1.0),
                CornerRadius::same(5),
                Stroke::new(2.0, theme::palette().accent_focus),
                egui::StrokeKind::Inside,
            );
        }
        let text_color = if selected {
            theme::palette().accent_hover
        } else if hovered {
            theme::palette().text
        } else {
            theme::palette().text_dim
        };
        p.galley(
            Pos2::new(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            text_color,
        );
    }

    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip)
}
