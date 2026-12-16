use crate::core::annotation::{
    AnnotationKind, AnnotationStore, AnnotationTool, PixelPoint, PixelRect, RgbaColor,
};
use crate::core::config::{AppConfig, RecordFormat};
use crate::core::history::{HistorySource, HistoryStore};
use crate::core::rasterizer::{rasterize_capture_with_watermark, save_image_to_file};
use crate::core::recorder::{RecordEvent, RecordOptions, RecordRegion, RecorderHandle};
use crate::core::recordings::RecordingStore;
use crate::core::state::{
    AppCommand, CaptureMode, CaptureSession, RecordPresetPlacement, ToolStyle,
};
use crate::platform::capture::{capture_desktop_snapshot, monitor_region_at_cursor};
use crate::platform::clipboard::{
    last_copied_image, read_image_from_clipboard, write_image_to_clipboard,
};
use crate::platform::startup::relaunch_elevated;
use crate::platform::windows_util::SingleInstanceGuard;
use crate::ui::capture_overlay::{CaptureOverlayUi, OverlayAction, render_capture_overlay};
use crate::ui::floating_dock::render_floating_dock;
use crate::ui::ocr_win::{OcrAction, OcrWindowState, render_ocr_window};
use crate::ui::pin_window::{
    MAX_PIN_WINDOWS, PinAction, PinGroup, PinItem, disable_all_click_through, render_pin_windows,
};
use crate::ui::record_win::{
    RECORD_BORDER_TITLE, RecordControlAction, RecordScopeChoice, RecordSetupAction,
    RecordSetupInfo, render_record_border, render_record_control_bar, render_record_countdown,
    render_record_setup,
};
use crate::ui::scroll_win::{
    ScrollAction, ScrollCaptureSession, render_scroll_capture_ui, step_scroll_capture_logic,
};
use crate::ui::settings_win::{SettingsUiState, render_settings_window};
use crate::ui::theme::setup_fonts_and_style;
use crate::ui::tray::{TrayAndHotkeyService, set_hotkeys_suppressed};
use eframe::egui;
use egui::ViewportCommand;
use image::RgbaImage;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

/// 读取剪贴板图像；若系统剪贴板里的图像不可用（例如 RDP 会话被替换成临时文件格式），
/// 回退到 FlashCap 最近一次复制的图像。返回 `(图像, 是否使用了最近复制兜底)`。
fn read_clipboard_image_with_fallback() -> Result<(RgbaImage, bool), String> {
    match read_image_from_clipboard() {
        Ok(img) => Ok((img, false)),
        Err(system_err) => match last_copied_image() {
            Some(img) => Ok((img, true)),
            None => Err(system_err),
        },
    }
}

/// 覆盖层关闭后待弹出的「另存为」任务（下一帧再弹出，避免被置顶的全屏覆盖层遮挡）
struct PendingSaveAs {
    image: RgbaImage,
    hist_src: HistorySource,
    default_path: PathBuf,
}

/// 后台线程弹出系统保存对话框后的返回结果
struct SaveDialogOutcome {
    path: Option<PathBuf>,
    image: RgbaImage,
    hist_src: HistorySource,
}

pub struct FlashCapApp {
    /// 单实例锁；管理员重启时需先释放锁再启动新进程，故用 Option 保存。
    _single_instance: Option<SingleInstanceGuard>,
    config: AppConfig,
    cmd_rx: Receiver<AppCommand>,
    cmd_tx: Sender<AppCommand>,
    tray_service: TrayAndHotkeyService,

    dock_visible: bool,
    /// 上一次已发送给主视口的显示状态；仅在变化时发送 Visible，避免每帧重绘/闪烁。
    dock_visible_sent: Option<bool>,
    dock_hidden_for_capture: bool,
    pins_hidden_for_capture: bool,
    settings_open: bool,
    settings_ui: SettingsUiState,
    /// 打开设置前悬浮条可见时置位，关闭设置后恢复，避免工具条遮挡设置页。
    dock_restore_after_settings: bool,
    /// 录制倒计时/录制期间临时隐藏悬浮条，结束后恢复。
    dock_hidden_for_record: bool,
    /// 录制倒计时/录制期间临时隐藏贴图（遵循截图前的隐藏设置）。
    pins_hidden_for_record: bool,

    capture_session: Option<CaptureSession>,
    overlay_ui: CaptureOverlayUi,
    pending_capture: Option<(CaptureMode, Instant)>,
    /// 下一次进入覆盖层是否为「录制范围选择」模式
    capture_for_record: bool,
    /// 下一次录制覆盖层的固定尺寸预设。
    capture_record_preset: Option<(u32, u32)>,
    /// 覆盖层已关闭、等待弹出的「另存为」任务
    pending_save_as: Option<PendingSaveAs>,
    /// 后台「另存为」对话框结果接收端
    save_dialog_rx: Option<Receiver<SaveDialogOutcome>>,

    scroll_session: Option<ScrollCaptureSession>,
    ocr_win: OcrWindowState,
    history_store: HistoryStore,
    recording_store: RecordingStore,

    pins: Vec<PinItem>,
    pin_groups: Vec<PinGroup>,
    next_pin_id: u64,
    next_group_id: u64,
    status_toast: Option<(String, Instant)>,

    // v1.2 录制状态
    /// 范围选择面板是否打开
    record_setup_open: bool,
    /// 待开始录制：(参数, 开始时刻)。倒计时结束后真正启动后台线程。
    pending_record: Option<(RecordOptions, Instant)>,
    /// 正在进行中的录制句柄
    recorder: Option<RecorderHandle>,
    /// 录制区域与进度展示
    record_region: Option<RecordRegion>,
    record_frames: u64,
    record_elapsed: f32,
    /// 边界框连续设置「不被捕获」失败的帧数（窗口刚创建时 HWND 尚未就绪会短暂失败）
    record_border_exclude_failures: u8,
    /// 系统不支持捕获排除时彻底关闭边界框，避免它被录进视频
    record_border_suppressed: bool,
}

impl FlashCapApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        single_instance: SingleInstanceGuard,
        config: AppConfig,
        open_settings_on_start: bool,
    ) -> Self {
        crate::ui::theme::set_mode(config.ui.theme);
        setup_fonts_and_style(&cc.egui_ctx);

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let tray_service =
            TrayAndHotkeyService::init(&config.hotkeys, cmd_tx.clone(), cc.egui_ctx.clone());

        let mut dock_visible = config.ui.show_dock_on_startup;
        let mut settings_open = false;
        let mut settings_ui = SettingsUiState::default();
        let mut dock_restore_after_settings = false;
        if open_settings_on_start {
            settings_ui.prepare_open_system(&config);
            settings_open = true;
            if dock_visible {
                dock_visible = false;
                dock_restore_after_settings = true;
            }
        }
        let ocr_win = OcrWindowState::new(&config.ocr.preferred_language);
        let history_store = HistoryStore::load_default();
        let recording_store = RecordingStore::load_default();

        Self {
            _single_instance: Some(single_instance),
            dock_visible,
            dock_visible_sent: None,
            dock_hidden_for_capture: false,
            pins_hidden_for_capture: false,
            settings_open,
            settings_ui,
            dock_restore_after_settings,
            dock_hidden_for_record: false,
            pins_hidden_for_record: false,
            config,
            cmd_rx,
            cmd_tx,
            tray_service,
            capture_session: None,
            overlay_ui: CaptureOverlayUi::default(),
            pending_capture: None,
            capture_for_record: false,
            capture_record_preset: None,
            pending_save_as: None,
            save_dialog_rx: None,
            scroll_session: None,
            ocr_win,
            history_store,
            recording_store,
            pins: Vec::new(),
            pin_groups: Vec::new(),
            next_pin_id: 1,
            next_group_id: 1,
            status_toast: None,
            record_setup_open: false,
            pending_record: None,
            recorder: None,
            record_region: None,
            record_frames: 0,
            record_elapsed: 0.0,
            record_border_exclude_failures: 0,
            record_border_suppressed: false,
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        let s = msg.into();
        tracing::info!("{s}");
        self.status_toast = Some((s, Instant::now()));
    }

    /// 生成录制输出路径（复用保存目录与文件名模板，替换为视频扩展名）
    fn record_output_path(&self, format: RecordFormat) -> std::path::PathBuf {
        self.config.generate_output_path(format.extension())
    }

    /// 录制开始前收起本应用的工具条/贴图，避免它们被录进画面（遵循截图前的隐藏设置）。
    fn hide_windows_for_recording(&mut self) {
        if self.config.capture.hide_dock_before_capture && self.dock_visible {
            self.dock_visible = false;
            self.dock_hidden_for_record = true;
        }
        if self.config.capture.hide_pins_before_capture && !self.pins.is_empty() {
            self.pins_hidden_for_record = true;
        }
    }

    /// 录制取消、失败或结束后恢复此前由录制临时隐藏的窗口。
    fn restore_windows_after_recording(&mut self) {
        if self.dock_hidden_for_record {
            self.dock_hidden_for_record = false;
            self.dock_visible = true;
        }
        self.pins_hidden_for_record = false;
    }

    /// 依据范围选择，准备录制参数并进入 3 秒倒计时
    fn prepare_record(&mut self, scope: RecordScopeChoice, selection: Option<RecordRegion>) {
        if self.recorder.is_some() || self.pending_record.is_some() {
            self.set_toast("已有录制正在进行");
            return;
        }

        let region = match scope {
            RecordScopeChoice::Selection => match selection {
                Some(r) => r,
                None => {
                    self.set_toast("请先框选录制区域");
                    return;
                }
            },
            RecordScopeChoice::CurrentMonitor | RecordScopeChoice::AllMonitors => {
                let all = scope == RecordScopeChoice::AllMonitors;
                match monitor_region_at_cursor(all) {
                    Ok(r) => r,
                    Err(e) => {
                        self.set_toast(e);
                        return;
                    }
                }
            }
        };

        let format = self.config.record.format;
        let (fps, max_secs) = if format == RecordFormat::Gif {
            (
                self.config.record.fps.min(20),
                self.config.record.gif_max_duration_secs,
            )
        } else {
            (self.config.record.fps, self.config.record.max_duration_secs)
        };

        let opts = RecordOptions {
            region,
            fps,
            format,
            output_path: self.record_output_path(format),
            max_duration_secs: max_secs,
            capture_system_audio: format == RecordFormat::Mp4
                && self.config.record.capture_system_audio,
            capture_microphone: format == RecordFormat::Mp4
                && self.config.record.capture_microphone,
        };
        // 开始倒计时即收起设置中心与本应用工具条，避免录制画面里出现 FlashCap 自己的界面。
        self.record_setup_open = false;
        if self.settings_open {
            self.settings_ui.stop_media_playback();
            self.settings_open = false;
            if self.dock_restore_after_settings {
                self.dock_restore_after_settings = false;
                self.dock_visible = true;
            }
        }
        self.hide_windows_for_recording();
        self.pending_record = Some((opts, Instant::now() + Duration::from_secs(3)));
        self.set_toast("录制将在 3 秒后开始，可点击倒计时窗口取消");
    }

    /// 按常用视频尺寸预设进入鼠标定位覆盖层，点击确认位置后再开始倒计时。
    fn prepare_record_fixed_size(&mut self, ctx: &egui::Context, width: u32, height: u32) {
        if self.recorder.is_some() || self.pending_record.is_some() {
            self.set_toast("已有录制正在进行");
            return;
        }
        self.capture_for_record = true;
        self.capture_record_preset = Some((width.max(2), height.max(2)));
        self.begin_capture(ctx, CaptureMode::RegionOrWindow);
    }

    /// 倒计时到点后真正启动后台录制线程
    fn launch_recorder(&mut self, opts: RecordOptions) {
        let region = opts.region;
        match RecorderHandle::start(opts) {
            Ok(handle) => {
                self.record_region = Some(region);
                self.record_frames = 0;
                self.record_elapsed = 0.0;
                self.record_border_exclude_failures = 0;
                self.record_border_suppressed = false;
                self.recorder = Some(handle);
                self.set_toast("已开始屏幕录制，悬浮控制条可暂停或结束");
            }
            Err(e) => {
                self.restore_windows_after_recording();
                self.set_toast(e);
            }
        }
    }

    /// 轮询后台录制事件，处理进度 / 完成 / 失败
    fn poll_recorder(&mut self) {
        let mut events = Vec::new();
        if let Some(rec) = &self.recorder {
            while let Some(ev) = rec.poll_event() {
                events.push(ev);
            }
        }
        // 线程已退出说明所有事件都已入队并被上面排空；即便线程异常退出（无 Finished 事件）
        // 也要回收句柄，避免悬浮控制条永久卡住。
        let thread_exited = self
            .recorder
            .as_ref()
            .map(|r| r.is_finished())
            .unwrap_or(false);
        let mut finished = thread_exited;
        let mut saw_terminal = false;
        for ev in events {
            match ev {
                RecordEvent::Started => {}
                RecordEvent::Progress {
                    frames,
                    elapsed_secs,
                } => {
                    self.record_frames = frames;
                    self.record_elapsed = elapsed_secs;
                }
                RecordEvent::Warning(warning) => {
                    self.set_toast(warning);
                }
                RecordEvent::Finished {
                    path,
                    frames,
                    bytes,
                } => {
                    let mb = bytes as f32 / 1024.0 / 1024.0;
                    self.set_toast(format!(
                        "录制完成：{} 帧 · {:.1} MB · {}",
                        frames,
                        mb,
                        path.display()
                    ));
                    tracing::info!(
                        "录制完成 path={} frames={} bytes={}",
                        path.display(),
                        frames,
                        bytes
                    );
                    let fps = if self.config.record.format == RecordFormat::Gif {
                        self.config.record.fps.min(20)
                    } else {
                        self.config.record.fps
                    }
                    .max(1);
                    let duration = if self.record_elapsed > 0.1 {
                        self.record_elapsed
                    } else {
                        frames as f32 / fps as f32
                    };
                    if let Err(e) = self.recording_store.record_file(&path, frames, duration) {
                        tracing::warn!("写入录屏文件索引失败: {e}");
                    }
                    finished = true;
                    saw_terminal = true;
                }
                RecordEvent::Failed(e) => {
                    self.set_toast(format!("录制失败: {e}"));
                    finished = true;
                    saw_terminal = true;
                }
            }
        }
        if finished {
            if thread_exited && !saw_terminal {
                self.set_toast("录制线程已结束但未生成文件，请重试");
            }
            if let Some(rec) = self.recorder.take() {
                rec.join();
            }
            self.record_region = None;
            self.restore_windows_after_recording();
        }
    }

    fn begin_capture(&mut self, ctx: &egui::Context, mode: CaptureMode) {
        if self.capture_session.is_some()
            || self.pending_capture.is_some()
            || self.scroll_session.is_some()
        {
            self.capture_for_record = false;
            self.capture_record_preset = None;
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

    /// 进入「录制范围选择」覆盖层：单击识别到的窗口或拖动框选区域后直接开始录制
    fn begin_record_capture(&mut self, ctx: &egui::Context) {
        self.capture_for_record = true;
        self.begin_capture(ctx, CaptureMode::RegionOrWindow);
    }

    fn execute_capture_now(&mut self, mode: CaptureMode) {
        let record_select = self.capture_for_record;
        self.capture_for_record = false;
        let record_preset = self.capture_record_preset.take();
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
                let record_preset =
                    record_preset.map(|(width, height)| RecordPresetPlacement { width, height });
                self.overlay_ui.reset();
                self.capture_session = Some(CaptureSession {
                    mode,
                    virtual_rect: snap.virtual_rect,
                    monitors: snap.monitors,
                    windows: snap.windows,
                    base_image: snap.image,
                    selection: if is_fullscreen { Some(bounds) } else { None },
                    selection_confirmed: is_fullscreen,
                    window_detect_enabled: record_preset.is_none(),
                    hovered_window: None,
                    active_tool: AnnotationTool::Select,
                    tool_style: ToolStyle::default(),
                    annotations: AnnotationStore::new(),
                    text_draft: None,
                    watermark: self.config.watermark.clone(),
                    toast: None,
                    has_elevated_window_warning: snap.has_elevated_window_warning,
                    record_select,
                    record_preset,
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
        let virtual_rect =
            PixelRect::new(120.0, 80.0, w.clamp(640.0, 1400.0), h.clamp(420.0, 900.0));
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
            record_select: false,
            record_preset: None,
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

    fn spawn_save_as_dialog(&mut self, ctx: &egui::Context, pending: PendingSaveAs) {
        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new()
                .add_filter("PNG 图片", &["png"])
                .add_filter("JPG 图片", &["jpg", "jpeg"])
                .add_filter("WebP 图片", &["webp"]);
            if let Some(parent) = pending.default_path.parent() {
                dialog = dialog.set_directory(parent);
            }
            if let Some(name) = pending.default_path.file_name().and_then(|n| n.to_str()) {
                dialog = dialog.set_file_name(name);
            }
            let path = dialog.save_file();
            let _ = tx.send(SaveDialogOutcome {
                path,
                image: pending.image,
                hist_src: pending.hist_src,
            });
            repaint_ctx.request_repaint();
        });
        self.save_dialog_rx = Some(rx);
    }

    fn finish_save_as(&mut self, outcome: SaveDialogOutcome) {
        let Some(path) = outcome.path else {
            return; // 用户取消另存为
        };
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
        match save_image_to_file(&outcome.image, &path, fmt, self.config.save.jpg_quality) {
            Ok(()) => {
                self.record_history(&outcome.image, outcome.hist_src);
                self.set_toast(format!("已保存: {}", path.display()));
            }
            Err(e) => self.set_toast(e),
        }
    }

    fn handle_commands(&mut self, ctx: &egui::Context) {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                AppCommand::TriggerCapture(mode) => {
                    self.begin_capture(ctx, mode);
                }
                AppCommand::StartRecording => {
                    if self.recorder.is_some() || self.pending_record.is_some() {
                        self.set_toast("已有录制正在进行");
                    } else {
                        // 先展示录制范围与尺寸选项，用户选择后再进入选区 / 倒计时流程。
                        self.record_setup_open = true;
                    }
                }
                AppCommand::OpenRecordSetup => {
                    if self.recorder.is_some() || self.pending_record.is_some() {
                        self.set_toast("已有录制正在进行");
                    } else {
                        self.record_setup_open = true;
                    }
                }
                AppCommand::PinFromClipboard => match read_clipboard_image_with_fallback() {
                    Ok((img, fallback)) => {
                        self.record_history(&img, HistorySource::Pin);
                        self.add_pin_image("钉图", img, None);
                        self.set_toast(if fallback {
                            "系统剪贴板无图像，已使用 FlashCap 最近一次复制的图像钉图"
                        } else {
                            "已钉图到屏幕"
                        });
                    }
                    Err(e) => {
                        self.set_toast(e);
                    }
                },
                AppCommand::PasteToEditor => match read_clipboard_image_with_fallback() {
                    Ok((img, fallback)) => {
                        self.close_capture_session();
                        self.open_editor_with_image(img, CaptureMode::RegionOrWindow);
                        self.set_toast(if fallback {
                            "系统剪贴板无图像，已使用最近一次复制的图像进入编辑"
                        } else {
                            "已从剪贴板粘贴图像，可开始标注"
                        });
                    }
                    Err(e) => self.set_toast(e),
                },
                AppCommand::ToggleDock => {
                    if self.recorder.is_some() || self.pending_record.is_some() {
                        self.set_toast("录制中暂不可切换悬浮小窗口");
                    } else if self.settings_open {
                        // 悬浮条与设置页互斥：呼出悬浮条时一并收起设置页，避免非置顶设置页被盖住。
                        self.settings_ui.stop_media_playback();
                        self.settings_open = false;
                        self.dock_restore_after_settings = false;
                        self.dock_visible = true;
                        self.set_toast("已收起设置并显示悬浮小窗口");
                    } else {
                        self.dock_visible = !self.dock_visible;
                    }
                }
                AppCommand::OpenSettings => {
                    if self.recorder.is_some() || self.pending_record.is_some() {
                        self.set_toast("录制中暂不可打开设置");
                    } else if self.settings_open {
                        self.record_setup_open = false;
                        self.settings_ui.request_focus();
                    } else {
                        // 范围选择窗是置顶窗口；从托盘/悬浮条打开设置时让它让位。
                        self.record_setup_open = false;
                        self.settings_ui.prepare_open(&self.config);
                        if self.dock_visible {
                            // 悬浮条是置顶窗口，若保留会遮住设置页顶部与右上角控件。
                            self.dock_visible = false;
                            self.dock_restore_after_settings = true;
                        }
                        self.settings_open = true;
                    }
                }
                AppCommand::OpenFiles => {
                    if self.recorder.is_some() || self.pending_record.is_some() {
                        self.set_toast("录制中暂不可打开设置");
                    } else if self.settings_open {
                        self.record_setup_open = false;
                        self.settings_ui.focus_files();
                    } else {
                        self.record_setup_open = false;
                        self.settings_ui.prepare_open_files(&self.config);
                        if self.dock_visible {
                            self.dock_visible = false;
                            self.dock_restore_after_settings = true;
                        }
                        self.settings_open = true;
                    }
                }
                AppCommand::RelaunchElevated => {
                    if self.recorder.is_some() || self.pending_record.is_some() {
                        self.settings_ui.set_system_notice(
                            "录制进行中，暂不可以管理员身份重启".to_string(),
                            true,
                        );
                    } else {
                        self.settings_ui.stop_media_playback();
                        let _ = self.config.save();
                        self.record_setup_open = false;
                        // 先释放单实例锁，再拉起管理员进程；否则新进程会因旧锁已存在而直接退出。
                        let guard = self._single_instance.take();
                        drop(guard);
                        match relaunch_elevated() {
                            Ok(()) => {
                                ctx.send_viewport_cmd(ViewportCommand::Close);
                            }
                            Err(e) => {
                                self._single_instance = SingleInstanceGuard::try_acquire().ok();
                                self.settings_ui
                                    .set_system_notice(format!("无法以管理员身份重启：{e}"), true);
                            }
                        }
                    }
                }
                AppCommand::EditImage(img) => {
                    // 重新编辑：收起设置页并恢复悬浮条，再进入全屏标注编辑。
                    self.close_capture_session();
                    self.settings_ui.stop_media_playback();
                    self.settings_open = false;
                    if self.dock_restore_after_settings {
                        self.dock_restore_after_settings = false;
                        self.dock_visible = true;
                    }
                    self.open_editor_with_image(img, CaptureMode::RegionOrWindow);
                }
                AppCommand::PinImage(img) => {
                    self.add_pin_image("文件管理贴图", img, None);
                }
                AppCommand::RunOcrOnImage(img) => {
                    self.ocr_win.language = self.config.ocr.preferred_language.clone();
                    self.ocr_win.open_for_image(ctx, img, false);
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
                    // 覆盖层是置顶全屏窗口；若在当前帧同步弹出系统「另存为」对话框，
                    // 对话框会被压在覆盖层后面而主线程阻塞在模态循环里，表现为整机卡死。
                    // 先关闭覆盖层，下一帧等置顶窗口真正隐藏后，再在后台线程弹出对话框。
                    let default_path = self.config.generate_save_path(None);
                    self.close_capture_session();
                    self.pending_save_as = Some(PendingSaveAs {
                        image: final_img,
                        hist_src,
                        default_path,
                    });
                    ctx.request_repaint();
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
            OverlayAction::RecordSelection => {
                let Some(session) = &self.capture_session else {
                    return;
                };
                let Some(sel) = session.selection else {
                    self.set_toast("请先框选录制区域");
                    return;
                };
                let vrect = session.virtual_rect;
                let region = RecordRegion::new(
                    (vrect.x + sel.x).round() as i32,
                    (vrect.y + sel.y).round() as i32,
                    sel.w.max(2.0).round() as u32,
                    sel.h.max(2.0).round() as u32,
                );
                self.close_capture_session();
                self.prepare_record(RecordScopeChoice::Selection, Some(region));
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
        // 根窗口隐藏（悬浮条关闭）时 ui() 不会运行；在 logic() 同步热键抑制状态，
        // 避免关闭设置页后全局热键一直处于被抑制状态。
        set_hotkeys_suppressed(self.settings_open);

        // 轮询后台「另存为」对话框结果（非阻塞，避免主线程卡在模态循环里）
        if let Some(rx) = &self.save_dialog_rx {
            match rx.try_recv() {
                Ok(outcome) => {
                    self.save_dialog_rx = None;
                    self.finish_save_as(outcome);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.save_dialog_rx = None;
                }
            }
        }
        // 覆盖层关闭后的下一帧再弹出系统保存对话框
        if let Some(pending) = self.pending_save_as.take() {
            self.spawn_save_as_dialog(ctx, pending);
        }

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

        // 录制：倒计时到点后启动，并持续轮询后台进度
        if let Some((_, start_at)) = self.pending_record {
            let remaining = start_at.saturating_duration_since(Instant::now());
            ctx.request_repaint_after(remaining.min(Duration::from_millis(100)));
        }
        self.poll_recorder();

        // 控制主视口显示/隐藏：只在状态变化时发送。每帧发送 Visible / InnerSize 之类的
        // 视口命令会触发 winit 的 SetWindowPos + InvalidateRgn，透明浮层/分组卡片每帧整窗
        // 重绘，表现为持续闪烁与空转占 CPU。
        if self.dock_visible_sent != Some(self.dock_visible) {
            ctx.send_viewport_cmd(ViewportCommand::Visible(self.dock_visible));
            self.dock_visible_sent = Some(self.dock_visible);
        }
        if !self.dock_visible
            && (self.capture_session.is_some()
                || self.scroll_session.is_some()
                || !self.pins.is_empty()
                || self.settings_open
                || self.ocr_win.open
                || self.record_setup_open
                || self.pending_record.is_some()
                || self.recorder.is_some()
                || self.pending_save_as.is_some()
                || self.save_dialog_rx.is_some())
        {
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // 设置页打开期间暂停全局热键，避免在快捷键输入框中按键时触发截图/录制。
        set_hotkeys_suppressed(self.settings_open);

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

        // 1b. 录制范围选择面板（v1.2）
        if self.record_setup_open {
            let fmt_label = self.config.record.format.display_name();
            let fmt_ext = self.config.record.format.extension();
            let effective_fps = if self.config.record.format == RecordFormat::Gif {
                self.config.record.fps.min(20)
            } else {
                self.config.record.fps
            };
            let max_duration_secs = if self.config.record.format == RecordFormat::Gif {
                self.config.record.gif_max_duration_secs
            } else {
                self.config.record.max_duration_secs
            };
            let monitor_size = monitor_region_at_cursor(false)
                .map(|region| (region.width, region.height))
                .unwrap_or((1920, 1080));
            let info = RecordSetupInfo {
                format_label: fmt_label,
                format_ext: fmt_ext,
                fps: effective_fps,
                max_duration_secs,
                monitor_size,
                save_dir: self.config.save.default_dir.as_path(),
                hotkey: self.config.hotkeys.screen_record.as_str(),
            };
            let audio_before = (
                self.config.record.capture_system_audio,
                self.config.record.capture_microphone,
            );
            let setup_action = render_record_setup(
                &ctx,
                &mut self.record_setup_open,
                &info,
                &mut self.config.record,
            );
            let audio_after = (
                self.config.record.capture_system_audio,
                self.config.record.capture_microphone,
            );
            if audio_before != audio_after
                && let Err(e) = self.config.save()
            {
                self.set_toast(format!("保存录音设置失败: {e}"));
            }
            if let Some(action) = setup_action {
                match action {
                    RecordSetupAction::Start(RecordScopeChoice::Selection) => {
                        // 进入录制范围选择覆盖层：单击窗口或拖动框选区域后直接开始录制
                        self.begin_record_capture(&ctx);
                    }
                    RecordSetupAction::Start(scope) => self.prepare_record(scope, None),
                    RecordSetupAction::StartPreset { width, height } => {
                        self.prepare_record_fixed_size(&ctx, width, height);
                    }
                    RecordSetupAction::Cancel => {}
                    RecordSetupAction::OpenSettings => {
                        // 从范围选择窗跳到设置中心「屏幕录制」页调整参数。
                        self.record_setup_open = false;
                        if self.settings_open {
                            self.settings_ui.focus_record();
                        } else {
                            self.settings_ui.prepare_open_record(&self.config);
                            if self.dock_visible {
                                self.dock_visible = false;
                                self.dock_restore_after_settings = true;
                            }
                            self.settings_open = true;
                        }
                    }
                }
            }
        }

        // 1c. 录制倒计时（v1.2）
        if let Some((opts, start_at)) = &self.pending_record {
            let secs_left = start_at
                .saturating_duration_since(Instant::now())
                .as_secs_f32();
            let record_region = opts.region;
            if secs_left <= 0.0 {
                let opts = opts.clone();
                self.pending_record = None;
                self.launch_recorder(opts);
            } else if render_record_countdown(&ctx, secs_left, Some(record_region)) {
                self.pending_record = None;
                self.restore_windows_after_recording();
                self.set_toast("已取消录制");
            }
        }

        // 1d. 录制中悬浮控制条（v1.2）
        if self.recorder.is_some() {
            if let Some(region) = self.record_region {
                let paused = self
                    .recorder
                    .as_ref()
                    .map(|r| r.is_paused())
                    .unwrap_or(false);
                let ext = self.config.record.format.extension();
                if let Some(act) = render_record_control_bar(
                    &ctx,
                    region,
                    paused,
                    self.record_frames,
                    self.record_elapsed,
                    ext,
                ) {
                    match act {
                        RecordControlAction::TogglePause => {
                            if let Some(rec) = &self.recorder {
                                let next = !rec.is_paused();
                                rec.set_paused(next);
                                self.set_toast(if next {
                                    "录制已暂停"
                                } else {
                                    "录制已继续"
                                });
                            }
                        }
                        RecordControlAction::Stop => {
                            if let Some(rec) = &self.recorder {
                                rec.request_stop();
                                self.set_toast("正在结束录制并生成文件...");
                            }
                        }
                    }
                }
                // 控制条必须悬浮在录制区域上方；创建后的当帧立即设置窗口亲和性，
                // 让它从一开始就被排除在 GDI 录屏画面之外。
                let _ =
                    crate::platform::windows_util::exclude_window_from_capture("FlashCap 录制控制");

                // 区域边界框：悬浮在画面上标出录制范围，但本身绝不进入视频。
                // 每帧重试设置窗口亲和性，覆盖窗口刚创建、HWND 尚未就绪的那一帧；
                // 若持续失败（旧系统不支持），宁可彻底关掉边框也不让它被录进去。
                if !self.record_border_suppressed {
                    render_record_border(&ctx, region, paused);
                    if crate::platform::windows_util::exclude_window_from_capture(
                        RECORD_BORDER_TITLE,
                    ) {
                        self.record_border_exclude_failures = 0;
                    } else if self.record_border_exclude_failures.saturating_add(1) >= 40 {
                        self.record_border_suppressed = true;
                        self.set_toast("系统不支持隐藏录制边框，已自动关闭边界框");
                    } else {
                        self.record_border_exclude_failures += 1;
                    }
                }
            }
        }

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
                    // 与设置页「导出水印」保持一致：滚动长图直接复制也叠加水印。
                    let img = if self.config.watermark.enabled {
                        rasterize_capture_with_watermark(
                            &img,
                            PixelRect::new(0.0, 0.0, img.width() as f32, img.height() as f32),
                            &[],
                            Some(&self.config.watermark),
                        )
                    } else {
                        img
                    };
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
        let pins_visible = !(self.pins_hidden_for_capture || self.pins_hidden_for_record);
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
                    self.ocr_win.open_for_image(
                        &ctx,
                        (*img).clone(),
                        self.capture_session.is_some(),
                    );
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

        // 6. 设置中心窗口（历史截图与录屏已统一到「文件管理」页）
        let settings_was_open = self.settings_open;
        render_settings_window(
            &ctx,
            &mut self.settings_open,
            &mut self.settings_ui,
            &mut self.config,
            &self.tray_service.hotkey_statuses,
            &mut self.history_store,
            &mut self.recording_store,
            &self.cmd_tx,
        );
        if settings_was_open && !self.settings_open {
            // 关闭设置页时（无论悬浮条是否恢复）都要停止内置播放并解除热键抑制。
            // 悬浮条原本隐藏时根窗口不会进入下一帧 ui()，这里显式恢复热键并请求一帧。
            self.settings_ui.stop_media_playback();
            set_hotkeys_suppressed(false);
            ctx.request_repaint();
            if self.dock_restore_after_settings {
                self.dock_restore_after_settings = false;
                self.dock_visible = true;
                self.dock_visible_sent = Some(true);
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
        }
    }
}
