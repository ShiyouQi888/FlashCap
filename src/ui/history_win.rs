use crate::core::config::{AppConfig, ImageFormatConfig};
use crate::core::history::{HistoryEntry, HistoryStore};
use crate::core::rasterizer::save_image_to_file;
use crate::platform::clipboard::write_image_to_clipboard;
use crate::ui::icons::{
    Icon, danger_icon_text_button, draw_icon, icon_text_button,
};
use crate::ui::theme;
use egui::{
    Color32, ColorImage, ScrollArea, TextureHandle, TextureOptions, Vec2, ViewportBuilder,
    ViewportId,
};
use image::RgbaImage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryTab {
    Active,
    Trash,
}

pub struct HistoryWindowState {
    pub open: bool,
    pub tab: HistoryTab,
    pub search_query: String,
    pub selected_id: Option<u64>,
    pub cached_preview_id: Option<u64>,
    pub cached_image: Option<RgbaImage>,
    pub cached_texture: Option<TextureHandle>,
}

impl Default for HistoryWindowState {
    fn default() -> Self {
        Self {
            open: false,
            tab: HistoryTab::Active,
            search_query: String::new(),
            selected_id: None,
            cached_preview_id: None,
            cached_image: None,
            cached_texture: None,
        }
    }
}

pub enum HistoryAction {
    ReEdit(RgbaImage),
    Pin(RgbaImage),
    RunOcr(RgbaImage),
    Toast(String),
}

pub fn render_history_window(
    ctx: &egui::Context,
    state: &mut HistoryWindowState,
    store: &mut HistoryStore,
    config: &AppConfig,
) -> Option<HistoryAction> {
    if !state.open {
        return None;
    }

    let vp_id = ViewportId::from_hash_of("flashcap_history_window");
    let builder = ViewportBuilder::default()
        .with_title("FlashCap 历史记录与回收站")
        .with_inner_size([780.0, 540.0])
        .with_min_inner_size([600.0, 420.0])
        .with_resizable(true);

    let mut action: Option<HistoryAction> = None;
    let mut should_close = false;

    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let vp_ctx = vp_ui.ctx().clone();
        if vp_ctx.input(|i| i.viewport().close_requested()) {
            should_close = true;
            return;
        }

        egui::CentralPanel::default().show(vp_ui, |ui| {
            // 顶部栏：Tab 切换与搜索
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(20.0), egui::Sense::hover());
                draw_icon(
                    ui.painter(),
                    egui::Rect::from_center_size(r.center(), egui::Vec2::splat(20.0)),
                    Icon::History,
                    theme::ACCENT_HOVER,
                    2.0,
                );
                ui.label(
                    egui::RichText::new("历史记录")
                        .size(18.0)
                        .strong()
                        .color(theme::TEXT),
                );
                ui.separator();
                let active_cnt = store.active_entries().count();
                let trash_cnt = store.trashed_entries().count();
                if ui
                    .selectable_label(state.tab == HistoryTab::Active, format!("历史库 ({active_cnt})"))
                    .clicked()
                {
                    state.tab = HistoryTab::Active;
                    state.selected_id = None;
                }
                if ui
                    .selectable_label(state.tab == HistoryTab::Trash, format!("回收站 ({trash_cnt})"))
                    .clicked()
                {
                    state.tab = HistoryTab::Trash;
                    state.selected_id = None;
                }

                ui.separator();
                ui.label("筛选:");
                ui.add(
                    egui::TextEdit::singleline(&mut state.search_query)
                        .desired_width(150.0)
                        .hint_text("日期 / 类型..."),
                );

                if state.tab == HistoryTab::Trash && trash_cnt > 0 && ui.button("清空回收站").clicked() {
                    store.empty_trash();
                    state.selected_id = None;
                    state.cached_preview_id = None;
                    state.cached_image = None;
                    state.cached_texture = None;
                    action = Some(HistoryAction::Toast("已清空回收站".to_string()));
                }
            });

            ui.separator();

            let q = state.search_query.trim().to_ascii_lowercase();
            let raw_list: Vec<HistoryEntry> = match state.tab {
                HistoryTab::Active => store.active_entries().cloned().collect(),
                HistoryTab::Trash => store.trashed_entries().cloned().collect(),
            };
            let filtered: Vec<HistoryEntry> = raw_list
                .into_iter()
                .filter(|e| {
                    q.is_empty()
                        || e.display_time.to_ascii_lowercase().contains(&q)
                        || e.source.label().to_ascii_lowercase().contains(&q)
                })
                .collect();

            if state.selected_id.is_none()
                && let Some(first) = filtered.first()
            {
                state.selected_id = Some(first.id);
            }

            let avail = ui.available_size();
            ui.horizontal(|ui| {
                // 左侧列表
                ui.vertical(|ui| {
                    ui.set_width(260.0);
                    ui.set_min_height(avail.y - 10.0);
                    ScrollArea::vertical().show(ui, |ui| {
                        if filtered.is_empty() {
                            ui.label(
                                egui::RichText::new("暂无记录")
                                    .color(Color32::GRAY)
                                    .size(13.0),
                            );
                        }
                        for entry in &filtered {
                            let selected = state.selected_id == Some(entry.id);
                            let label = format!(
                                "{}\n{} · {}×{}",
                                entry.display_time,
                                entry.source.label(),
                                entry.width,
                                entry.height
                            );
                            if ui.selectable_label(selected, label).clicked() {
                                state.selected_id = Some(entry.id);
                            }
                        }
                    });
                });

                ui.separator();

                // 右侧预览与操作
                ui.vertical(|ui| {
                    let selected_entry = state
                        .selected_id
                        .and_then(|id| filtered.iter().find(|e| e.id == id))
                        .cloned();

                    if let Some(entry) = selected_entry {
                        if state.cached_preview_id != Some(entry.id) {
                            state.cached_preview_id = Some(entry.id);
                            state.cached_texture = None;
                            state.cached_image = store.load_image(&entry).ok();
                        }

                        // 操作栏
                        ui.horizontal_wrapped(|ui| {
                            if let Some(img) = state.cached_image.clone() {
                                if state.tab == HistoryTab::Active {
                                    if icon_text_button(ui, Icon::Edit, "重新编辑", true).clicked() {
                                        action = Some(HistoryAction::ReEdit(img.clone()));
                                        should_close = true;
                                    }
                                    if icon_text_button(ui, Icon::Pin, "恢复贴图", false).clicked() {
                                        action = Some(HistoryAction::Pin(img.clone()));
                                    }
                                    if icon_text_button(ui, Icon::Copy, "复制", false).clicked() {
                                        match write_image_to_clipboard(&img) {
                                            Ok(()) => {
                                                action = Some(HistoryAction::Toast(
                                                    "历史图像已复制到剪贴板".into(),
                                                ));
                                            }
                                            Err(e) => action = Some(HistoryAction::Toast(e)),
                                        }
                                    }
                                    if icon_text_button(ui, Icon::Ocr, "OCR", false).clicked() {
                                        action = Some(HistoryAction::RunOcr(img.clone()));
                                    }
                                    if icon_text_button(ui, Icon::Save, "另存为", false).clicked()
                                        && let Some(path) = rfd::FileDialog::new()
                                            .add_filter("PNG 图片", &["png"])
                                            .add_filter("JPG 图片", &["jpg", "jpeg"])
                                            .add_filter("WebP 图片", &["webp"])
                                            .set_file_name(&entry.image_file)
                                            .save_file()
                                    {
                                        let fmt = match path
                                            .extension()
                                            .and_then(|e| e.to_str())
                                            .unwrap_or("png")
                                            .to_ascii_lowercase()
                                            .as_str()
                                        {
                                            "jpg" | "jpeg" => ImageFormatConfig::Jpg,
                                            "webp" => ImageFormatConfig::Webp,
                                            _ => ImageFormatConfig::Png,
                                        };
                                        match save_image_to_file(
                                            &img,
                                            &path,
                                            fmt,
                                            config.save.jpg_quality,
                                        ) {
                                            Ok(()) => {
                                                action = Some(HistoryAction::Toast(format!(
                                                    "已保存: {}",
                                                    path.display()
                                                )));
                                            }
                                            Err(e) => action = Some(HistoryAction::Toast(e)),
                                        }
                                    }
                                    if icon_text_button(ui, Icon::Trash, "移入回收站", false).clicked() {
                                        store.move_to_trash(entry.id);
                                        state.selected_id = None;
                                    }
                                } else {
                                    if icon_text_button(ui, Icon::Undo, "还原", false).clicked() {
                                        store.restore_from_trash(entry.id);
                                        state.selected_id = None;
                                    }
                                    if danger_icon_text_button(ui, Icon::Trash, "彻底删除").clicked() {
                                        store.delete_permanently(entry.id);
                                        state.selected_id = None;
                                    }
                                }
                            } else {
                                ui.colored_label(Color32::LIGHT_RED, "历史图像文件已缺失");
                                if ui.button("移除此失效记录").clicked() {
                                    store.delete_permanently(entry.id);
                                    state.selected_id = None;
                                }
                            }
                        });

                        ui.separator();

                        // 图像预览区
                        ScrollArea::both().show(ui, |ui| {
                            if let Some(img) = &state.cached_image {
                                let tex = state.cached_texture.get_or_insert_with(|| {
                                    let size = [img.width() as usize, img.height() as usize];
                                    let ci = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                                    vp_ctx.load_texture(
                                        format!("hist_tex_{}", entry.id),
                                        ci,
                                        TextureOptions::LINEAR,
                                    )
                                });

                                let max_w = ui.available_width().max(240.0);
                                let scale = (max_w / img.width().max(1) as f32).min(1.0);
                                let sz = Vec2::new(
                                    img.width() as f32 * scale,
                                    img.height() as f32 * scale,
                                );
                                ui.image((tex.id(), sz));
                            }
                        });
                    } else {
                        ui.centered_and_justified(|ui| {
                            ui.label(egui::RichText::new("请选择左侧一条截图记录进行预览与操作").color(Color32::GRAY));
                        });
                    }
                });
            });
        });
    });

    if should_close {
        state.open = false;
    }

    action
}
