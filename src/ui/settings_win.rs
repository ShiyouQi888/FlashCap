use crate::core::config::{AppConfig, ImageFormatConfig, WatermarkPosition};
use crate::core::ocr::available_ocr_languages;
use crate::core::state::AppCommand;
use crate::platform::windows_util::is_current_process_elevated;
use crate::ui::icons::{Icon, draw_icon, icon_heading};
use crate::ui::theme;
use crate::ui::tray::HotkeySlotStatus;
use egui::{Color32, ScrollArea, ViewportBuilder, ViewportId};
use std::sync::mpsc::Sender;

pub fn render_settings_window(
    ctx: &egui::Context,
    open: &mut bool,
    config: &mut AppConfig,
    hotkey_statuses: &[HotkeySlotStatus],
    cmd_tx: &Sender<AppCommand>,
) {
    if !*open {
        return;
    }

    let vp_id = ViewportId::from_hash_of("flashcap_settings_window");
    let builder = ViewportBuilder::default()
        .with_title("FlashCap 设置中心")
        .with_inner_size([560.0, 520.0])
        .with_min_inner_size([480.0, 420.0])
        .with_resizable(true);

    let mut should_close = false;

    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let vp_ctx = vp_ui.ctx().clone();
        if vp_ctx.input(|i| i.viewport().close_requested()) {
            should_close = true;
            return;
        }

        egui::CentralPanel::default().show(vp_ui, |ui| {
            ScrollArea::vertical().show(ui, |ui| {
                icon_heading(ui, Icon::Settings, "FlashCap 设置中心");
                ui.label(
                    egui::RichText::new(format!(
                        "配置文件: {}",
                        AppConfig::config_file_path().display()
                    ))
                    .size(11.5)
                    .color(theme::TEXT_DIM),
                );
                ui.add_space(10.0);

                // 1. 快捷键配置与冲突检测
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    ui.strong("全局快捷键（修改后点击下方「应用热键」生效）");
                    ui.add_space(6.0);

                    egui::Grid::new("hotkey_grid")
                        .num_columns(3)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            hotkey_row(
                                ui,
                                "区域 / 窗口截图",
                                &mut config.hotkeys.region_capture,
                                hotkey_statuses.get(0),
                            );
                            hotkey_row(
                                ui,
                                "全屏截图",
                                &mut config.hotkeys.fullscreen_capture,
                                hotkey_statuses.get(1),
                            );
                            hotkey_row(
                                ui,
                                "独立窗口截图",
                                &mut config.hotkeys.window_capture,
                                hotkey_statuses.get(2),
                            );
                            hotkey_row(
                                ui,
                                "剪贴板直接贴图",
                                &mut config.hotkeys.pin_clipboard,
                                hotkey_statuses.get(3),
                            );
                            hotkey_row(
                                ui,
                                "屏幕录制",
                                &mut config.hotkeys.screen_record,
                                hotkey_statuses.get(4),
                            );
                        });

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("应用并重新注册热键").clicked() {
                            let _ = config.save();
                            let _ = cmd_tx.send(AppCommand::ReloadHotkeys);
                        }
                        if ui.button("恢复默认推荐热键").clicked() {
                            config.hotkeys = Default::default();
                            let _ = config.save();
                            let _ = cmd_tx.send(AppCommand::ReloadHotkeys);
                        }
                    });
                    ui.label(
                        egui::RichText::new(
                            "提示：若 Win11 占用 PrintScreen，可在「Windows 设置 -> 辅助功能 -> 键盘」关闭“使用 Print Screen 键打开屏幕截图”。",
                        )
                        .size(11.5)
                        .color(Color32::from_rgb(160, 170, 190)),
                    );
                });

                ui.add_space(10.0);

                // 2. 捕获与交互设置
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    ui.strong("捕获与标注行为");
                    ui.add_space(4.0);

                    let mut changed = false;
                    changed |= ui
                        .checkbox(
                            &mut config.capture.hide_dock_before_capture,
                            "截图前自动隐藏 FlashCap 悬浮小窗口",
                        )
                        .changed();
                    changed |= ui
                        .checkbox(
                            &mut config.capture.hide_pins_before_capture,
                            "截图前临时隐藏已有贴图窗口",
                        )
                        .changed();
                    changed |= ui
                        .checkbox(
                            &mut config.capture.include_window_shadow,
                            "窗口截图包含系统阴影边缘（默认剔除隐形边框）",
                        )
                        .changed();
                    changed |= ui
                        .checkbox(
                            &mut config.capture.fullscreen_all_monitors,
                            "全屏截图捕获所有显示器（默认仅当前光标所在屏幕）",
                        )
                        .changed();
                    changed |= ui
                        .checkbox(
                            &mut config.capture.copy_on_enter,
                            "编辑态按 Enter 键直接复制并完成截图",
                        )
                        .changed();

                    if changed {
                        let _ = config.save();
                    }
                });

                ui.add_space(10.0);

                // 3. 保存与导出设置
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    ui.strong("保存与导出");
                    ui.add_space(4.0);

                    let mut changed = false;
                    ui.horizontal(|ui| {
                        ui.label("默认保存目录:");
                        let mut dir_str = config.save.default_dir.to_string_lossy().to_string();
                        if ui.text_edit_singleline(&mut dir_str).changed() {
                            config.save.default_dir = dir_str.into();
                            changed = true;
                        }
                        if ui.button("浏览...").clicked()
                            && let Some(folder) = rfd::FileDialog::new().pick_folder()
                        {
                            config.save.default_dir = folder;
                            changed = true;
                        }
                    });

                    ui.horizontal(|ui| {
                        ui.label("文件名模板:");
                        changed |= ui
                            .text_edit_singleline(&mut config.save.filename_template)
                            .changed();
                        ui.label(
                            egui::RichText::new("支持 {date} {time}")
                                .size(11.5)
                                .color(Color32::GRAY),
                        );
                    });

                    ui.horizontal(|ui| {
                        ui.label("默认格式:");
                        for fmt in [
                            ImageFormatConfig::Png,
                            ImageFormatConfig::Jpg,
                            ImageFormatConfig::Webp,
                        ] {
                            if ui
                                .selectable_label(config.save.default_format == fmt, fmt.display_name())
                                .clicked()
                            {
                                config.save.default_format = fmt;
                                changed = true;
                            }
                        }
                    });

                    if config.save.default_format == ImageFormatConfig::Jpg {
                        ui.horizontal(|ui| {
                            ui.label("JPG 质量:");
                            let mut q = config.save.jpg_quality as i32;
                            if ui.add(egui::Slider::new(&mut q, 50..=100)).changed() {
                                config.save.jpg_quality = q as u8;
                                changed = true;
                            }
                        });
                    }

                    if changed {
                        let _ = config.save();
                    }
                });

                ui.add_space(10.0);

                // 4. 水印、OCR 与历史记录设置（v1.1）
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    ui.strong("水印与增强功能（v1.1）");
                    ui.add_space(4.0);

                    let mut changed = false;
                    changed |= ui
                        .checkbox(&mut config.watermark.enabled, "默认开启导出水印")
                        .changed();
                    ui.horizontal(|ui| {
                        ui.label("文字内容:");
                        changed |= ui.text_edit_singleline(&mut config.watermark.text).changed();
                        ui.label(egui::RichText::new("{date} {time}").size(11.0).color(Color32::GRAY));
                    });
                    ui.horizontal(|ui| {
                        changed |= ui
                            .checkbox(&mut config.watermark.use_image, "改用图片水印:")
                            .changed();
                        let path_text = config
                            .watermark
                            .image_path
                            .as_ref()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_else(|| "未选择图片".to_string());
                        ui.label(egui::RichText::new(path_text).size(11.5).color(Color32::GRAY));
                        if ui.button("选择水印图...").clicked()
                            && let Some(p) = rfd::FileDialog::new()
                                .add_filter("图片", &["png", "jpg", "jpeg", "webp"])
                                .pick_file()
                        {
                            config.watermark.image_path = Some(p);
                            config.watermark.use_image = true;
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("位置:");
                        for pos in [
                            WatermarkPosition::BottomRight,
                            WatermarkPosition::BottomLeft,
                            WatermarkPosition::TopRight,
                            WatermarkPosition::TopLeft,
                            WatermarkPosition::Tiled,
                        ] {
                            if ui
                                .selectable_label(config.watermark.position == pos, pos.display_name())
                                .clicked()
                            {
                                config.watermark.position = pos;
                                changed = true;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("透明度:");
                        changed |= ui
                            .add(egui::Slider::new(&mut config.watermark.opacity, 0.08..=0.9))
                            .changed();
                        ui.label("旋转角:");
                        changed |= ui
                            .add(egui::Slider::new(&mut config.watermark.angle_deg, -60.0..=60.0))
                            .changed();
                    });

                    ui.separator();

                    ui.horizontal(|ui| {
                        ui.label("默认 OCR 语言:");
                        let langs = available_ocr_languages();
                        let cur_name = langs
                            .iter()
                            .find(|(t, _)| t == &config.ocr.preferred_language)
                            .map(|(_, n)| n.clone())
                            .unwrap_or_else(|| config.ocr.preferred_language.clone());
                        egui::ComboBox::from_id_salt("settings_ocr_lang")
                            .selected_text(cur_name)
                            .show_ui(ui, |ui| {
                                for (tag, name) in langs {
                                    if ui
                                        .selectable_label(
                                            config.ocr.preferred_language == tag,
                                            format!("{name} ({tag})"),
                                        )
                                        .clicked()
                                    {
                                        config.ocr.preferred_language = tag;
                                        changed = true;
                                    }
                                }
                            });
                    });

                    ui.separator();

                    changed |= ui
                        .checkbox(&mut config.history.enabled, "自动保存截图历史记录")
                        .changed();
                    ui.horizontal(|ui| {
                        ui.label("保留上限(条):");
                        let mut max_i = config.history.max_items as i32;
                        if ui.add(egui::Slider::new(&mut max_i, 20..=500)).changed() {
                            config.history.max_items = max_i as usize;
                            changed = true;
                        }
                        ui.label("保留天数:");
                        let mut days = config.history.retention_days as i32;
                        if ui.add(egui::Slider::new(&mut days, 1..=365)).changed() {
                            config.history.retention_days = days as u32;
                            changed = true;
                        }
                    });

                    if changed {
                        let _ = config.save();
                    }
                });

                ui.add_space(10.0);

                // 5. 屏幕录制（v1.2）
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    ui.strong("屏幕录制（v1.2）");
                    ui.add_space(4.0);

                    let mut changed = false;
                    ui.horizontal(|ui| {
                        ui.label("默认格式:");
                        for fmt in [crate::core::config::RecordFormat::Mp4, crate::core::config::RecordFormat::Gif] {
                            if ui
                                .selectable_label(config.record.format == fmt, fmt.display_name())
                                .clicked()
                            {
                                config.record.format = fmt;
                                changed = true;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("帧率:");
                        let mut fps = config.record.fps as i32;
                        if ui.add(egui::Slider::new(&mut fps, 5..=30)).changed() {
                            config.record.fps = fps as u32;
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("MP4 时长上限(秒):");
                        let mut secs = config.record.max_duration_secs as i32;
                        if ui.add(egui::Slider::new(&mut secs, 30..=900)).changed() {
                            config.record.max_duration_secs = secs as u32;
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("GIF 时长上限(秒):");
                        let mut secs = config.record.gif_max_duration_secs as i32;
                        if ui.add(egui::Slider::new(&mut secs, 5..=60)).changed() {
                            config.record.gif_max_duration_secs = secs as u32;
                            changed = true;
                        }
                    });
                    ui.label(
                        egui::RichText::new("录制全程本地处理；GIF 体积较大，建议缩短时长或降低帧率。")
                            .size(11.0)
                            .color(Color32::GRAY),
                    );

                    if changed {
                        let _ = config.save();
                    }
                });

                ui.add_space(10.0);

                // 6. 外观与系统状态
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    ui.strong("悬浮小窗口与运行状态");
                    ui.add_space(4.0);

                    let mut changed = false;
                    changed |= ui
                        .checkbox(&mut config.ui.show_dock_on_startup, "启动时显示悬浮小窗口")
                        .changed();
                    ui.horizontal(|ui| {
                        ui.label("小窗口透明度:");
                        changed |= ui
                            .add(egui::Slider::new(&mut config.ui.dock_opacity, 0.4..=1.0))
                            .changed();
                    });
                    if changed {
                        let _ = config.save();
                    }

                    let priv_text = if is_current_process_elevated() {
                        "当前运行权限：管理员（可正常捕获并响应提权窗口）"
                    } else {
                        "当前运行权限：标准用户（部分管理员窗口无法穿透热键）"
                    };
                    ui.label(egui::RichText::new(priv_text).size(12.0).color(Color32::GRAY));
                });
            });
        });
    });

    if should_close {
        *open = false;
    }
}

fn hotkey_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut String,
    status: Option<&HotkeySlotStatus>,
) {
    ui.label(label);
    ui.add(egui::TextEdit::singleline(value).desired_width(135.0));
    match status {
        Some(s) if s.registered => {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(14.0), egui::Sense::hover());
                draw_icon(
                    ui.painter(),
                    egui::Rect::from_center_size(r.center(), egui::Vec2::splat(14.0)),
                    Icon::Check,
                    theme::SUCCESS,
                    1.8,
                );
                ui.label(egui::RichText::new("已注册").color(theme::SUCCESS).size(12.0));
            });
        }
        Some(s) => {
            let msg = s.error.as_deref().unwrap_or("未生效");
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(14.0), egui::Sense::hover());
                draw_icon(
                    ui.painter(),
                    egui::Rect::from_center_size(r.center(), egui::Vec2::splat(14.0)),
                    Icon::Warning,
                    theme::WARNING,
                    1.8,
                );
                ui.label(egui::RichText::new(msg).color(theme::WARNING).size(12.0));
            });
        }
        None => {
            ui.label("-");
        }
    }
    ui.end_row();
}
