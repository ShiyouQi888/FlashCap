use crate::core::annotation::{
    AnnotationKind, AnnotationStore, AnnotationTool, PixelPoint, PixelRect, RgbaColor,
};
use crate::core::config::AppConfig;
use crate::core::history::{HistorySource, HistoryStore};
use crate::core::rasterizer::{rasterize_capture_with_watermark, save_image_to_file};
use crate::core::state::{AppCommand, CaptureMode, CaptureSession, ToolStyle};
use crate::platform::capture::capture_desktop_snapshot;
use crate::platform::clipboard::{read_image_from_clipboard, write_image_to_clipboard};
use crate::platform::windows_util::SingleInstanceGuard;
use crate::ui::capture_overlay::{CaptureOverlayUi, OverlayAction, render_capture_overlay};
use crate::ui::floating_dock::render_floating_dock;
use crate::ui::history_win::{HistoryAction, HistoryWindowState, render_history_window};
use crate::ui::ocr_win::{OcrAction, OcrWindowState, render_ocr_window};
use crate::ui::pin_window::{
    MAX_PIN_WINDOWS, PinAction, PinGroup, PinItem, disable_all_click_through, render_pin_windows,
};
use crate::ui::scroll_win::{
    ScrollAction, ScrollCaptureSession, render_scroll_capture_ui, step_scroll_capture_logic,
};
use crate::ui::settings_win::render_settings_window;
use crate::ui::theme::setup_fonts_and_style;
use crate::ui::tray::TrayAndHotkeyService;
use eframe::egui;
use egui::ViewportCommand;
use image::RgbaImage;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

pub struct FlashCapApp {
    _single_instance: SingleInstanceGuard,
    config: AppConfig,
    cmd_rx: Receiver<AppCommand>,
    cmd_tx: Sender<AppCommand>,
    tray_service: TrayAndHotkeyService,

    dock_visible: bool,
    dock_hidden_for_capture: bool,
    pins_hidden_for_capture: bool,
    settings_open: bool,

    capture_session: Option<CaptureSession>,
    overlay_ui: CaptureOverlayUi,
    pending_capture: Option<(CaptureMode, Instant)>,

    scroll_session: Option<ScrollCaptureSession>,
    ocr_win: OcrWindowState,
    history_store: HistoryStore,
    history_win: HistoryWindowState,

    pins: Vec<PinItem>,
    pin_groups: Vec<PinGroup>,
    next_pin_id: u64,
    next_group_id: u64,
    status_toast: Option<(String, Instant)>,
}

impl FlashCapApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        single_instance: SingleInstanceGuard,
        config: AppConfig,
    ) -> Self {
        setup_fonts_and_style(&cc.egui_ctx);

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let tray_service =
            TrayAndHotkeyService::init(&config.hotkeys, cmd_tx.clone(), cc.egui_ctx.clone());

        let dock_visible = config.ui.show_dock_on_startup;
        let ocr_win = OcrWindowState::new(&config.ocr.preferred_language);
        let history_store = HistoryStore::load_default();

        Self {
            _single_instance: single_instance,
            dock_visible,
            dock_hidden_for_capture: false,
            pins_hidden_for_capture: false,
            settings_open: false,
            config,
            cmd_rx,
            cmd_tx,
            tray_service,
            capture_session: None,
            overlay_ui: CaptureOverlayUi::default(),
            pending_capture: None,
            scroll_session: None,
            ocr_win,
            history_store,
            history_win: HistoryWindowState::default(),
            pins: Vec::new(),
            pin_groups: Vec::new(),
            next_pin_id: 1,
            next_group_id: 1,
            status_toast: None,
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        let s = msg.into();
        tracing::info!("{s}");
        self.status_toast = Some((s, Instant::now()));
    }

    fn begin_capture(&mut self, ctx: &egui::Context, mode: CaptureMode) {
        if self.capture_session.is_some()
            || self.pending_capture.is_some()
            || self.scroll_session.is_some()
        {
            return;
        }
        let need_delay = (self.config.capture.hide_dock_before_capture && self.dock_visible)
            || (self.config.capture.hide_pins_before_capture && !self.pins.is_empty());

        if self.config.capture.hide_dock_before_capture && self.dock_visible {
            self.dock_visible = false;
            self.dock_hidden_for_capture = true;
        }
        if self.config.capture.hide_pins_before_capture && !self.pins.is_empty() {
            self.pins_hidden_for_capture = true;
        }

        if need_delay {
            let when = Instant::now() + Duration::from_millis(45);
            self.pending_capture = Some((mode, when));
            ctx.request_repaint_after(Duration::from_millis(50));
        } else {
            self.execute_capture_now(mode);
        }
    }

    fn execute_capture_now(&mut self, mode: CaptureMode) {
        match capture_desktop_snapshot(
            mode,
            self.config.capture.fullscreen_all_monitors,
            self.config.capture.include_window_shadow,
        ) {
            Ok(snap) => {
                let bounds = PixelRect::new(
                    0.0,
                    0.0,
                    snap.image.width() as f32,
                    snap.image.height() as f32,
                );
                let is_fullscreen = mode == CaptureMode::FullScreen;
                self.overlay_ui.reset();
                self.capture_session = Some(CaptureSession {
                    mode,
                    virtual_rect: snap.virtual_rect,
                    monitors: snap.monitors,
                    windows: snap.windows,
                    base_image: snap.image,
                    selection: if is_fullscreen { Some(bounds) } else { None },
                    selection_confirmed: is_fullscreen,
                    window_detect_enabled: true,
                    hovered_window: None,
                    active_tool: AnnotationTool::Select,
                    tool_style: ToolStyle::default(),
                    annotations: AnnotationStore::new(),
                    text_draft: None,
                    watermark: self.config.watermark.clone(),
                    toast: None,
                    has_elevated_window_warning: snap.has_elevated_window_warning,
                });
            }
            Err(e) => {
                self.set_toast(e);
                self.restore_hidden_windows();
            }
        }
    }

    fn open_editor_with_image(&mut self, img: RgbaImage, mode: CaptureMode) {
        let w = img.width() as f32;
        let h = img.height() as f32;
        let bounds = PixelRect::new(0.0, 0.0, w, h);
        // 在主屏幕居中构造展示区域，使历史图片与长截图可直接使用完整的标注/水印/OCR/输出能力
        let virtual_rect = PixelRect::new(120.0, 80.0, w.clamp(640.0, 1400.0), h.clamp(420.0, 900.0));
        self.overlay_ui.reset();
        self.capture_session = Some(CaptureSession {
            mode,
            virtual_rect,
            monitors: Vec::new(),
            windows: Vec::new(),
            base_image: Arc::new(img),
            selection: Some(bounds),
            selection_confirmed: true,
            window_detect_enabled: false,
            hovered_window: None,
            active_tool: AnnotationTool::Select,
            tool_style: ToolStyle::default(),
            annotations: AnnotationStore::new(),
            text_draft: None,
            watermark: self.config.watermark.clone(),
            toast: None,
            has_elevated_window_warning: false,
        });
    }

    fn restore_hidden_windows(&mut self) {
        if self.dock_hidden_for_capture {
            self.dock_visible = true;
            self.dock_hidden_for_capture = false;
        }
        self.pins_hidden_for_capture = false;
    }

    fn close_capture_session(&mut self) {
        self.capture_session = None;
        self.overlay_ui.reset();
        self.restore_hidden_windows();
    }

    fn add_pin_image(&mut self, title: impl Into<String>, img: RgbaImage, pos: Option<[f32; 2]>) {
        if self.pins.len() >= MAX_PIN_WINDOWS {
            self.set_toast(format!(
                "贴图窗口已达上限（{} 个），请先关闭旧贴图",
                MAX_PIN_WINDOWS
            ));
            return;
        }
        let id = self.next_pin_id;
        self.next_pin_id += 1;
        self.pins.push(PinItem::new(id, title, img, pos));
    }

    fn collapse_pins_into_group(&mut self, trigger_pin_id: u64) {
        let target_group = self
            .pins
            .iter()
            .find(|p| p.id == trigger_pin_id)
            .and_then(|p| p.group_id);

        if let Some(gid) = target_group {
            if let Some(grp) = self.pin_groups.iter_mut().find(|g| g.id == gid) {
                grp.collapsed = true;
            }
            return;
        }

        let gid = self.next_group_id;
        self.next_group_id += 1;
        let trigger_pos = self
            .pins
            .iter()
            .find(|p| p.id == trigger_pin_id)
            .and_then(|p| p.initial_pos);

        // 将当前所有未分组贴图（至少包含触发的那张）一起收纳进该叠放卡片
        let mut count = 0usize;
        for pin in &mut self.pins {
            if pin.group_id.is_none() {
                pin.group_id = Some(gid);
                count += 1;
            }
        }
        if count > 0 {
            self.pin_groups.push(PinGroup {
                id: gid,
                name: format!("贴图组 #{gid}"),
                collapsed: true,
                always_on_top: true,
                active_idx: 0,
                pos: trigger_pos,
            });
            self.set_toast(format!("已将 {count} 张贴图收纳为叠放卡片"));
        }
    }

    fn cleanup_empty_groups(&mut self) {
        self.pin_groups
            .retain(|g| self.pins.iter().any(|p| p.group_id == Some(g.id)));
    }

    fn record_history(&mut self, img: &RgbaImage, source: HistorySource) {
        if let Err(e) = self.history_store.record(img, source, &self.config.history) {
            tracing::warn!("写入历史记录失败: {e}");
        }
    }

    fn handle_commands(&mut self, ctx: &egui::Context) {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                AppCommand::TriggerCapture(mode) => {
                    self.begin_capture(ctx, mode);
                }
                AppCommand::PinFromClipboard => match read_image_from_clipboard() {
                    Ok(img) => {
                        self.record_history(&img, HistorySource::Pin);
                        self.add_pin_image("剪贴板贴图", img, None);
                    }
                    Err(e) => {
                        self.set_toast(e);
                    }
                },
                AppCommand::ToggleDock => {
                    self.dock_visible = !self.dock_visible;
                }
                AppCommand::OpenSettings => {
                    self.settings_open = true;
                }
                AppCommand::OpenHistory => {
                    self.history_win.open = true;
                }
                AppCommand::ReloadHotkeys => {
                    self.tray_service.reload_hotkeys(&self.config.hotkeys);
                }
                AppCommand::DisablePinClickThrough => {
                    disable_all_click_through(&mut self.pins);
                    self.set_toast("已解除所有贴图的鼠标穿透");
                }
                AppCommand::Quit => {
                    let _ = self.config.save();
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
    }

    fn handle_overlay_action(&mut self, ctx: &egui::Context, action: OverlayAction) {
        match action {
            OverlayAction::Cancel => {
                self.close_capture_session();
            }
            OverlayAction::CopyToClipboard => {
                let Some(session) = &mut self.capture_session else {
                    return;
                };
                let Some(sel) = session.selection else {
                    session.set_toast("请先框选截图区域");
                    return;
                };
                let final_img = rasterize_capture_with_watermark(
                    &session.base_image,
                    sel,
                    &session.annotations.items,
                    Some(&session.watermark),
                );
                let hist_src = if session.mode == CaptureMode::FullScreen {
                    HistorySource::FullScreen
                } else {
                    HistorySource::Region
                };
                match write_image_to_clipboard(&final_img) {
                    Ok(()) => {
                        self.close_capture_session();
                        self.record_history(&final_img, hist_src);
                        self.set_toast("已复制到系统剪贴板");
                    }
                    Err(e) => {
                        let fallback = AppConfig::crash_recovery_dir().join(format!(
                            "clipboard_fallback_{}.png",
                            chrono::Local::now().format("%Y%m%d_%H%M%S")
                        ));
                        let _ = save_image_to_file(
                            &final_img,
                            &fallback,
                            crate::core::config::ImageFormatConfig::Png,
                            95,
                        );
                        session.set_toast(format!("{e}，已暂存副本并请使用「保存」"));
                    }
                }
            }
            OverlayAction::SaveQuickOrDialog { quick } => {
                let Some(session) = &mut self.capture_session else {
                    return;
                };
                let Some(sel) = session.selection else {
                    session.set_toast("请先框选截图区域");
                    return;
                };
                let final_img = rasterize_capture_with_watermark(
                    &session.base_image,
                    sel,
                    &session.annotations.items,
                    Some(&session.watermark),
                );
                let hist_src = if session.mode == CaptureMode::FullScreen {
                    HistorySource::FullScreen
                } else {
                    HistorySource::Region
                };
                if quick {
                    let path = self.config.generate_save_path(None);
                    match save_image_to_file(
                        &final_img,
                        &path,
                        self.config.save.default_format,
                        self.config.save.jpg_quality,
                    ) {
                        Ok(()) => {
                            self.close_capture_session();
                            self.record_history(&final_img, hist_src);
                            self.set_toast(format!("已保存: {}", path.display()));
                        }
                        Err(e) => session.set_toast(e),
                    }
                } else {
                    let default_path = self.config.generate_save_path(None);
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
                        match save_image_to_file(
                            &final_img,
                            &path,
                            fmt,
                            self.config.save.jpg_quality,
                        ) {
                            Ok(()) => {
                                self.close_capture_session();
                                self.record_history(&final_img, hist_src);
                                self.set_toast(format!("已保存: {}", path.display()));
                            }
                            Err(e) => session.set_toast(e),
                        }
                    }
                }
            }
            OverlayAction::PinSelection => {
                let Some(session) = &mut self.capture_session else {
                    return;
                };
                let Some(sel) = session.selection else {
                    session.set_toast("请先框选截图区域");
                    return;
                };
                let final_img = rasterize_capture_with_watermark(
                    &session.base_image,
                    sel,
                    &session.annotations.items,
                    Some(&session.watermark),
                );
                let pin_pos = Some([
                    session.virtual_rect.x + sel.x,
                    session.virtual_rect.y + sel.y,
                ]);
                self.close_capture_session();
                self.record_history(&final_img, HistorySource::Pin);
                self.add_pin_image("截图贴图", final_img, pin_pos);
            }
            OverlayAction::RunOcr => {
                let Some(session) = &mut self.capture_session else {
                    return;
                };
                let Some(sel) = session.selection else {
                    session.set_toast("请先框选识别区域");
                    return;
                };
                let img = rasterize_capture_with_watermark(
                    &session.base_image,
                    sel,
                    &session.annotations.items,
                    None,
                );
                self.ocr_win.language = self.config.ocr.preferred_language.clone();
                self.ocr_win.open_for_image(ctx, img, true);
            }
            OverlayAction::StartScrollCapture => {
                let Some(session) = &self.capture_session else {
                    return;
                };
                let Some(sel) = session.selection else {
                    return;
                };
                let vrect = session.virtual_rect;
                self.close_capture_session();
                self.scroll_session = Some(ScrollCaptureSession::start_new(vrect, sel));
            }
        }
    }
}

impl eframe::App for FlashCapApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_commands(ctx);

        // 延迟触发截图（确保自身小窗口/贴图已隐藏并刷新桌面合成）
        if let Some((mode, target_time)) = self.pending_capture {
            let now = Instant::now();
            if now >= target_time {
                self.pending_capture = None;
                self.execute_capture_now(mode);
            } else {
                ctx.request_repaint_after(target_time - now);
            }
        }

        // 驱动自动滚动长截图采集步进
        if let Some(scroll) = &mut self.scroll_session {
            step_scroll_capture_logic(ctx, scroll);
        }

        // 控制主视口显示/隐藏；当主视口隐藏但存在子视口时请求后台绘制
        ctx.send_viewport_cmd(ViewportCommand::Visible(self.dock_visible));
        if !self.dock_visible
            && (self.capture_session.is_some()
                || self.scroll_session.is_some()
                || !self.pins.is_empty()
                || self.settings_open
                || self.ocr_win.open
                || self.history_win.open)
        {
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        if ctx.input(|i| i.viewport().close_requested()) && self.dock_visible {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.dock_visible = false;
        }

        let toast_str = self
            .status_toast
            .as_ref()
            .filter(|(_, ts)| ts.elapsed().as_secs_f32() < 3.0)
            .map(|(s, _)| s.clone());

        // 1. 可折叠悬浮小窗口（主视口）
        render_floating_dock(
            ui,
            &mut self.config,
            &mut self.dock_visible,
            self.tray_service.has_hotkey_conflicts(),
            toast_str.as_deref(),
            &self.cmd_tx,
        );

        // 2. 全屏截图与原地标注覆盖层
        if let Some(mut session) = self.capture_session.take() {
            let action =
                render_capture_overlay(&ctx, &mut session, &mut self.overlay_ui, &self.config);
            self.capture_session = Some(session);
            if let Some(act) = action {
                self.handle_overlay_action(&ctx, act);
            }
        }

        // 3. 滚动长截图控制条与接缝校准预览
        if let Some(mut scroll) = self.scroll_session.take() {
            let act = render_scroll_capture_ui(&ctx, &mut scroll);
            match act {
                Some(ScrollAction::Cancel) => {
                    self.scroll_session = None;
                }
                Some(ScrollAction::FinishToEditor(img)) => {
                    self.scroll_session = None;
                    self.record_history(&img, HistorySource::ScrollLong);
                    self.open_editor_with_image(img, CaptureMode::RegionOrWindow);
                }
                Some(ScrollAction::FinishCopy(img)) => {
                    self.scroll_session = None;
                    self.record_history(&img, HistorySource::ScrollLong);
                    match write_image_to_clipboard(&img) {
                        Ok(()) => self.set_toast("滚动长截图已复制到剪贴板"),
                        Err(e) => self.set_toast(e),
                    }
                }
                None => {
                    self.scroll_session = Some(scroll);
                }
            }
        }

        // 4. 独立多贴图置顶与叠放卡片分组
        let pins_visible = !self.pins_hidden_for_capture;
        if let Some(pin_action) = render_pin_windows(
            &ctx,
            &mut self.pins,
            &mut self.pin_groups,
            &self.config,
            pins_visible,
        ) {
            match pin_action {
                PinAction::Close(id) => {
                    self.pins.retain(|p| p.id != id);
                    self.cleanup_empty_groups();
                }
                PinAction::CloseAll => {
                    self.pins.clear();
                    self.pin_groups.clear();
                }
                PinAction::RunOcr(img) => {
                    self.ocr_win.language = self.config.ocr.preferred_language.clone();
                    self.ocr_win
                        .open_for_image(&ctx, (*img).clone(), self.capture_session.is_some());
                }
                PinAction::CollapseIntoGroup(pin_id) => {
                    self.collapse_pins_into_group(pin_id);
                }
                PinAction::Ungroup(pin_id) => {
                    if let Some(p) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                        p.group_id = None;
                    }
                    self.cleanup_empty_groups();
                }
                PinAction::CloseGroup(gid) => {
                    self.pins.retain(|p| p.group_id != Some(gid));
                    self.pin_groups.retain(|g| g.id != gid);
                }
                PinAction::DisbandGroup(gid) => {
                    for p in &mut self.pins {
                        if p.group_id == Some(gid) {
                            p.group_id = None;
                        }
                    }
                    self.pin_groups.retain(|g| g.id != gid);
                }
                PinAction::Toast(msg) => {
                    self.set_toast(msg);
                }
            }
        }

        // 5. 本地 OCR 结果窗口
        if let Some(ocr_act) = render_ocr_window(&ctx, &mut self.ocr_win) {
            match ocr_act {
                OcrAction::AppendAsTextAnnotation(text) => {
                    if let Some(session) = &mut self.capture_session {
                        let pos = session
                            .selection
                            .map(|s| PixelPoint::new(s.x + 16.0, s.y + 16.0))
                            .unwrap_or_else(|| PixelPoint::new(40.0, 40.0));
                        let item_res = session.annotations.add_item(AnnotationKind::Text {
                            pos,
                            text,
                            font_size: session.tool_style.font_size,
                            color: session.tool_style.color,
                            bg_color: Some(RgbaColor::BLACK.with_alpha(180)),
                        });
                        if let Err(e) = item_res {
                            session.set_toast(e);
                        } else {
                            session.set_toast("已将 OCR 文本追加为文字标注");
                        }
                    }
                }
                OcrAction::Toast(msg) => {
                    self.set_toast(msg);
                }
            }
        }

        // 6. 历史记录与回收站窗口
        if let Some(hist_act) = render_history_window(
            &ctx,
            &mut self.history_win,
            &mut self.history_store,
            &self.config,
        ) {
            match hist_act {
                HistoryAction::ReEdit(img) => {
                    self.close_capture_session();
                    self.open_editor_with_image(img, CaptureMode::RegionOrWindow);
                }
                HistoryAction::Pin(img) => {
                    self.add_pin_image("历史贴图", img, None);
                }
                HistoryAction::RunOcr(img) => {
                    self.ocr_win.language = self.config.ocr.preferred_language.clone();
                    self.ocr_win.open_for_image(&ctx, img, false);
                }
                HistoryAction::Toast(msg) => {
                    self.set_toast(msg);
                }
            }
        }

        // 7. 设置中心窗口
        render_settings_window(
            &ctx,
            &mut self.settings_open,
            &mut self.config,
            &self.tray_service.hotkey_statuses,
            &self.cmd_tx,
        );
    }
}
