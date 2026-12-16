//! 设置中心「文件管理」页
//!
//! 统一管理截图历史与录屏文件：左侧文件列表 + 右侧预览/播放面板。
//! - 截图：内嵌预览，支持重新编辑、贴图、复制、OCR、另存为、回收站。
//! - 录屏：内嵌 H.264 MP4 / GIF 播放（`core::playback`），并支持调用系统播放器、
//!   打开所在文件夹、回收站。
//! - 回收站：截图与录屏统一展示，支持还原、彻底删除、清空。

use crate::core::config::{AppConfig, ImageFormatConfig};
use crate::core::history::{HistoryEntry, HistoryStore};
use crate::core::playback::{PlaybackEvent, PlaybackHandle};
use crate::core::rasterizer::save_image_to_file;
use crate::core::recordings::{RecordingEntry, RecordingStore};
use crate::core::state::AppCommand;
use crate::platform::clipboard::write_image_to_clipboard;
use crate::platform::windows_util::open_path_in_system;
use crate::ui::icons::{
    Icon, danger_icon_text_button, draw_icon, icon_text_button, icon_text_button_sized,
};
use crate::ui::theme;
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Align2, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Frame, Label, Layout,
    Margin, Pos2, Rect, Response, RichText, ScrollArea, Sense, Stroke, TextEdit, TextureHandle,
    TextureOptions, Ui, Vec2,
};
use image::RgbaImage;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

// ───────────────────────── 状态 ─────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum FilesFilter {
    All,
    Images,
    Videos,
    Trash,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum FileKey {
    Image(u64),
    Video(u64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfirmAction {
    DeleteImage(u64),
    DeleteVideo(u64),
    EmptyTrash,
}

#[derive(Clone)]
struct ConfirmState {
    action: ConfirmAction,
    text: String,
}

struct ActivePlayback {
    key: FileKey,
    handle: PlaybackHandle,
    texture: Option<TextureHandle>,
    current: u32,
    total: u32,
    width: u32,
    height: u32,
}

enum PreviewAction {
    Edit,
    Pin,
    Copy,
    Ocr,
    SaveAs,
    Trash,
    Restore,
    RequestDelete,
    RemoveRecord,
    Play,
    SystemPlay,
    OpenLocation,
    Stop,
}

/// 「文件管理」页的界面状态（由 `SettingsUiState` 持有，跨打开/关闭保留筛选与选中项）。
pub struct FilesUiState {
    filter: FilesFilter,
    query: String,
    selected: Option<FileKey>,
    preview_key: Option<FileKey>,
    preview_image: Option<RgbaImage>,
    preview_tex: Option<TextureHandle>,
    preview_error: Option<String>,
    playback: Option<ActivePlayback>,
    last_scanned_dir: Option<PathBuf>,
    confirm: Option<ConfirmState>,
    notice: Option<(String, bool, Instant)>,
}

impl Default for FilesUiState {
    fn default() -> Self {
        Self {
            filter: FilesFilter::All,
            query: String::new(),
            selected: None,
            preview_key: None,
            preview_image: None,
            preview_tex: None,
            preview_error: None,
            playback: None,
            last_scanned_dir: None,
            confirm: None,
            notice: None,
        }
    }
}

impl FilesUiState {
    /// 打开设置窗口时调用：停止播放、清掉一次性提示，并触发一次文件扫描。
    pub fn prepare_open(&mut self) {
        self.stop_playback();
        self.confirm = None;
        self.notice = None;
        self.last_scanned_dir = None;
        self.reset_preview();
    }

    /// 离开文件管理页或关闭设置窗口时调用。
    pub fn stop_playback(&mut self) {
        if let Some(mut playback) = self.playback.take() {
            playback.handle.stop();
        }
    }

    fn reset_preview(&mut self) {
        self.stop_playback();
        self.preview_key = None;
        self.preview_image = None;
        self.preview_tex = None;
        self.preview_error = None;
    }

    fn set_selected(&mut self, key: Option<FileKey>) {
        if self.selected != key {
            self.selected = key;
            self.reset_preview();
            self.confirm = None;
        }
    }

    fn notify(&mut self, message: impl Into<String>, error: bool) {
        self.notice = Some((message.into(), error, Instant::now()));
    }
}

// ───────────────────────── 列表模型 ─────────────────────────

#[derive(Clone)]
enum FileItem {
    Image(HistoryEntry),
    Video(RecordingEntry),
}

impl FileItem {
    fn key(&self) -> FileKey {
        match self {
            FileItem::Image(e) => FileKey::Image(e.id),
            FileItem::Video(e) => FileKey::Video(e.id),
        }
    }

    fn created_at(&self) -> i64 {
        match self {
            FileItem::Image(e) => e.created_at,
            FileItem::Video(e) => e.created_at,
        }
    }

    fn id(&self) -> u64 {
        match self {
            FileItem::Image(e) => e.id,
            FileItem::Video(e) => e.id,
        }
    }

    fn file_name(&self) -> String {
        match self {
            FileItem::Image(e) => e.image_file.clone(),
            FileItem::Video(e) => video_file_name(e),
        }
    }

    fn meta_line(&self) -> String {
        match self {
            FileItem::Image(e) => {
                format!("{} · {}×{}", e.display_time, e.width, e.height)
            }
            FileItem::Video(e) => format!(
                "{} · {} · {}",
                e.display_time,
                e.format.to_ascii_uppercase(),
                format_bytes(e.size_bytes)
            ),
        }
    }

    fn tooltip(&self) -> String {
        match self {
            FileItem::Image(e) => format!(
                "{}\n来源：{} · {} · {}×{}\n归档时间：{}",
                e.image_file,
                e.source.label(),
                if e.trashed { "回收站" } else { "截图" },
                e.width,
                e.height,
                e.display_time
            ),
            FileItem::Video(e) => format!(
                "{}\n位置：{}\n{} · {} · {}",
                video_file_name(e),
                e.file_path.display(),
                if e.trashed { "回收站" } else { "录屏" },
                e.format.to_ascii_uppercase(),
                e.display_time
            ),
        }
    }

    fn matches(&self, query: &str) -> bool {
        let haystack = match self {
            FileItem::Image(e) => format!(
                "{} {} {} {}×{}",
                e.image_file,
                e.display_time,
                e.source.label(),
                e.width,
                e.height
            ),
            FileItem::Video(e) => format!(
                "{} {} {} {}",
                video_file_name(e),
                e.file_path.display(),
                e.display_time,
                e.format
            ),
        };
        haystack.to_ascii_lowercase().contains(query)
    }
}

fn video_file_name(entry: &RecordingEntry) -> String {
    entry
        .file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| entry.file_path.display().to_string())
}

fn collect_items(
    filter: FilesFilter,
    query: &str,
    history: &HistoryStore,
    recordings: &RecordingStore,
) -> Vec<FileItem> {
    let q = query.trim().to_ascii_lowercase();
    let mut items = Vec::new();
    let accept = |item: &FileItem| q.is_empty() || item.matches(&q);

    if matches!(filter, FilesFilter::All | FilesFilter::Images) {
        for entry in history.active_entries() {
            let item = FileItem::Image(entry.clone());
            if accept(&item) {
                items.push(item);
            }
        }
    }
    if matches!(filter, FilesFilter::All | FilesFilter::Videos) {
        for entry in recordings.active_entries() {
            let item = FileItem::Video(entry.clone());
            if accept(&item) {
                items.push(item);
            }
        }
    }
    if filter == FilesFilter::Trash {
        for entry in history.trashed_entries() {
            let item = FileItem::Image(entry.clone());
            if accept(&item) {
                items.push(item);
            }
        }
        for entry in recordings.trashed_entries() {
            let item = FileItem::Video(entry.clone());
            if accept(&item) {
                items.push(item);
            }
        }
    }

    items.sort_by(|a, b| {
        b.created_at()
            .cmp(&a.created_at())
            .then_with(|| b.id().cmp(&a.id()))
    });
    items
}

// ───────────────────────── 入口 ─────────────────────────

pub fn render_files_page(
    ui: &mut Ui,
    state: &mut FilesUiState,
    config: &AppConfig,
    history: &mut HistoryStore,
    recordings: &mut RecordingStore,
    cmd_tx: &Sender<AppCommand>,
) {
    // 首次进入 / 保存目录变化时扫描一次录屏目录；刷新按钮可手动重扫。
    if state.last_scanned_dir.as_deref() != Some(config.save.default_dir.as_path()) {
        if !config.save.default_dir.as_os_str().is_empty() {
            recordings.scan_dir(&config.save.default_dir);
        }
        state.last_scanned_dir = Some(config.save.default_dir.clone());
    }

    let img_active = history.active_entries().count();
    let vid_active = recordings.active_entries().count();
    let trash_count = history.trashed_entries().count() + recordings.trashed_entries().count();

    let old_filter = state.filter;
    let mut refresh_clicked = false;
    let mut clear_trash_clicked = false;

    // ── 工具栏：文件统计 + 筛选 / 搜索 / 清空回收站 ──
    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.label(
                    RichText::new("文件库")
                        .size(13.2)
                        .strong()
                        .color(theme::palette().text),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "截图 {img_active} · 录屏 {vid_active} · 回收站 {trash_count}"
                    ))
                    .size(11.4)
                    .color(theme::palette().text_dim),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    if icon_text_button_sized(ui, Icon::Refresh, "刷新", false, 78.0, 30.0)
                        .clicked()
                    {
                        refresh_clicked = true;
                    }
                });
            });
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                filter_tabs(ui, &mut state.filter, img_active, vid_active, trash_count);
                let _ = ui.add_sized(
                    [170.0, 30.0],
                    TextEdit::singleline(&mut state.query)
                        .hint_text("搜索文件名 / 日期 / 来源")
                        .margin(Margin::symmetric(9, 5))
                        .font(egui::TextStyle::Body)
                        .text_color(theme::palette().text)
                        .background_color(theme::palette().bg_inset),
                );
                if state.filter == FilesFilter::Trash
                    && trash_count > 0
                    && danger_icon_text_button(ui, Icon::Trash, "清空回收站").clicked()
                {
                    clear_trash_clicked = true;
                }
            });
        });
    ui.add_space(10.0);

    if refresh_clicked {
        let added = if config.save.default_dir.as_os_str().is_empty() {
            0
        } else {
            recordings.scan_dir(&config.save.default_dir)
        };
        state.last_scanned_dir = Some(config.save.default_dir.clone());
        // 允许重新读取当前选中的截图（例如文件曾被移走后又放回）。
        state.preview_key = None;
        state.preview_error = None;
        state.notify(
            if added > 0 {
                format!("已重新扫描：新增 {added} 个录屏文件")
            } else {
                "已刷新文件列表".to_string()
            },
            false,
        );
    }
    if clear_trash_clicked {
        state.confirm = Some(ConfirmState {
            action: ConfirmAction::EmptyTrash,
            text: "确认清空回收站？其中所有截图与录屏文件将被永久删除，无法恢复。".to_string(),
        });
    }
    if old_filter != state.filter {
        state.confirm = None;
        state.set_selected(None);
    }

    // ── 二次确认条 ──
    if let Some(confirm) = state.confirm.clone() {
        let mut do_confirm = false;
        let mut do_cancel = false;
        Frame::NONE
            .fill(blend_color(
                theme::palette().bg_surface,
                theme::palette().warning,
                0.07,
            ))
            .stroke(Stroke::new(
                1.0,
                blend_color(theme::palette().border_soft, theme::palette().warning, 0.34),
            ))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    draw_icon(
                        ui.painter(),
                        Rect::from_center_size(r.center(), Vec2::splat(16.0)),
                        Icon::Warning,
                        theme::palette().warning,
                        1.7,
                    );
                    ui.label(
                        RichText::new(&confirm.text)
                            .size(11.6)
                            .color(theme::palette().text),
                    );
                    if icon_text_button(ui, Icon::Close, "取消", false).clicked() {
                        do_cancel = true;
                    }
                    let label = if matches!(confirm.action, ConfirmAction::EmptyTrash) {
                        "确认清空"
                    } else {
                        "确认删除"
                    };
                    if danger_icon_text_button(ui, Icon::Trash, label).clicked() {
                        do_confirm = true;
                    }
                });
            });
        if do_cancel {
            state.confirm = None;
        }
        if do_confirm {
            state.stop_playback();
            let action = state.confirm.take().map(|c| c.action);
            let mut message: Option<(String, bool)> = None;
            match action {
                Some(ConfirmAction::DeleteImage(id)) => {
                    history.delete_permanently(id);
                    state.set_selected(None);
                    message = Some(("已彻底删除截图".to_string(), false));
                }
                Some(ConfirmAction::DeleteVideo(id)) => match recordings.delete_permanently(id) {
                    Ok(()) => {
                        state.set_selected(None);
                        message = Some(("已彻底删除录屏".to_string(), false));
                    }
                    Err(e) => message = Some((format!("删除录屏失败：{e}"), true)),
                },
                Some(ConfirmAction::EmptyTrash) => {
                    history.empty_trash();
                    let result = recordings.empty_trash();
                    state.set_selected(None);
                    message = Some(match result {
                        Ok(()) => ("回收站已清空".to_string(), false),
                        Err(e) => (format!("部分录屏文件未能删除：{e}"), true),
                    });
                }
                None => {}
            }
            if let Some((text, error)) = message {
                state.notify(text, error);
            }
        }
        ui.add_space(10.0);
    }

    // ── 操作结果提示 ──
    if let Some((notice, error, at)) = state.notice.clone() {
        let elapsed = at.elapsed();
        if elapsed < Duration::from_secs(4) {
            notice_bar(ui, &notice, error);
            ui.ctx()
                .request_repaint_after(Duration::from_secs(4).saturating_sub(elapsed));
            ui.add_space(10.0);
        } else {
            state.notice = None;
        }
    }

    // ── 构建当前筛选/搜索下的列表并校正选中项 ──
    let items = collect_items(state.filter, &state.query, history, recordings);
    let keys: Vec<FileKey> = items.iter().map(|i| i.key()).collect();
    if !state.selected.is_some_and(|k| keys.contains(&k)) {
        state.set_selected(keys.first().copied());
    }

    // ── 主区域：左列表 + 右预览/播放 ──
    let remaining = ui.available_height();
    let pane_h = (remaining - 28.0).max(160.0);
    let mut clicked: Option<FileKey> = None;

    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.set_min_height(pane_h);

            let avail_w = ui.available_width();
            let list_w = (avail_w * 0.38).clamp(180.0, 260.0);
            let preview_w = (avail_w - list_w - 25.0).max(160.0);

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                // 左侧文件列表
                ui.allocate_ui_with_layout(
                    Vec2::new(list_w, pane_h),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(list_w);
                        ui.set_min_height(pane_h);
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        ScrollArea::vertical()
                            .id_salt("files_list_scroll")
                            .max_height(pane_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                                if items.is_empty() {
                                    empty_files(ui, state.filter, state.query.trim());
                                } else {
                                    for item in &items {
                                        let selected = state.selected == Some(item.key());
                                        if file_row(ui, item, selected).clicked() {
                                            clicked = Some(item.key());
                                        }
                                    }
                                }
                            });
                    },
                );

                ui.add_space(12.0);
                let (divider, _) = ui.allocate_exact_size(Vec2::new(1.0, pane_h), Sense::hover());
                ui.painter().rect_filled(
                    divider,
                    CornerRadius::same(0),
                    theme::palette().border_soft,
                );
                ui.add_space(12.0);

                // 右侧预览 / 播放
                ui.allocate_ui_with_layout(
                    Vec2::new(preview_w, pane_h),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(preview_w);
                        ui.set_min_height(pane_h);
                        ui.spacing_mut().item_spacing = Vec2::ZERO;

                        if let Some(key) = clicked.take() {
                            state.set_selected(Some(key));
                        }
                        let selected_item = state
                            .selected
                            .and_then(|key| items.iter().find(|i| i.key() == key).cloned());

                        // 图像预览按需加载 + 纹理缓存
                        if let Some(FileItem::Image(entry)) = &selected_item {
                            let key = FileKey::Image(entry.id);
                            if state.preview_key != Some(key) {
                                state.preview_key = Some(key);
                                state.preview_tex = None;
                                state.preview_image = None;
                                state.preview_error = None;
                                match history.load_image(entry) {
                                    Ok(img) => state.preview_image = Some(img),
                                    Err(e) => state.preview_error = Some(e),
                                }
                            }
                            if state.preview_tex.is_none()
                                && let Some(img) = &state.preview_image
                            {
                                let size = [img.width() as usize, img.height() as usize];
                                let color = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                                state.preview_tex = Some(ui.ctx().load_texture(
                                    "files_preview_image",
                                    color,
                                    TextureOptions::LINEAR,
                                ));
                            }
                        }
                        // 播放事件轮询（仅在选中的录屏正在播放时消费）
                        poll_playback(ui.ctx(), state);

                        let mut action = None;
                        ScrollArea::vertical()
                            .id_salt("files_preview_scroll")
                            .max_height(pane_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing = Vec2::new(0.0, 8.0);
                                action = render_preview(ui, state, selected_item.as_ref(), pane_h);
                            });

                        if let Some(action) = action {
                            apply_preview_action(
                                action,
                                selected_item.as_ref(),
                                state,
                                config,
                                history,
                                recordings,
                                cmd_tx,
                                ui.ctx(),
                            );
                        }
                    },
                );
            });
        });
    // 释放尚未消费的选中点击（例如某帧列表点击后预览未渲染）
    if let Some(key) = clicked.take() {
        state.set_selected(Some(key));
    }
}

// ───────────────────────── 工具栏筛选 ─────────────────────────

fn filter_tabs(
    ui: &mut Ui,
    current: &mut FilesFilter,
    img_active: usize,
    vid_active: usize,
    trash_count: usize,
) -> bool {
    let options = [
        (
            FilesFilter::All,
            format!("全部 {}", img_active + vid_active),
        ),
        (FilesFilter::Images, format!("截图 {img_active}")),
        (FilesFilter::Videos, format!("录屏 {vid_active}")),
        (FilesFilter::Trash, format!("回收站 {trash_count}")),
    ];
    let font = FontId::proportional(12.0);
    let pad = 3.0;
    let h = 30.0;
    let p0 = ui.painter().clone();
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, label)| {
            p0.layout_no_wrap(label.clone(), font.clone(), Color32::WHITE)
                .size()
                .x
                + 20.0
        })
        .collect();
    let total_w: f32 =
        widths.iter().sum::<f32>() + pad * 2.0 + (options.len().saturating_sub(1) as f32) * 2.0;
    let (_, rect) = ui.allocate_space(Vec2::new(total_w, h));
    {
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(9), theme::palette().bg_inset);
        p.rect_stroke(
            rect,
            CornerRadius::same(9),
            Stroke::new(1.0, theme::palette().border_soft),
            egui::StrokeKind::Inside,
        );
    }
    let mut changed = false;
    let mut x = rect.min.x + pad;
    for (i, (value, label)) in options.iter().enumerate() {
        let w = widths[i];
        let seg = Rect::from_min_size(Pos2::new(x, rect.min.y + pad), Vec2::new(w, h - pad * 2.0));
        let id = ui.make_persistent_id(("files_filter_tab", i));
        let resp = ui
            .interact(seg, id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let selected = *current == *value;
        {
            let p = ui.painter();
            if selected {
                p.rect_filled(seg, CornerRadius::same(7), theme::palette().accent_soft);
                p.rect_stroke(
                    seg,
                    CornerRadius::same(7),
                    Stroke::new(1.0, theme::palette().accent_border),
                    egui::StrokeKind::Inside,
                );
            } else if resp.hovered() {
                p.rect_filled(seg, CornerRadius::same(7), theme::palette().bg_hover);
            }
            if resp.has_focus() {
                p.rect_stroke(
                    seg,
                    CornerRadius::same(7),
                    Stroke::new(
                        2.0,
                        if selected {
                            theme::palette().accent_focus
                        } else {
                            theme::palette().accent_focus
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
            }
            p.text(
                seg.center(),
                Align2::CENTER_CENTER,
                label.as_str(),
                font.clone(),
                if selected {
                    theme::palette().accent_hover
                } else if resp.hovered() {
                    theme::palette().text
                } else {
                    theme::palette().text_dim
                },
            );
        }
        if resp.clicked() {
            *current = *value;
            changed = true;
        }
        x += w + 2.0;
    }
    changed
}

// ───────────────────────── 文件列表 ─────────────────────────

fn file_row(ui: &mut Ui, item: &FileItem, selected: bool) -> Response {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 50.0), Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let focused = resp.has_focus();
    let trashed = match item {
        FileItem::Image(e) => e.trashed,
        FileItem::Video(e) => e.trashed,
    };
    let (tone, icon) = match item {
        FileItem::Image(_) => (theme::palette().accent_hover, Icon::Image),
        FileItem::Video(_) => (theme::palette().danger, Icon::Play),
    };

    {
        let p = ui.painter();
        let cr = CornerRadius::same(8);
        if selected {
            p.rect_filled(rect, cr, theme::palette().accent_soft);
            p.rect_filled(
                Rect::from_min_size(
                    Pos2::new(rect.min.x + 2.0, rect.center().y - 11.0),
                    Vec2::new(3.0, 22.0),
                ),
                CornerRadius::same(2),
                theme::palette().accent,
            );
        } else if pressed {
            p.rect_filled(rect, cr, theme::palette().bg_pressed);
        } else if hovered {
            p.rect_filled(rect, cr, theme::palette().bg_surface_hover);
        }
        if focused {
            p.rect_stroke(
                rect,
                cr,
                Stroke::new(1.0, theme::palette().accent_border),
                egui::StrokeKind::Inside,
            );
        }

        let badge = Rect::from_center_size(
            Pos2::new(rect.min.x + 22.0, rect.center().y),
            Vec2::splat(28.0),
        );
        p.rect_filled(
            badge,
            CornerRadius::same(7),
            blend_color(theme::palette().bg_surface, tone, 0.16),
        );
        draw_icon(
            p,
            Rect::from_center_size(badge.center(), Vec2::splat(15.0)),
            icon,
            tone,
            1.7,
        );

        let text_x = rect.min.x + 42.0;
        let text_w = (rect.max.x - text_x - 6.0).max(40.0);
        let title_color = if selected {
            theme::palette().text
        } else if trashed {
            theme::palette().text_dim
        } else {
            theme::palette().text
        };
        let title = p.layout_job(trunc_job(
            &item.file_name(),
            FontId::proportional(12.2),
            title_color,
            text_w,
        ));
        let meta = p.layout_job(trunc_job(
            &item.meta_line(),
            FontId::proportional(10.6),
            theme::palette().text_dim,
            text_w,
        ));
        let total_h = title.size().y + 2.0 + meta.size().y;
        let top = rect.center().y - total_h / 2.0;
        p.galley(Pos2::new(text_x, top), title.clone(), title_color);
        p.galley(
            Pos2::new(text_x, top + title.size().y + 2.0),
            meta,
            theme::palette().text_dim,
        );
    }

    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(item.tooltip())
}

fn empty_files(ui: &mut Ui, filter: FilesFilter, query: &str) {
    let (title, hint) = if !query.is_empty() {
        (
            format!("没有匹配「{query}」的文件"),
            "试试更短的关键词，或切换上方分类".to_string(),
        )
    } else {
        match filter {
            FilesFilter::All => (
                "还没有截图或录屏文件".to_string(),
                "截图完成后会写入历史库；录屏完成后会出现在这里".to_string(),
            ),
            FilesFilter::Images => (
                "暂无截图文件".to_string(),
                "截图并复制/保存后会自动归档到这里".to_string(),
            ),
            FilesFilter::Videos => (
                "暂无录屏文件".to_string(),
                "结束一次屏幕录制后，文件会出现在这里".to_string(),
            ),
            FilesFilter::Trash => (
                "回收站为空".to_string(),
                "删除的截图与录屏会先移入回收站，可随时还原".to_string(),
            ),
        }
    };
    ui.add_space(36.0);
    ui.vertical_centered(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
        draw_icon(
            ui.painter(),
            Rect::from_center_size(r.center(), Vec2::splat(26.0)),
            Icon::Folder,
            theme::palette().text_muted,
            1.8,
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new(title)
                .size(12.0)
                .color(theme::palette().text_dim),
        );
        ui.add_space(2.0);
        ui.add(
            Label::new(
                RichText::new(hint)
                    .size(10.8)
                    .color(theme::palette().text_muted),
            )
            .wrap(),
        );
    });
}

// ───────────────────────── 预览 / 播放 ─────────────────────────

fn render_preview(
    ui: &mut Ui,
    state: &FilesUiState,
    item: Option<&FileItem>,
    pane_h: f32,
) -> Option<PreviewAction> {
    let Some(item) = item else {
        ui.add_space(48.0);
        ui.vertical_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
            draw_icon(
                ui.painter(),
                Rect::from_center_size(r.center(), Vec2::splat(28.0)),
                Icon::Image,
                theme::palette().text_muted,
                1.8,
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new("选择左侧文件以查看或播放")
                    .size(12.0)
                    .color(theme::palette().text_dim),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new("截图与录屏文件都会显示在文件库中")
                    .size(10.8)
                    .color(theme::palette().text_muted),
            );
        });
        return None;
    };

    match item {
        FileItem::Image(entry) => render_image_preview(ui, state, entry, pane_h),
        FileItem::Video(entry) => render_video_preview(ui, state, entry, pane_h),
    }
}

fn render_image_preview(
    ui: &mut Ui,
    state: &FilesUiState,
    entry: &HistoryEntry,
    pane_h: f32,
) -> Option<PreviewAction> {
    let missing = state.preview_error.is_some();
    preview_header(
        ui,
        Icon::Image,
        theme::palette().accent_hover,
        &entry.image_file,
        &format!(
            "截图{} · {} · {}×{}",
            if entry.trashed { "（回收站）" } else { "" },
            entry.source.label(),
            entry.width,
            entry.height
        ),
    );
    ui.add_space(8.0);

    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        if missing {
            ui.label(
                RichText::new("历史图像文件已缺失或无法读取")
                    .size(11.6)
                    .color(theme::palette().warning),
            );
            if danger_icon_text_button(ui, Icon::Trash, "移除此失效记录").clicked() {
                action = Some(PreviewAction::RemoveRecord);
            }
        } else if entry.trashed {
            if icon_text_button(ui, Icon::Undo, "还原", true).clicked() {
                action = Some(PreviewAction::Restore);
            }
            if danger_icon_text_button(ui, Icon::Trash, "彻底删除").clicked() {
                action = Some(PreviewAction::RequestDelete);
            }
        } else {
            if icon_text_button(ui, Icon::Edit, "重新编辑", true).clicked() {
                action = Some(PreviewAction::Edit);
            }
            if icon_text_button(ui, Icon::Pin, "贴图", false).clicked() {
                action = Some(PreviewAction::Pin);
            }
            if icon_text_button(ui, Icon::Copy, "复制", false).clicked() {
                action = Some(PreviewAction::Copy);
            }
            if icon_text_button(ui, Icon::Ocr, "OCR", false).clicked() {
                action = Some(PreviewAction::Ocr);
            }
            if icon_text_button(ui, Icon::Save, "另存为", false).clicked() {
                action = Some(PreviewAction::SaveAs);
            }
            if icon_text_button(ui, Icon::Trash, "移入回收站", false).clicked() {
                action = Some(PreviewAction::Trash);
            }
        }
    });
    ui.add_space(6.0);

    if missing {
        ui.label(
            RichText::new("原始快照可能被手动删除或移动，可移除这条失效记录后继续管理其他文件。")
                .size(11.4)
                .color(theme::palette().text_dim),
        );
        return action;
    }

    // 图像预览：按可用宽高缩放，完整显示在预览区内
    let media_h = (pane_h - 215.0).clamp(130.0, 280.0);
    let max_w = ui.available_width();
    if let Some(tex) = &state.preview_tex {
        let img_w = entry.width.max(1) as f32;
        let img_h = entry.height.max(1) as f32;
        let scale = (max_w / img_w).min(media_h / img_h).min(1.0);
        let size = Vec2::new((img_w * scale).max(16.0), (img_h * scale).max(16.0));
        Frame::NONE
            .fill(theme::palette().bg_inset)
            .stroke(Stroke::new(1.0, theme::palette().border_soft))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(4.0);
                    ui.image((tex.id(), size));
                    ui.add_space(4.0);
                });
            });
    } else {
        ui.label(
            RichText::new("正在读取图像…")
                .size(11.6)
                .color(theme::palette().text_dim),
        );
    }

    ui.add_space(6.0);
    ui.add(
        Label::new(
            RichText::new(format!("归档时间：{}", entry.display_time))
                .size(11.2)
                .color(theme::palette().text_dim),
        )
        .wrap(),
    );
    if entry.trashed {
        ui.label(
            RichText::new("该截图在回收站中；还原后会回到截图库。")
                .size(10.8)
                .color(theme::palette().text_muted),
        );
    }
    action
}

fn render_video_preview(
    ui: &mut Ui,
    state: &FilesUiState,
    entry: &RecordingEntry,
    pane_h: f32,
) -> Option<PreviewAction> {
    let key = FileKey::Video(entry.id);
    let missing = !entry.file_path.exists();
    let playing = state.playback.as_ref().is_some_and(|p| p.key == key);
    let file_name = video_file_name(entry);

    preview_header(
        ui,
        Icon::Play,
        theme::palette().danger,
        &file_name,
        &format!(
            "录屏{} · {} · {}",
            if entry.trashed { "（回收站）" } else { "" },
            entry.format.to_ascii_uppercase(),
            entry.display_time
        ),
    );
    ui.add_space(8.0);

    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        if missing {
            ui.label(
                RichText::new("录屏文件已缺失或已被移动")
                    .size(11.6)
                    .color(theme::palette().warning),
            );
            if danger_icon_text_button(ui, Icon::Trash, "移除此失效记录").clicked() {
                action = Some(PreviewAction::RemoveRecord);
            }
        } else {
            if playing {
                if icon_text_button(ui, Icon::Stop, "停止", true).clicked() {
                    action = Some(PreviewAction::Stop);
                }
            } else if icon_text_button(ui, Icon::Play, "播放", true).clicked() {
                action = Some(PreviewAction::Play);
            }
            let sys = icon_text_button(ui, Icon::Play, "系统播放", false);
            let sys = sys.on_hover_text("调用系统默认播放器打开");
            if sys.clicked() {
                action = Some(PreviewAction::SystemPlay);
            }
            if icon_text_button(ui, Icon::Folder, "打开位置", false).clicked() {
                action = Some(PreviewAction::OpenLocation);
            }
            if entry.trashed {
                if icon_text_button(ui, Icon::Undo, "还原", false).clicked() {
                    action = Some(PreviewAction::Restore);
                }
                if danger_icon_text_button(ui, Icon::Trash, "彻底删除").clicked() {
                    action = Some(PreviewAction::RequestDelete);
                }
            } else if icon_text_button(ui, Icon::Trash, "移入回收站", false).clicked() {
                action = Some(PreviewAction::Trash);
            }
        }
    });
    ui.add_space(6.0);

    if missing {
        ui.label(
            RichText::new("文件可能已被移动或删除，可移除这条失效记录；不会影响其他文件。")
                .size(11.4)
                .color(theme::palette().text_dim),
        );
        return action;
    }

    let media_h = (pane_h - 235.0).clamp(100.0, 220.0);
    if playing {
        if let Some(playback) = &state.playback {
            if let Some(tex) = &playback.texture {
                let max_w = ui.available_width();
                let (fw, fh) = (playback.width.max(1) as f32, playback.height.max(1) as f32);
                let scale = (max_w / fw).min(media_h / fh).min(1.0);
                let size = Vec2::new((fw * scale).max(16.0), (fh * scale).max(16.0));
                Frame::NONE
                    .fill(theme::palette().bg_inset)
                    .stroke(Stroke::new(1.0, theme::palette().border_soft))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.add_space(4.0);
                            ui.image((tex.id(), size));
                            ui.add_space(4.0);
                        });
                    });
            } else {
                Frame::NONE
                    .fill(theme::palette().bg_inset)
                    .stroke(Stroke::new(1.0, theme::palette().border_soft))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_min_height(120.0);
                        ui.vertical_centered(|ui| {
                            ui.add_space(44.0);
                            ui.label(
                                RichText::new("正在准备播放…")
                                    .size(12.0)
                                    .color(theme::palette().text_dim),
                            );
                        });
                    });
            }
            ui.add_space(6.0);
            // 进度条 + 当前帧信息
            let fraction = if playback.total > 0 {
                (playback.current + 1) as f32 / playback.total as f32
            } else {
                0.0
            };
            progress_bar(ui, fraction);
            ui.add_space(4.0);
            let progress_text = if playback.total > 0 {
                format!(
                    "正在播放 · 第 {} / {} 帧",
                    playback.current + 1,
                    playback.total
                )
            } else {
                format!("正在播放 · 第 {} 帧", playback.current + 1)
            };
            ui.label(
                RichText::new(progress_text)
                    .size(11.0)
                    .color(theme::palette().text_dim),
            );
        }
    } else {
        let clicked_cover = video_cover(ui, &entry.format);
        if clicked_cover && action.is_none() {
            action = Some(PreviewAction::Play);
        }
        if entry.duration_secs > 0.0 {
            ui.label(
                RichText::new("点击封面或「播放」可在应用内播放（无音频，1× 速度）")
                    .size(10.8)
                    .color(theme::palette().text_muted),
            );
        }
    }

    ui.add_space(6.0);
    ui.add(
        Label::new(
            RichText::new(video_meta_line(entry))
                .size(11.2)
                .color(theme::palette().text_dim),
        )
        .wrap(),
    );
    ui.add_space(2.0);
    let path_text = format!("位置：{}", entry.file_path.display());
    let full_path = entry.file_path.display().to_string();
    let _ = truncated_text(
        ui,
        &path_text,
        ui.available_width().max(80.0),
        10.6,
        theme::palette().text_muted,
        Some(&full_path),
    );
    action
}

fn video_cover(ui: &mut Ui, format: &str) -> bool {
    let w = ui.available_width().max(120.0);
    let h = 140.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    {
        let p = ui.painter();
        let fill = if pressed {
            theme::palette().bg_pressed
        } else if hovered {
            theme::palette().bg_surface_hover
        } else {
            theme::palette().bg_inset
        };
        p.rect_filled(rect, CornerRadius::same(8), fill);
        p.rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(
                1.0,
                if hovered {
                    theme::palette().accent_border
                } else {
                    theme::palette().border_soft
                },
            ),
            egui::StrokeKind::Inside,
        );
        let circle = Pos2::new(rect.center().x, rect.center().y - 10.0);
        p.circle_filled(
            circle,
            24.0,
            blend_color(theme::palette().bg_surface, theme::palette().accent, 0.26),
        );
        p.circle_stroke(
            circle,
            24.0,
            Stroke::new(
                1.0,
                blend_color(theme::palette().border_soft, theme::palette().accent, 0.5),
            ),
        );
        draw_icon(
            p,
            Rect::from_center_size(circle, Vec2::splat(20.0)),
            Icon::Play,
            theme::palette().accent_hover,
            2.0,
        );
        p.text(
            Pos2::new(rect.center().x, rect.center().y + 34.0),
            Align2::CENTER_CENTER,
            format!("点击播放 · {}", format.to_ascii_uppercase()),
            FontId::proportional(11.6),
            theme::palette().text_dim,
        );
    }
    resp.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn progress_bar(ui: &mut Ui, fraction: f32) {
    let w = ui.available_width().max(80.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 6.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), theme::palette().bg_inset);
    let f = fraction.clamp(0.0, 1.0);
    if f > 0.0 {
        let fill = Rect::from_min_size(rect.min, Vec2::new((w * f).max(6.0), rect.height()));
        p.rect_filled(fill, CornerRadius::same(3), theme::palette().accent);
    }
}

fn preview_header(ui: &mut Ui, icon: Icon, tone: Color32, title: &str, subtitle: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(8),
            blend_color(theme::palette().bg_surface, tone, 0.16),
        );
        draw_icon(
            ui.painter(),
            Rect::from_center_size(rect.center(), Vec2::splat(17.0)),
            icon,
            tone,
            1.7,
        );
        ui.add_space(8.0);
        let text_w = ui.available_width().max(80.0);
        ui.vertical(|ui| {
            ui.set_width(text_w);
            ui.spacing_mut().item_spacing.y = 2.0;
            let title_resp = ui.add(
                Label::new(
                    RichText::new(title)
                        .size(13.0)
                        .strong()
                        .color(theme::palette().text),
                )
                .truncate(),
            );
            let _ = title_resp.on_hover_text(title);
            let sub_resp = ui.add(
                Label::new(
                    RichText::new(subtitle)
                        .size(11.0)
                        .color(theme::palette().text_dim),
                )
                .truncate(),
            );
            let _ = sub_resp.on_hover_text(subtitle);
        });
    });
}

fn video_meta_line(entry: &RecordingEntry) -> String {
    let mut parts = vec![format_bytes(entry.size_bytes)];
    if entry.duration_secs > 0.0 {
        parts.push(format_duration(entry.duration_secs));
    } else {
        parts.push("时长未知".to_string());
    }
    if entry.frames > 0 {
        parts.push(format!("{} 帧", entry.frames));
    }
    parts.push(format!("录制于 {}", entry.display_time));
    parts.join(" · ")
}

// ───────────────────────── 播放轮询 ─────────────────────────

fn poll_playback(ctx: &egui::Context, state: &mut FilesUiState) {
    let Some(playback) = state.playback.as_mut() else {
        return;
    };
    let mut latest_frame = None;
    let mut finished = false;
    let mut error: Option<String> = None;
    while let Some(event) = playback.handle.poll() {
        match event {
            PlaybackEvent::Frame(frame) => latest_frame = Some(frame),
            PlaybackEvent::Finished => {
                finished = true;
                break;
            }
            PlaybackEvent::Error(e) => {
                error = Some(e);
                break;
            }
        }
    }
    if let Some(frame) = latest_frame {
        let expected = (frame.width as usize)
            .saturating_mul(frame.height as usize)
            .saturating_mul(4);
        if frame.rgba.len() == expected && frame.width > 0 && frame.height > 0 {
            let color = ColorImage::from_rgba_unmultiplied(
                [frame.width as usize, frame.height as usize],
                &frame.rgba,
            );
            let texture = ctx.load_texture("files_playback_frame", color, TextureOptions::LINEAR);
            playback.texture = Some(texture);
            playback.current = frame.index;
            playback.total = frame.total;
            playback.width = frame.width;
            playback.height = frame.height;
        } else {
            error = Some("解码帧尺寸异常".to_string());
        }
    }
    if let Some(err) = error {
        state.stop_playback();
        state.notify(format!("播放失败：{err}"), true);
        return;
    }
    if finished {
        state.stop_playback();
        state.notify("播放完成", false);
        return;
    }
    if state.playback.is_some() {
        ctx.request_repaint();
    }
}

// ───────────────────────── 动作处理 ─────────────────────────

fn apply_preview_action(
    action: PreviewAction,
    item: Option<&FileItem>,
    state: &mut FilesUiState,
    config: &AppConfig,
    history: &mut HistoryStore,
    recordings: &mut RecordingStore,
    cmd_tx: &Sender<AppCommand>,
    ctx: &egui::Context,
) {
    let Some(item) = item else {
        return;
    };
    match action {
        PreviewAction::Stop => {
            state.stop_playback();
            state.notice = None;
        }
        PreviewAction::Play => {
            if let FileItem::Video(entry) = item {
                state.stop_playback();
                match PlaybackHandle::start(&entry.file_path) {
                    Ok(handle) => {
                        state.playback = Some(ActivePlayback {
                            key: FileKey::Video(entry.id),
                            handle,
                            texture: None,
                            current: 0,
                            total: 0,
                            width: 16,
                            height: 9,
                        });
                        state.notice = None;
                        ctx.request_repaint();
                    }
                    Err(e) => match open_path_in_system(&entry.file_path) {
                        Ok(()) => state
                            .notify(format!("内置播放不可用（{e}），已用系统播放器打开"), false),
                        Err(e2) => state.notify(format!("播放失败：{e}；{e2}"), true),
                    },
                }
            }
        }
        PreviewAction::SystemPlay => {
            if let FileItem::Video(entry) = item {
                match open_path_in_system(&entry.file_path) {
                    Ok(()) => state.notify("已用系统播放器打开", false),
                    Err(e) => state.notify(e, true),
                }
            }
        }
        PreviewAction::OpenLocation => {
            let path = match item {
                FileItem::Image(entry) => history.image_path(entry),
                FileItem::Video(entry) => entry.file_path.clone(),
            };
            let folder = path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| path.clone());
            match open_path_in_system(&folder) {
                Ok(()) => state.notify("已在资源管理器中打开所在文件夹", false),
                Err(e) => state.notify(e, true),
            }
        }
        PreviewAction::Edit
        | PreviewAction::Pin
        | PreviewAction::Ocr
        | PreviewAction::Copy
        | PreviewAction::SaveAs => {
            let FileItem::Image(entry) = item else {
                return;
            };
            let image = if state.preview_key == Some(FileKey::Image(entry.id)) {
                state.preview_image.clone()
            } else {
                None
            }
            .or_else(|| history.load_image(entry).ok());
            let Some(image) = image else {
                state.notify("无法读取该截图文件，可能已被移动或删除", true);
                return;
            };
            match action {
                PreviewAction::Edit => {
                    state.stop_playback();
                    let _ = cmd_tx.send(AppCommand::EditImage(image));
                }
                PreviewAction::Pin => {
                    let _ = cmd_tx.send(AppCommand::PinImage(image));
                    state.notify("已作为贴图显示", false);
                }
                PreviewAction::Ocr => {
                    let _ = cmd_tx.send(AppCommand::RunOcrOnImage(image));
                    state.notify("已打开本地 OCR 窗口", false);
                }
                PreviewAction::Copy => match write_image_to_clipboard(&image) {
                    Ok(()) => state.notify("已复制到剪贴板", false),
                    Err(e) => state.notify(format!("复制失败：{e}"), true),
                },
                PreviewAction::SaveAs => {
                    let Some(path) = rfd::FileDialog::new()
                        .add_filter("PNG 图片", &["png"])
                        .add_filter("JPG 图片", &["jpg", "jpeg"])
                        .add_filter("WebP 图片", &["webp"])
                        .set_file_name(&entry.image_file)
                        .save_file()
                    else {
                        return;
                    };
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
                    match save_image_to_file(&image, &path, fmt, config.save.jpg_quality) {
                        Ok(()) => state.notify(format!("已另存为：{}", path.display()), false),
                        Err(e) => state.notify(format!("另存为失败：{e}"), true),
                    }
                }
                _ => {}
            }
        }
        PreviewAction::Trash => match item {
            FileItem::Image(entry) => {
                history.move_to_trash(entry.id);
                state.set_selected(None);
                state.notify("已移入回收站", false);
            }
            FileItem::Video(entry) => {
                state.stop_playback();
                match recordings.move_to_trash(entry.id) {
                    Ok(()) => {
                        state.set_selected(None);
                        state.notify("已移入回收站", false);
                    }
                    Err(e) => state.notify(format!("移入回收站失败：{e}"), true),
                }
            }
        },
        PreviewAction::Restore => match item {
            FileItem::Image(entry) => {
                history.restore_from_trash(entry.id);
                state.set_selected(None);
                state.notify("已还原到截图库", false);
            }
            FileItem::Video(entry) => {
                state.stop_playback();
                match recordings.restore_from_trash(entry.id) {
                    Ok(()) => {
                        state.set_selected(None);
                        state.notify("已还原到原位置", false);
                    }
                    Err(e) => state.notify(format!("还原失败：{e}"), true),
                }
            }
        },
        PreviewAction::RequestDelete => {
            let name = item.file_name();
            let action = match item {
                FileItem::Image(entry) => ConfirmAction::DeleteImage(entry.id),
                FileItem::Video(entry) => ConfirmAction::DeleteVideo(entry.id),
            };
            state.confirm = Some(ConfirmState {
                action,
                text: format!("确认彻底删除「{name}」？此操作无法恢复。"),
            });
        }
        PreviewAction::RemoveRecord => {
            state.stop_playback();
            match item {
                FileItem::Image(entry) => {
                    history.delete_permanently(entry.id);
                    state.set_selected(None);
                    state.notify("已移除失效记录", false);
                }
                FileItem::Video(entry) => {
                    recordings.remove_entry(entry.id);
                    state.set_selected(None);
                    state.notify("已移除失效记录", false);
                }
            }
        }
    }
}

// ───────────────────────── 小工具 ─────────────────────────

fn notice_bar(ui: &mut Ui, text: &str, error: bool) {
    let tone = if error {
        theme::palette().warning
    } else {
        theme::palette().success
    };
    Frame::NONE
        .fill(blend_color(theme::palette().bg_surface, tone, 0.07))
        .stroke(Stroke::new(
            1.0,
            blend_color(theme::palette().border_soft, tone, 0.30),
        ))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(r.center(), Vec2::splat(14.0)),
                    if error { Icon::Warning } else { Icon::Check },
                    tone,
                    1.7,
                );
                ui.add_space(6.0);
                ui.add(
                    Label::new(RichText::new(text).size(11.5).color(theme::palette().text)).wrap(),
                );
            });
        });
}

fn truncated_text(
    ui: &mut Ui,
    text: &str,
    width: f32,
    size: f32,
    color: Color32,
    hover: Option<&str>,
) -> Response {
    let resp = ui
        .allocate_ui_with_layout(
            Vec2::new(width, 18.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(
                    Label::new(RichText::new(text).size(size).color(color))
                        .truncate()
                        .selectable(false),
                )
            },
        )
        .inner;
    if let Some(h) = hover {
        resp.on_hover_text(h)
    } else {
        resp
    }
}

fn trunc_job(text: &str, font: FontId, color: Color32, max_width: f32) -> LayoutJob {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(max_width.max(8.0));
    job
}

fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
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

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_duration(secs: f32) -> String {
    let s = secs.max(0.0);
    if s >= 60.0 {
        let m = (s / 60.0).floor() as u32;
        let rest = s - m as f32 * 60.0;
        format!("{m}:{:04.1}", rest)
    } else {
        format!("{s:.1} 秒")
    }
}
