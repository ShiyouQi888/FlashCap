use crate::core::ocr::{OcrOutput, available_ocr_languages, recognize_image_local};
use crate::ui::icons::{Icon, draw_icon, icon_text_button};
use crate::ui::theme;
use egui::{
    Color32, ColorImage, CornerRadius, Rect, ScrollArea, Stroke, TextureHandle, TextureOptions,
    Vec2, ViewportBuilder, ViewportId,
};
use image::RgbaImage;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

pub struct OcrWindowState {
    pub open: bool,
    pub source_image: Option<Arc<RgbaImage>>,
    pub texture: Option<TextureHandle>,
    pub language: String,
    pub available_langs: Vec<(String, String)>,
    pub is_loading: bool,
    pub rx: Option<Receiver<Result<OcrOutput, String>>>,
    pub result: Option<OcrOutput>,
    pub editable_text: String,
    pub error: Option<String>,
    pub can_append_to_overlay: bool,
}

impl OcrWindowState {
    pub fn new(default_lang: &str) -> Self {
        Self {
            open: false,
            source_image: None,
            texture: None,
            language: default_lang.to_string(),
            available_langs: available_ocr_languages(),
            is_loading: false,
            rx: None,
            result: None,
            editable_text: String::new(),
            error: None,
            can_append_to_overlay: false,
        }
    }

    pub fn open_for_image(
        &mut self,
        ctx: &egui::Context,
        img: RgbaImage,
        can_append_to_overlay: bool,
    ) {
        self.open = true;
        self.source_image = Some(Arc::new(img));
        self.texture = None;
        self.can_append_to_overlay = can_append_to_overlay;
        self.trigger_recognize(ctx);
    }

    pub fn trigger_recognize(&mut self, ctx: &egui::Context) {
        let Some(img) = self.source_image.clone() else {
            return;
        };
        let lang = self.language.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.is_loading = true;
        self.error = None;
        let wake_ctx = ctx.clone();

        std::thread::spawn(move || {
            let res = recognize_image_local(&img, &lang);
            let _ = tx.send(res);
            wake_ctx.request_repaint();
        });
    }

    pub fn poll_result(&mut self) {
        if let Some(rx) = &self.rx
            && let Ok(res) = rx.try_recv()
        {
            self.is_loading = false;
            self.rx = None;
            match res {
                Ok(out) => {
                    self.editable_text = out.full_text.clone();
                    self.result = Some(out);
                    self.error = None;
                }
                Err(e) => {
                    self.error = Some(e);
                }
            }
        }
    }
}

pub enum OcrAction {
    AppendAsTextAnnotation(String),
    Toast(String),
}

pub fn render_ocr_window(
    ctx: &egui::Context,
    state: &mut OcrWindowState,
) -> Option<OcrAction> {
    state.poll_result();
    if !state.open {
        return None;
    }

    let vp_id = ViewportId::from_hash_of("flashcap_ocr_window");
    let builder = ViewportBuilder::default()
        .with_title("FlashCap 本地文字识别 (OCR)")
        .with_inner_size([680.0, 500.0])
        .with_min_inner_size([520.0, 380.0])
        .with_always_on_top()
        .with_resizable(true);

    let mut action: Option<OcrAction> = None;
    let mut should_close = false;

    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let vp_ctx = vp_ui.ctx().clone();
        if vp_ctx.input(|i| i.viewport().close_requested()) {
            should_close = true;
            return;
        }

        egui::CentralPanel::default().show(vp_ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::hover());
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(r.center(), Vec2::splat(20.0)),
                    Icon::Ocr,
                    theme::ACCENT_HOVER,
                    2.0,
                );
                ui.label(
                    egui::RichText::new("本地离线 OCR")
                        .size(18.0)
                        .strong()
                        .color(theme::TEXT),
                );
                ui.separator();
                ui.label("识别语言:");
                let current_label = state
                    .available_langs
                    .iter()
                    .find(|(tag, _)| tag == &state.language)
                    .map(|(_, name)| name.as_str())
                    .unwrap_or(&state.language);

                let mut lang_changed = false;
                egui::ComboBox::from_id_salt("ocr_lang_combo")
                    .selected_text(current_label)
                    .show_ui(ui, |ui| {
                        for (tag, name) in &state.available_langs {
                            if ui
                                .selectable_label(&state.language == tag, format!("{name} ({tag})"))
                                .clicked()
                            {
                                state.language = tag.clone();
                                lang_changed = true;
                            }
                        }
                    });

                if lang_changed || ui.button("重新识别").clicked() {
                    state.trigger_recognize(&vp_ctx);
                }

                if state.is_loading {
                    ui.spinner();
                    ui.label("本地识别中...");
                } else if let Some(res) = &state.result {
                    ui.label(
                        egui::RichText::new(format!(
                            "已识别 {} 行 ({})",
                            res.lines.len(),
                            res.language_tag
                        ))
                        .size(12.0)
                        .color(Color32::from_rgb(74, 222, 128)),
                    );
                }
            });

            if let Some(err) = &state.error {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(15.0), egui::Sense::hover());
                    draw_icon(
                        ui.painter(),
                        Rect::from_center_size(r.center(), Vec2::splat(15.0)),
                        Icon::Warning,
                        theme::DANGER,
                        1.8,
                    );
                    ui.colored_label(theme::DANGER, err);
                });
            }

            ui.separator();

            let avail = ui.available_size();
            ui.columns(2, |cols| {
                // 左侧：原图与识别行高亮框预览
                cols[0].group(|ui| {
                    ui.set_min_height((avail.y - 64.0).max(200.0));
                    ui.label(egui::RichText::new("区域预览（绿框为识别文本行）").size(12.0).color(Color32::GRAY));
                    ScrollArea::both().show(ui, |ui| {
                        if let Some(img) = &state.source_image {
                            let tex = state.texture.get_or_insert_with(|| {
                                let size = [img.width() as usize, img.height() as usize];
                                let ci = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                                vp_ctx.load_texture("ocr_preview_tex", ci, TextureOptions::LINEAR)
                            });

                            let max_w = ui.available_width().max(180.0);
                            let scale = (max_w / img.width().max(1) as f32).min(1.0);
                            let disp_size = Vec2::new(
                                img.width() as f32 * scale,
                                img.height() as f32 * scale,
                            );
                            let (rect, _) = ui.allocate_exact_size(disp_size, egui::Sense::hover());
                            ui.painter().image(
                                tex.id(),
                                rect,
                                Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );

                            if let Some(res) = &state.result {
                                for line in &res.lines {
                                    let b = line.bounds;
                                    if b.w > 1.0 && b.h > 1.0 {
                                        let r = Rect::from_min_size(
                                            rect.min + Vec2::new(b.x * scale, b.y * scale),
                                            Vec2::new(b.w * scale, b.h * scale),
                                        );
                                        ui.painter().rect_stroke(
                                            r,
                                            CornerRadius::same(2),
                                            Stroke::new(1.2, Color32::from_rgb(34, 197, 94)),
                                            egui::StrokeKind::Outside,
                                        );
                                    }
                                }
                            }
                        }
                    });
                });

                // 右侧：可编辑识别结果文本
                cols[1].group(|ui| {
                    ui.set_min_height((avail.y - 64.0).max(200.0));
                    ui.label(egui::RichText::new("识别结果（可直接编辑）").size(12.0).color(Color32::GRAY));
                    ScrollArea::vertical().show(ui, |ui| {
                        ui.add_sized(
                            [ui.available_width(), (avail.y - 110.0).max(160.0)],
                            egui::TextEdit::multiline(&mut state.editable_text)
                                .hint_text("识别结果将显示在此处..."),
                        );
                    });
                });
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let has_text = !state.editable_text.trim().is_empty();
                if ui
                    .add_enabled_ui(has_text, |ui| {
                        icon_text_button(ui, Icon::Copy, "复制全文", true)
                    })
                    .inner
                    .clicked()
                {
                    vp_ctx.copy_text(state.editable_text.clone());
                    action = Some(OcrAction::Toast("OCR 文本已复制到剪贴板".to_string()));
                }

                if ui
                    .add_enabled_ui(has_text, |ui| {
                        icon_text_button(ui, Icon::Save, "导出 TXT...", false)
                    })
                    .inner
                    .clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("文本文件", &["txt"])
                        .set_file_name("FlashCap_OCR.txt")
                        .save_file()
                {
                    match std::fs::write(&path, &state.editable_text) {
                        Ok(()) => {
                            action = Some(OcrAction::Toast(format!("已导出 TXT: {}", path.display())));
                        }
                        Err(e) => {
                            action = Some(OcrAction::Toast(format!("导出 TXT 失败: {e}")));
                        }
                    }
                }

                if state.can_append_to_overlay
                    && ui
                        .add_enabled_ui(has_text, |ui| {
                            icon_text_button(ui, Icon::Edit, "追加为文字标注", false)
                        })
                        .inner
                        .clicked()
                {
                    action = Some(OcrAction::AppendAsTextAnnotation(
                        state.editable_text.clone(),
                    ));
                    should_close = true;
                }
            });
        });
    });

    if should_close {
        state.open = false;
    }

    action
}
