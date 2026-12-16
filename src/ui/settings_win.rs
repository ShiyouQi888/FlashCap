//! 设置中心
//!
//! 布局：顶部品牌栏 + 左侧分组导航 + 右侧卡片式内容区。
//! 交互：除快捷键外，修改即时写入配置；快捷键使用草稿，点击「应用并重新注册」后生效。

use crate::core::config::{
    AppConfig, HotkeyConfig, ImageFormatConfig, ThemeMode, WatermarkPosition,
};
use crate::core::history::HistoryStore;
use crate::core::ocr::available_ocr_languages;
use crate::core::recordings::RecordingStore;
use crate::core::state::AppCommand;
use crate::platform::windows_util::is_current_process_elevated;
use crate::ui::files_page::{FilesUiState, render_files_page};
use crate::ui::icons::{Icon, draw_icon, icon_button, icon_text_button, icon_text_button_sized};
use crate::ui::record_page::render_record_page;
use crate::ui::theme;
use crate::ui::tray::HotkeySlotStatus;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Label, Layout, Margin, Pos2,
    Rect, Response, RichText, ScrollArea, Sense, Stroke, TextEdit, TextStyle, Ui, Vec2,
    ViewportBuilder, ViewportCommand, ViewportId,
};
use std::sync::OnceLock;
use std::sync::mpsc::Sender;

// ───────────────────────── 信息架构 ─────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Tab {
    Hotkeys = 0,
    Capture,
    Record,
    Save,
    Watermark,
    Ocr,
    Archive,
    Files,
    System,
}

impl Tab {
    /// 侧边栏分组：按「截图 → 输出 → 数据与系统」的工作流组织，避免 9 个入口平铺。
    const GROUPS: [(&'static str, Icon, &'static [Tab]); 3] = [
        (
            "截图与录制",
            Icon::Capture,
            &[Tab::Hotkeys, Tab::Capture, Tab::Record],
        ),
        (
            "输出与识别",
            Icon::Save,
            &[Tab::Save, Tab::Watermark, Tab::Ocr],
        ),
        (
            "数据与系统",
            Icon::Sliders,
            &[Tab::Archive, Tab::Files, Tab::System],
        ),
    ];

    fn group(self) -> &'static str {
        match self {
            Tab::Hotkeys | Tab::Capture | Tab::Record => "截图与录制",
            Tab::Save | Tab::Watermark | Tab::Ocr => "输出与识别",
            Tab::Archive | Tab::Files | Tab::System => "数据与系统",
        }
    }

    fn label(self) -> &'static str {
        // 所有侧边栏菜单名统一为 4 个汉字，避免折叠/展开时长短参差。
        match self {
            Tab::Hotkeys => "热键设置",
            Tab::Capture => "截图标注",
            Tab::Record => "屏幕录制",
            Tab::Save => "保存导出",
            Tab::Watermark => "水印设置",
            Tab::Ocr => "文字识别",
            Tab::Archive => "归档设置",
            Tab::Files => "文件管理",
            Tab::System => "系统偏好",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Tab::Hotkeys => Icon::Keyboard,
            Tab::Capture => Icon::Capture,
            Tab::Record => Icon::Record,
            Tab::Save => Icon::Save,
            Tab::Watermark => Icon::Watermark,
            Tab::Ocr => Icon::Ocr,
            Tab::Archive => Icon::History,
            Tab::Files => Icon::Folder,
            Tab::System => Icon::Sliders,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Tab::Hotkeys => "全局快捷键",
            Tab::Capture => "截图与标注",
            Tab::Record => "屏幕录制",
            Tab::Save => "保存与导出",
            Tab::Watermark => "水印",
            Tab::Ocr => "文字识别",
            Tab::Archive => "截图归档",
            Tab::Files => "文件管理",
            Tab::System => "系统偏好",
        }
    }

    fn desc(self) -> &'static str {
        match self {
            Tab::Hotkeys => "F1 截图 / F2 录屏 / F3 钉图；被占用时自动优先接管",
            Tab::Capture => "控制截图前的窗口显隐、窗口边界与编辑交互",
            Tab::Record => "录制的默认格式、帧率与时长上限",
            Tab::Save => "默认保存目录、文件命名规则与图片格式",
            Tab::Watermark => "保存、复制与贴图导出时叠加的水印样式",
            Tab::Ocr => "本地离线文字识别引擎的默认语言",
            Tab::Archive => "截图历史的自动保存与清理策略",
            Tab::Files => "查看、播放与整理截图和录屏文件",
            Tab::System => "浅色/深色外观、悬浮小窗口、启动权限与版本信息",
        }
    }
}

/// 设置窗口的界面状态（由 `FlashCapApp` 持有）。
///
/// 快捷键采用「草稿 + 显式应用」：避免编辑到一半的快捷键被其他设置项的自动保存
/// 顺带写入配置，或关闭设置窗口后仍留在内存里。
pub struct SettingsUiState {
    active_tab: Tab,
    hotkey_draft: HotkeyConfig,
    hotkey_dirty: bool,
    save_error: Option<String>,
    focus_requested: bool,
    files: FilesUiState,
    /// 侧边栏折叠状态：折叠后仅显示居中图标（会话内保留）。
    sidebar_collapsed: bool,
    system: SystemUiState,
}

/// 系统偏好页的运行时状态：开机自启由系统注册表/计划任务决定，不在 config 中重复存储。
#[derive(Default)]
struct SystemUiState {
    startup_loaded: bool,
    autostart: bool,
    admin_autostart: bool,
    /// (提示文案, 是否错误)
    notice: Option<(String, bool)>,
}

impl Default for SettingsUiState {
    fn default() -> Self {
        Self {
            active_tab: Tab::Hotkeys,
            hotkey_draft: HotkeyConfig::default(),
            hotkey_dirty: false,
            save_error: None,
            focus_requested: false,
            files: FilesUiState::default(),
            sidebar_collapsed: false,
            system: SystemUiState::default(),
        }
    }
}

impl SettingsUiState {
    /// 由设置页从关闭状态首次打开时调用：同步草稿并清空上次的临时错误。
    pub fn prepare_open(&mut self, config: &AppConfig) {
        self.hotkey_draft = config.hotkeys.clone();
        self.hotkey_dirty = false;
        self.save_error = None;
        self.focus_requested = true;
        self.files.prepare_open();
        self.sidebar_collapsed = config.ui.settings_sidebar_collapsed;
        self.system.startup_loaded = false;
        self.system.notice = None;
    }

    /// 由 App 在异步/系统操作后写入系统页提示（例如提权被取消）。
    pub fn set_system_notice(&mut self, message: impl Into<String>, error: bool) {
        self.system.notice = Some((message.into(), error));
    }

    /// 设置页已打开时再次收到「打开设置」：把已有窗口带到前台。
    pub fn request_focus(&mut self) {
        self.focus_requested = true;
    }

    /// 首次打开并直接定位到「文件管理」页。
    pub fn prepare_open_files(&mut self, config: &AppConfig) {
        self.active_tab = Tab::Files;
        self.prepare_open(config);
    }

    /// 设置页已打开时跳到「文件管理」页并置前。
    pub fn focus_files(&mut self) {
        if self.active_tab != Tab::Files {
            self.active_tab = Tab::Files;
            self.files.prepare_open();
        }
        self.focus_requested = true;
    }

    /// 首次打开并直接定位到「屏幕录制」页（录制范围窗里的「录制设置」入口）。
    pub fn prepare_open_record(&mut self, config: &AppConfig) {
        self.active_tab = Tab::Record;
        self.prepare_open(config);
    }

    /// 设置页已打开时跳到「屏幕录制」页并置前。
    pub fn focus_record(&mut self) {
        self.active_tab = Tab::Record;
        self.focus_requested = true;
    }

    /// 以管理员身份重启后回到设置中心「系统偏好」页，便于继续设置管理员开机自启。
    pub fn prepare_open_system(&mut self, config: &AppConfig) {
        self.active_tab = Tab::System;
        self.prepare_open(config);
    }

    /// 关闭设置页前停止内置播放。
    pub fn stop_media_playback(&mut self) {
        self.files.stop_playback();
    }
}

// ───────────────────────── 尺寸与颜色 ─────────────────────────

const SIDEBAR_W: f32 = 188.0;
/// 折叠后的侧边栏宽度：仅保留一列居中图标。
const SIDEBAR_W_COLLAPSED: f32 = 56.0;
const SIDEBAR_ICON_CENTER_X: f32 = 25.0;
const SIDEBAR_TEXT_X: f32 = 44.0;
const HEADER_PAD_X: i8 = 24;
const CONTENT_PAD_LEFT: i8 = 24;
const CONTENT_PAD_RIGHT: i8 = 24;
const LABEL_W: f32 = 160.0;
const ROW_GAP: f32 = theme::SPACE_16;
const CARD_RADIUS: u8 = theme::RADIUS_CARD;
const HOTKEY_LABEL_W: f32 = 140.0;
const HOTKEY_INPUT_W: f32 = 172.0;
const HOTKEY_STATUS_W: f32 = 96.0;
const HOTKEY_COLUMN_GAP: f32 = 10.0;
const HOTKEY_ROW_H: f32 = 32.0;
const HOTKEY_ROW_W: f32 =
    HOTKEY_LABEL_W + HOTKEY_INPUT_W + HOTKEY_STATUS_W + HOTKEY_COLUMN_GAP * 2.0;
const HOTKEY_LABELS: [&str; 5] = [
    "截图（区域 / 窗口）",
    "全屏截图",
    "窗口截图",
    "钉图",
    "屏幕录制",
];

// ───────────────────────── 窗口入口 ─────────────────────────

pub fn render_settings_window(
    ctx: &egui::Context,
    open: &mut bool,
    state: &mut SettingsUiState,
    config: &mut AppConfig,
    hotkey_statuses: &[HotkeySlotStatus],
    history_store: &mut HistoryStore,
    recording_store: &mut RecordingStore,
    cmd_tx: &Sender<AppCommand>,
) {
    if !*open {
        // 关闭期间同步草稿：下次打开时展示当前实际生效的快捷键，丢弃未应用的修改。
        state.hotkey_draft = config.hotkeys.clone();
        state.hotkey_dirty = false;
        state.save_error = None;
        state.focus_requested = false;
        state.files.stop_playback();
        return;
    }

    let vp_id = ViewportId::from_hash_of("flashcap_settings_window");
    let builder = ViewportBuilder::default()
        .with_title("FlashCap 设置中心")
        .with_inner_size([900.0, 700.0])
        .with_min_inner_size([760.0, 600.0])
        .with_resizable(true);

    let mut should_close = false;
    let mut changed = false;

    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let vp_ctx = vp_ui.ctx().clone();
        if vp_ctx.input(|i| i.viewport().close_requested()) {
            should_close = true;
            return;
        }
        if state.focus_requested {
            vp_ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            vp_ctx.send_viewport_cmd(ViewportCommand::Focus);
            state.focus_requested = false;
        }

        let panel_frame = Frame::NONE
            .fill(theme::palette().bg_panel)
            .inner_margin(Margin::same(0));
        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(vp_ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                let collapsed_before = state.sidebar_collapsed;
                header(ui, state);
                if state.sidebar_collapsed != collapsed_before {
                    // 折叠状态属于轻量 UI 偏好，立即落盘，下次打开设置时保持。
                    config.ui.settings_sidebar_collapsed = state.sidebar_collapsed;
                    changed = true;
                }
                hrule(ui, theme::palette().border_soft);

                let body_h = ui.available_height();
                ui.horizontal_top(|ui| {
                    sidebar(ui, state, hotkey_statuses, body_h);
                    content(
                        ui,
                        state,
                        config,
                        hotkey_statuses,
                        history_store,
                        recording_store,
                        cmd_tx,
                        body_h,
                        &mut changed,
                    );
                });
            });

        if changed {
            match config.save() {
                Ok(()) => state.save_error = None,
                Err(e) => state.save_error = Some(e),
            }
        }
    });

    if should_close {
        *open = false;
    }
}

// ───────────────────────── 顶部品牌栏 ─────────────────────────

fn header(ui: &mut Ui, state: &mut SettingsUiState) {
    let full_w = ui.available_width();
    Frame::NONE
        .fill(theme::palette().bg_panel)
        .inner_margin(Margin::symmetric(HEADER_PAD_X, 11))
        .show(ui, |ui| {
            ui.set_width((full_w - HEADER_PAD_X as f32 * 2.0).max(120.0));
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.horizontal(|ui| {
                let (badge, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                ui.painter().rect_filled(
                    badge,
                    CornerRadius::same(theme::RADIUS_CONTROL),
                    theme::palette().accent_soft,
                );
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(badge.center(), Vec2::splat(21.0)),
                    Icon::Settings,
                    theme::palette().accent_hover,
                    2.0,
                );
                ui.add_space(9.0);
                ui.label(
                    RichText::new("设置中心")
                        .size(20.0)
                        .strong()
                        .color(theme::palette().text),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // 侧边栏折叠开关：折叠后仅保留居中图标，内容区获得更大宽度。
                    let (toggle_icon, toggle_tip) = if state.sidebar_collapsed {
                        (Icon::Expand, "展开侧边栏")
                    } else {
                        (Icon::Collapse, "收起侧边栏")
                    };
                    if icon_button(ui, toggle_icon, toggle_tip, false).clicked() {
                        state.sidebar_collapsed = !state.sidebar_collapsed;
                    }
                    ui.add_space(8.0);
                    if let Some(err) = &state.save_error {
                        let pill =
                            status_pill(ui, Icon::Warning, "保存失败", theme::palette().warning);
                        let _ = pill.on_hover_text(err.as_str());
                    } else if state.hotkey_dirty {
                        let pill =
                            status_pill(ui, Icon::Edit, "快捷键待应用", theme::palette().warning);
                        let _ = pill.on_hover_text(
                            "快捷键修改尚未生效，请回到「快捷键」点击「应用并重新注册」。",
                        );
                    } else {
                        let pill =
                            status_pill(ui, Icon::Check, "更改即时保存", theme::palette().success);
                        let _ = pill.on_hover_text(
                            "除快捷键外，修改会立即写入配置文件；快捷键需点击「应用并重新注册」。",
                        );
                    }
                });
            });
        });
}

// ───────────────────────── 左侧分组导航 ─────────────────────────

fn sidebar(
    ui: &mut Ui,
    state: &mut SettingsUiState,
    hotkey_statuses: &[HotkeySlotStatus],
    body_h: f32,
) {
    let collapsed = state.sidebar_collapsed;
    let sidebar_w = if collapsed {
        SIDEBAR_W_COLLAPSED
    } else {
        SIDEBAR_W
    };
    let pad_x: i8 = if collapsed { 8 } else { 12 };
    let pad_y: i8 = if collapsed { 10 } else { 14 };
    let sidebar_area = ui.allocate_ui_with_layout(
        Vec2::new(sidebar_w, body_h),
        Layout::top_down(Align::Min),
        |ui| {
            Frame::NONE
                .fill(theme::palette().bg_sidebar)
                .inner_margin(Margin::symmetric(pad_x, pad_y))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(
                        sidebar_w - pad_x as f32 * 2.0,
                        (body_h - pad_y as f32 * 2.0).max(0.0),
                    ));
                    ui.spacing_mut().item_spacing = Vec2::ZERO;

                    // 留空代表有意停用，不计入"冲突/未生效"；与托盘 has_hotkey_conflicts 保持一致。
                    let conflict_count = hotkey_statuses
                        .iter()
                        .filter(|s| !s.registered && !s.shortcut.trim().is_empty())
                        .count();
                    let mut next_active: Option<Tab> = None;

                    for (gi, (group, group_icon, tabs)) in Tab::GROUPS.iter().enumerate() {
                        if collapsed {
                            // 折叠态不显示分组文字，用细分隔线保持三组信息的节奏。
                            if gi == 0 {
                                ui.add_space(4.0);
                            } else {
                                ui.add_space(8.0);
                                hrule(ui, theme::palette().border_soft);
                                ui.add_space(8.0);
                            }
                        } else {
                            if gi == 0 {
                                ui.add_space(2.0);
                            } else {
                                ui.add_space(14.0);
                            }
                            nav_group_label(ui, *group_icon, group);
                            ui.add_space(5.0);
                        }
                        for &tab in *tabs {
                            let badge = if tab == Tab::Hotkeys && conflict_count > 0 {
                                Some(conflict_count)
                            } else {
                                None
                            };
                            let selected = state.active_tab == tab;
                            if nav_item(ui, tab.icon(), tab.label(), selected, badge, collapsed)
                                .clicked()
                            {
                                next_active = Some(tab);
                            }
                            ui.add_space(if collapsed { 4.0 } else { 3.0 });
                        }
                    }

                    if let Some(tab) = next_active {
                        state.active_tab = tab;
                    }

                    if collapsed {
                        // 折叠态不展示底部说明，保证图标列干净、居中对齐。
                        return;
                    }

                    // 底部保留一行「本机保存」提示；版本信息在「系统偏好」页，不再重复小字。
                    let footer_h = 28.0;
                    let remaining = ui.available_height();
                    if remaining > footer_h {
                        ui.add_space(remaining - footer_h);
                    }
                    hrule(ui, theme::palette().border_soft);
                    ui.add_space(9.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        ui.add_space(SIDEBAR_TEXT_X - 12.0);
                        let (dot_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                        ui.painter().circle_filled(
                            dot_rect.center(),
                            2.5,
                            theme::palette().success,
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("设置仅保存在本机")
                                .size(10.5)
                                .color(theme::palette().text_muted),
                        );
                    });
                });
        },
    );
    let sidebar_rect = sidebar_area.response.rect;
    ui.painter().line_segment(
        [
            Pos2::new(sidebar_rect.right() - 0.5, sidebar_rect.top()),
            Pos2::new(sidebar_rect.right() - 0.5, sidebar_rect.bottom()),
        ],
        Stroke::new(1.0, theme::palette().border_soft),
    );
}

fn nav_group_label(ui: &mut Ui, icon: Icon, text: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 18.0), Sense::hover());
    let p = ui.painter();
    draw_icon(
        p,
        Rect::from_center_size(
            Pos2::new(rect.min.x + SIDEBAR_ICON_CENTER_X, rect.center().y),
            Vec2::splat(14.0),
        ),
        icon,
        theme::palette().text_muted,
        1.6,
    );
    p.text(
        Pos2::new(rect.min.x + SIDEBAR_TEXT_X, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(10.5),
        theme::palette().text_muted,
    );
}

fn nav_item(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    selected: bool,
    badge: Option<usize>,
    collapsed: bool,
) -> Response {
    let w = ui.available_width();
    let h = if collapsed { 38.0 } else { 36.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let focused = resp.has_focus();
    let cr = CornerRadius::same(if collapsed {
        theme::RADIUS_CARD
    } else {
        theme::RADIUS_CONTROL
    });

    {
        let p = ui.painter();
        if selected {
            p.rect_filled(rect, cr, theme::palette().accent_soft);
            if !collapsed {
                let bar = Rect::from_min_size(
                    Pos2::new(rect.min.x + 2.0, rect.center().y - 9.0),
                    Vec2::new(3.0, 18.0),
                );
                p.rect_filled(bar, CornerRadius::same(2), theme::palette().accent);
            }
        } else if pressed {
            p.rect_filled(rect, cr, theme::palette().bg_pressed);
        } else if hovered {
            p.rect_filled(rect, cr, theme::palette().bg_hover);
        }
        if focused {
            p.rect_stroke(
                rect,
                cr,
                Stroke::new(2.0, theme::palette().accent_focus),
                egui::StrokeKind::Inside,
            );
        }

        let fg = if selected {
            theme::palette().accent_hover
        } else if hovered {
            theme::palette().text
        } else {
            theme::palette().text_dim
        };
        // 折叠态图标严格位于侧栏中轴；展开态沿用图标 + 文案的左对齐布局。
        let icon_center = if collapsed {
            rect.center()
        } else {
            Pos2::new(rect.min.x + SIDEBAR_ICON_CENTER_X, rect.center().y)
        };
        let icon_rect = Rect::from_center_size(icon_center, Vec2::splat(17.0));
        draw_icon(p, icon_rect, icon, fg, 1.7);
        if !collapsed {
            p.text(
                Pos2::new(rect.min.x + SIDEBAR_TEXT_X, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(13.3),
                fg,
            );
        }

        if let Some(n) = badge {
            if collapsed {
                // 折叠态用右上角小圆点徽标提示快捷键未生效。
                let center = Pos2::new(rect.max.x - 8.0, rect.min.y + 9.0);
                p.circle_filled(center, 7.5, theme::palette().warning);
                let text = if n > 9 {
                    "9+".to_string()
                } else {
                    n.to_string()
                };
                let ink = theme::palette().ink_on_warning;
                let galley = p.layout_no_wrap(text, FontId::proportional(8.8), ink);
                p.galley(
                    Pos2::new(
                        center.x - galley.size().x / 2.0,
                        center.y - galley.size().y / 2.0,
                    ),
                    galley,
                    ink,
                );
            } else {
                let galley = p.layout_no_wrap(
                    n.to_string(),
                    FontId::proportional(10.0),
                    theme::palette().warning,
                );
                let pill_w = galley.size().x + 12.0;
                let pill_rect = Rect::from_center_size(
                    Pos2::new(rect.max.x - 14.0 - pill_w / 2.0, rect.center().y),
                    Vec2::new(pill_w, 17.0),
                );
                p.rect_filled(
                    pill_rect,
                    CornerRadius::same(8),
                    blend_color(theme::palette().bg_sidebar, theme::palette().warning, 0.18),
                );
                p.galley(
                    Pos2::new(
                        pill_rect.min.x + 6.0,
                        pill_rect.center().y - galley.size().y / 2.0,
                    ),
                    galley,
                    theme::palette().warning,
                );
            }
        }
    }

    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if collapsed {
        let tip = match badge {
            Some(n) => format!("{label} · {n} 个快捷键未生效"),
            None => label.to_owned(),
        };
        resp.on_hover_text(tip)
    } else if let Some(n) = badge {
        resp.on_hover_text(format!("{n} 个快捷键未生效，点击查看"))
    } else {
        resp
    }
}

// ───────────────────────── 右侧内容区 ─────────────────────────

fn content(
    ui: &mut Ui,
    state: &mut SettingsUiState,
    config: &mut AppConfig,
    hotkey_statuses: &[HotkeySlotStatus],
    history_store: &mut HistoryStore,
    recording_store: &mut RecordingStore,
    cmd_tx: &Sender<AppCommand>,
    body_h: f32,
    changed: &mut bool,
) {
    let content_w = ui.available_width();
    let active = state.active_tab;
    if active != Tab::Files {
        state.files.stop_playback();
    }
    ui.allocate_ui_with_layout(
        Vec2::new(content_w, body_h),
        Layout::top_down(Align::Min),
        |ui| {
            if active == Tab::Files {
                // 文件管理使用整块可用高度：工具栏 + 左右分栏（列表 / 预览播放），不套外层滚动。
                Frame::NONE
                    .inner_margin(Margin {
                        left: CONTENT_PAD_LEFT,
                        right: CONTENT_PAD_RIGHT,
                        top: 18,
                        bottom: 24,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        if let Some(err) = &state.save_error {
                            callout(
                                ui,
                                Icon::Warning,
                                "配置保存失败",
                                err,
                                theme::palette().warning,
                            );
                            ui.add_space(12.0);
                        }
                        section_header(ui, active);
                        render_files_page(
                            ui,
                            &mut state.files,
                            config,
                            history_store,
                            recording_store,
                            cmd_tx,
                        );
                    });
                return;
            }
            ScrollArea::vertical()
                .id_salt(("settings_content_scroll", active as u8))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    Frame::NONE
                        .inner_margin(Margin {
                            left: CONTENT_PAD_LEFT,
                            right: CONTENT_PAD_RIGHT,
                            top: 18,
                            bottom: 24,
                        })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.spacing_mut().item_spacing = Vec2::ZERO;

                            if let Some(err) = &state.save_error {
                                callout(
                                    ui,
                                    Icon::Warning,
                                    "配置保存失败",
                                    err,
                                    theme::palette().warning,
                                );
                                ui.add_space(12.0);
                            }

                            section_header(ui, active);

                            let tab_changed = match active {
                                Tab::Hotkeys => {
                                    tab_hotkeys(ui, state, config, hotkey_statuses, cmd_tx)
                                }
                                Tab::Capture => tab_capture(ui, config),
                                Tab::Record => render_record_page(ui, config, cmd_tx),
                                Tab::Save => tab_save(ui, config),
                                Tab::Watermark => tab_watermark(ui, config),
                                Tab::Ocr => tab_ocr(ui, config),
                                Tab::Archive => tab_archive(ui, config),
                                Tab::Files => false,
                                Tab::System => tab_system(ui, state, config, cmd_tx),
                            };
                            if tab_changed {
                                *changed = true;
                            }
                        });
                });
        },
    );
}

fn section_header(ui: &mut Ui, tab: Tab) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (badge, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
        ui.painter().rect_filled(
            badge,
            CornerRadius::same(theme::RADIUS_CONTROL),
            theme::palette().accent_soft,
        );
        draw_icon(
            ui.painter(),
            Rect::from_center_size(badge.center(), Vec2::splat(20.0)),
            tab.icon(),
            theme::palette().accent_hover,
            1.9,
        );
        ui.add_space(8.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                RichText::new(tab.group())
                    .size(10.5)
                    .strong()
                    .color(theme::palette().accent_hover),
            );
            ui.label(
                RichText::new(tab.title())
                    .size(18.0)
                    .strong()
                    .color(theme::palette().text),
            );
            ui.label(
                RichText::new(tab.desc())
                    .size(12.0)
                    .color(theme::palette().text_dim),
            );
        });
    });
    ui.add_space(14.0);
}

// ───────────────────────── 通用组件 ─────────────────────────

fn hrule(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(0), color);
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

fn compact_path(full: &str, max_chars: usize) -> String {
    let count = full.chars().count();
    if count <= max_chars {
        return full.to_string();
    }
    let keep_tail = (max_chars / 2).max(12);
    let keep_head = max_chars.saturating_sub(keep_tail + 1);
    let chars: Vec<char> = full.chars().collect();
    let head: String = chars[..keep_head].iter().collect();
    let tail: String = chars[count - keep_tail..].iter().collect();
    format!("{head}…{tail}")
}

/// OCR 语言包列表属于系统级静态信息，枚举 WinRT 有成本，只在首次进入识别页时读取。
fn ocr_languages() -> &'static Vec<(String, String)> {
    static LANGS: OnceLock<Vec<(String, String)>> = OnceLock::new();
    LANGS.get_or_init(available_ocr_languages)
}

/// 提权状态在进程生命周期内不会变化。
fn process_elevated() -> bool {
    static ELEVATED: OnceLock<bool> = OnceLock::new();
    *ELEVATED.get_or_init(is_current_process_elevated)
}

/// 卡片容器：图标 + 标题 + 说明，内容区由调用方决定。
fn card(ui: &mut Ui, icon: Icon, title: &str, desc: &str, add: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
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
    let fill = blend_color(theme::palette().bg_surface, tone, 0.07);
    let border = blend_color(theme::palette().border_soft, tone, 0.32);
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
                    blend_color(theme::palette().bg_surface, tone, 0.17),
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
}

/// 状态胶囊（图标 + 文字 + 淡色底 + 细描边）。
fn status_pill(ui: &mut Ui, icon: Icon, text: &str, color: Color32) -> Response {
    status_pill_impl(ui, icon, text, color, None)
}

fn status_pill_sized(ui: &mut Ui, icon: Icon, text: &str, color: Color32, width: f32) -> Response {
    status_pill_impl(ui, icon, text, color, Some(width))
}

fn status_pill_impl(
    ui: &mut Ui,
    icon: Icon,
    text: &str,
    color: Color32,
    fixed_width: Option<f32>,
) -> Response {
    let font = FontId::proportional(11.3);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), color);
    let w = fixed_width.unwrap_or(8.0 + 13.0 + 5.0 + galley.size().x + 9.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS_PILL),
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 28),
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_PILL),
        Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 46),
        ),
        egui::StrokeKind::Inside,
    );
    let ic = Rect::from_center_size(
        Pos2::new(rect.min.x + 8.0 + 6.5, rect.center().y),
        Vec2::splat(13.0),
    );
    draw_icon(p, ic, icon, color, 1.7);
    p.text(
        Pos2::new(rect.min.x + 8.0 + 13.0 + 5.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        color,
    );
    resp
}

/// 整行可点击的开关项：标题 + 说明 + 右侧开关；带平滑过渡。
pub fn toggle_row(ui: &mut Ui, title: &str, desc: &str, value: &mut bool) -> bool {
    let (rect, mut resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 56.0), Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let focused = resp.has_focus();
    let t = ui.ctx().animate_bool(resp.id, *value);
    let switch_rect = Rect::from_min_size(
        Pos2::new(rect.max.x - 38.0, rect.center().y - 11.0),
        Vec2::new(38.0, 22.0),
    );

    {
        let p = ui.painter();
        if pressed {
            p.rect_filled(rect, CornerRadius::same(8), theme::palette().bg_pressed);
        } else if hovered {
            p.rect_filled(
                rect,
                CornerRadius::same(8),
                theme::palette().bg_surface_hover,
            );
        }
        if focused {
            p.rect_stroke(
                rect,
                CornerRadius::same(8),
                Stroke::new(2.0, theme::palette().accent_focus),
                egui::StrokeKind::Inside,
            );
        }
        let text_x = rect.min.x;
        let text_w = (switch_rect.min.x - text_x - 12.0).max(80.0);
        let title_galley = p.layout(
            title.to_owned(),
            FontId::proportional(13.0),
            theme::palette().text,
            text_w,
        );
        let desc_galley = p.layout(
            desc.to_owned(),
            FontId::proportional(11.3),
            theme::palette().text_dim,
            text_w,
        );
        let total_h = title_galley.size().y + 3.0 + desc_galley.size().y;
        let top = rect.center().y - total_h / 2.0;
        p.galley(
            Pos2::new(text_x, top),
            title_galley.clone(),
            theme::palette().text,
        );
        p.galley(
            Pos2::new(text_x, top + title_galley.size().y + 3.0),
            desc_galley,
            theme::palette().text_dim,
        );
        paint_switch(p, switch_rect, t, hovered);
    }

    if resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.changed() {
        // 让调用方通过 `ui.ctx()` 的动画实现下一帧平滑过渡。
        ui.ctx().request_repaint();
    }
    resp.changed()
}

fn paint_switch(p: &egui::Painter, rect: Rect, t: f32, hovered: bool) {
    let off = if hovered {
        theme::palette().bg_hover
    } else {
        theme::palette().bg_card
    };
    let on_color = if hovered {
        theme::palette().accent_action_hover
    } else {
        theme::palette().accent
    };
    let fill = blend_color(off, on_color, t);
    p.rect_filled(rect, CornerRadius::same(theme::RADIUS_PILL), fill);
    let knob_x = rect.min.x + 11.0 + t * (rect.width() - 22.0);
    p.circle_filled(Pos2::new(knob_x, rect.center().y), 8.0, Color32::WHITE);
}

/// 标准设置行：左列标题/说明，右列控件；`add` 接收右列可用宽度。
fn setting_row(ui: &mut Ui, label: &str, desc: &str, add: impl FnOnce(&mut Ui, f32)) {
    let avail = ui.available_width();
    let label_w = LABEL_W.min((avail * 0.34).max(112.0));
    let control_w = (avail - label_w - ROW_GAP).max(150.0);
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
        ui.add_space(ROW_GAP);
        ui.vertical(|ui| {
            ui.set_width(control_w);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            add(ui, control_w);
        });
    });
    ui.add_space(8.0);
}

fn text_input(
    ui: &mut Ui,
    value: &mut String,
    width: f32,
    hint: &'static str,
    centered: bool,
) -> Response {
    let mut edit = TextEdit::singleline(value)
        .hint_text(hint)
        .margin(Margin::symmetric(10, 6))
        .font(TextStyle::Body)
        .text_color(theme::palette().text)
        .background_color(theme::palette().bg_inset);
    if centered {
        edit = edit.align(Align2::CENTER_CENTER);
    }
    ui.add_sized([width, 32.0], edit)
}

/// 分段选择器（胶囊分段；选中强调色填充）。
fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    salt: &'static str,
    options: &[(T, &str)],
    current: &mut T,
) -> bool {
    let font = FontId::proportional(12.5);
    let pad = 3.0;
    let h = 32.0;
    let p0 = ui.painter().clone();
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, l)| {
            p0.layout_no_wrap((*l).to_owned(), font.clone(), theme::palette().text)
                .size()
                .x
                + 24.0
        })
        .collect();
    let total_w: f32 =
        widths.iter().sum::<f32>() + pad * 2.0 + options.len().saturating_sub(1) as f32 * 2.0;
    // 只占位、不注册整块 hover 控件；否则会盖住下面各分段的点击命中区域。
    let (_, rect) = ui.allocate_space(Vec2::new(total_w, h));
    {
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
    }

    let mut changed = false;
    let mut x = rect.min.x + pad;
    for (i, (val, label)) in options.iter().enumerate() {
        let w = widths[i];
        let seg_rect =
            Rect::from_min_size(Pos2::new(x, rect.min.y + pad), Vec2::new(w, h - pad * 2.0));
        let id = ui.make_persistent_id(("settings_seg", salt, i));
        let resp = ui
            .interact(seg_rect, id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let selected = *current == *val;
        {
            let p = ui.painter();
            if selected {
                p.rect_filled(
                    seg_rect,
                    CornerRadius::same(theme::RADIUS_CONTROL),
                    theme::palette().segment_selected_bg,
                );
            } else if resp.hovered() {
                p.rect_filled(
                    seg_rect,
                    CornerRadius::same(theme::RADIUS_CONTROL),
                    theme::palette().bg_hover,
                );
            }
            if resp.has_focus() {
                p.rect_stroke(
                    seg_rect,
                    CornerRadius::same(theme::RADIUS_CONTROL),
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
            let fg = if selected {
                theme::palette().segment_selected_text
            } else if resp.hovered() {
                theme::palette().text
            } else {
                theme::palette().text_dim
            };
            p.text(
                seg_rect.center(),
                Align2::CENTER_CENTER,
                *label,
                font.clone(),
                fg,
            );
        }
        if resp.clicked() {
            *current = *val;
            changed = true;
        }
        x += w + 2.0;
    }
    changed
}

fn preview_chip(ui: &mut Ui, text: &str, max_width: f32) {
    Frame::NONE
        .fill(theme::palette().bg_inset)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(r.center(), Vec2::splat(13.0)),
                    Icon::Image,
                    theme::palette().accent_hover,
                    1.5,
                );
                ui.add_space(5.0);
                let label = ui.label(
                    RichText::new("示例")
                        .size(10.8)
                        .color(theme::palette().text_muted),
                );
                ui.add_space(6.0);
                // 文件名可能很长：按可用宽度截断，悬停可查看完整示例。
                let prefix_w = 14.0 + 5.0 + label.rect.width() + 6.0 + 20.0;
                let text_w = (max_width - prefix_w).max(80.0);
                let resp = ui
                    .allocate_ui_with_layout(
                        Vec2::new(text_w, 18.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(text)
                                        .size(11.8)
                                        .monospace()
                                        .color(theme::palette().accent_hover),
                                )
                                .truncate()
                                .selectable(false),
                            )
                        },
                    )
                    .inner;
                let _ = resp.on_hover_text(text);
            });
        });
}

fn trunc_label(
    ui: &mut Ui,
    text: &str,
    width: f32,
    color: Color32,
    hover: Option<&str>,
) -> Response {
    let resp = ui
        .allocate_ui_with_layout(
            Vec2::new(width, 32.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(
                    Label::new(RichText::new(text).size(12.3).color(color))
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

// ───────────────────────── 快捷键 ─────────────────────────

fn tab_hotkeys(
    ui: &mut Ui,
    state: &mut SettingsUiState,
    config: &mut AppConfig,
    hotkey_statuses: &[HotkeySlotStatus],
    cmd_tx: &Sender<AppCommand>,
) -> bool {
    let failed: Vec<usize> = hotkey_statuses
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.registered && !s.shortcut.trim().is_empty())
        .map(|(i, _)| i)
        .collect();
    if !failed.is_empty() {
        let names: Vec<&str> = failed
            .iter()
            .map(|i| HOTKEY_LABELS.get(*i).copied().unwrap_or("快捷键"))
            .collect();
        let text = format!(
            "{}未生效。请更换组合键后点击「应用并重新注册」；悬停状态标签可查看系统详情。",
            names.join("、")
        );
        callout(
            ui,
            Icon::Warning,
            &format!("{} 个热键未生效", failed.len()),
            &text,
            theme::palette().warning,
        );
        ui.add_space(12.0);
    }

    card(
        ui,
        Icon::Keyboard,
        "热键绑定",
        "应用后写入配置并立即重新注册；被占用时自动用键盘钩子优先接管",
        |ui| {
            {
                let draft = &mut state.hotkey_draft;
                hotkey_row(
                    ui,
                    Icon::Capture,
                    HOTKEY_LABELS[0],
                    &mut draft.region_capture,
                    &config.hotkeys.region_capture,
                    hotkey_statuses.first(),
                );
                hotkey_row(
                    ui,
                    Icon::Fullscreen,
                    HOTKEY_LABELS[1],
                    &mut draft.fullscreen_capture,
                    &config.hotkeys.fullscreen_capture,
                    hotkey_statuses.get(1),
                );
                hotkey_row(
                    ui,
                    Icon::Region,
                    HOTKEY_LABELS[2],
                    &mut draft.window_capture,
                    &config.hotkeys.window_capture,
                    hotkey_statuses.get(2),
                );
                hotkey_row(
                    ui,
                    Icon::Pin,
                    HOTKEY_LABELS[3],
                    &mut draft.pin_clipboard,
                    &config.hotkeys.pin_clipboard,
                    hotkey_statuses.get(3),
                );
                hotkey_row(
                    ui,
                    Icon::Record,
                    HOTKEY_LABELS[4],
                    &mut draft.screen_record,
                    &config.hotkeys.screen_record,
                    hotkey_statuses.get(4),
                );
            }
            state.hotkey_dirty = state.hotkey_draft != config.hotkeys;

            ui.add_space(2.0);
            let mut clicked_apply = false;
            let mut clicked_reset = false;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                if state.hotkey_dirty {
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter()
                        .circle_filled(dot.center(), 3.0, theme::palette().warning);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("有未应用的更改")
                            .size(11.3)
                            .color(theme::palette().warning),
                    );
                } else {
                    ui.label(
                        RichText::new("修改后需点击右侧按钮重新注册")
                            .size(11.3)
                            .color(theme::palette().text_dim),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    if icon_text_button_sized(ui, Icon::Check, "应用并重新注册", true, 154.0, 32.0)
                        .clicked()
                    {
                        clicked_apply = true;
                    }
                    ui.add_space(6.0);
                    if icon_text_button_sized(ui, Icon::Undo, "恢复默认", false, 104.0, 32.0)
                        .clicked()
                    {
                        clicked_reset = true;
                    }
                });
            });

            if clicked_reset {
                // 仅重置草稿：与「修改后需重新注册」的提示保持一致，由用户确认后再应用。
                state.hotkey_draft = HotkeyConfig::default();
                state.hotkey_dirty = state.hotkey_draft != config.hotkeys;
            } else if clicked_apply {
                config.hotkeys = state.hotkey_draft.clone();
                match config.save() {
                    Ok(()) => {
                        state.save_error = None;
                    }
                    Err(e) => {
                        state.save_error = Some(e);
                    }
                }
                state.hotkey_dirty = false;
                let _ = cmd_tx.send(AppCommand::ReloadHotkeys);
            }
        },
    );

    callout(
        ui,
        Icon::Info,
        "默认 F1–F5 与优先接管",
        "默认：F1 截图、F2 录屏、F3 钉图、F4 全屏、F5 窗口。F1–F5 为全局热键并优先于普通程序按键；若组合键已被其他程序注册，会自动启用低级键盘钩子接管。以管理员身份运行时，管理员窗口在前台也能生效；仍可在上方改绑或留空停用。",
        theme::palette().accent_hover,
    );
    false
}

fn hotkey_row(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    value: &mut String,
    applied: &str,
    status: Option<&HotkeySlotStatus>,
) {
    ui.allocate_ui_with_layout(
        Vec2::new(HOTKEY_ROW_W, HOTKEY_ROW_H),
        Layout::left_to_right(Align::Center),
        |row| {
            row.spacing_mut().item_spacing = Vec2::ZERO;
            row.allocate_ui_with_layout(
                Vec2::new(HOTKEY_LABEL_W, HOTKEY_ROW_H),
                Layout::left_to_right(Align::Center),
                |label_ui| {
                    label_ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let (r, _) = label_ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    draw_icon(
                        label_ui.painter(),
                        Rect::from_center_size(r.center(), Vec2::splat(16.0)),
                        icon,
                        theme::palette().text_dim,
                        1.6,
                    );
                    label_ui.add_space(5.0);
                    label_ui.label(RichText::new(label).size(13.0).color(theme::palette().text));
                },
            );
            row.add_space(HOTKEY_COLUMN_GAP);
            let _ = text_input(row, value, HOTKEY_INPUT_W, "例如 F1", true);
            row.add_space(HOTKEY_COLUMN_GAP);
            let pending = value.as_str() != applied;
            row.allocate_ui_with_layout(
                Vec2::new(HOTKEY_STATUS_W, HOTKEY_ROW_H),
                Layout::left_to_right(Align::Center),
                |status_ui| {
                    status_ui.spacing_mut().item_spacing = Vec2::ZERO;
                    if pending {
                        let pill = status_pill_sized(
                            status_ui,
                            Icon::Edit,
                            "待应用",
                            theme::palette().warning,
                            86.0,
                        );
                        let _ = pill.on_hover_text("修改后点击「应用并重新注册」生效");
                    } else {
                        match status {
                            Some(s) if s.registered => {
                                let _ = status_pill_sized(
                                    status_ui,
                                    Icon::Check,
                                    "已注册",
                                    theme::palette().success,
                                    86.0,
                                );
                            }
                            Some(s) => {
                                if s.shortcut.trim().is_empty() {
                                    let pill = status_pill_sized(
                                        status_ui,
                                        Icon::Info,
                                        "未设置",
                                        theme::palette().text_dim,
                                        86.0,
                                    );
                                    let _ = pill.on_hover_text("留空表示停用该快捷键；应用后生效");
                                } else {
                                    let pill = status_pill_sized(
                                        status_ui,
                                        Icon::Warning,
                                        "注册失败",
                                        theme::palette().warning,
                                        86.0,
                                    );
                                    let _ =
                                        pill.on_hover_text(s.error.clone().unwrap_or_else(|| {
                                            "热键未生效，请尝试更换组合键".to_string()
                                        }));
                                }
                            }
                            None => {
                                status_ui.label(
                                    RichText::new("—")
                                        .size(12.0)
                                        .color(theme::palette().text_faint),
                                );
                            }
                        }
                    }
                },
            );
        },
    );
    ui.add_space(6.0);
}

// ───────────────────────── 截图与标注 ─────────────────────────

fn tab_capture(ui: &mut Ui, config: &mut AppConfig) -> bool {
    let mut changed = false;
    card(
        ui,
        Icon::Capture,
        "截图行为",
        "触发截图 / 录制时的窗口处理与完成动作",
        |ui| {
            changed |= toggle_row(
                ui,
                "截图 / 录制前隐藏悬浮小窗口",
                "避免把 FlashCap 工具条拍进截图或录屏画面",
                &mut config.capture.hide_dock_before_capture,
            );
            changed |= toggle_row(
                ui,
                "截图 / 录制前临时隐藏已有贴图",
                "触发截图或开始录制前临时隐藏所有置顶贴图窗口",
                &mut config.capture.hide_pins_before_capture,
            );
            changed |= toggle_row(
                ui,
                "Enter 直接复制并完成",
                "编辑态按 Enter 直接复制到剪贴板并结束截图",
                &mut config.capture.copy_on_enter,
            );
        },
    );
    card(
        ui,
        Icon::Monitors,
        "窗口与多屏",
        "窗口边界裁剪与多显示器全屏策略",
        |ui| {
            changed |= toggle_row(
                ui,
                "窗口截图包含系统阴影",
                "默认剔除 Win10/11 隐形阴影边框；开启后按窗口原始边界裁剪",
                &mut config.capture.include_window_shadow,
            );
            changed |= toggle_row(
                ui,
                "全屏截图捕获所有显示器",
                "关闭时仅捕获当前光标所在显示器，开启后拼接全部显示器",
                &mut config.capture.fullscreen_all_monitors,
            );
        },
    );
    changed
}

// ───────────────────────── 保存与导出 ─────────────────────────

fn tab_save(ui: &mut Ui, config: &mut AppConfig) -> bool {
    let mut changed = false;
    card(
        ui,
        Icon::Folder,
        "保存位置",
        "快速保存与录制输出的默认目录和文件命名规则",
        |ui| {
            setting_row(
                ui,
                "默认保存目录",
                "快速保存与录制输出共用此目录",
                |ui, control_w| {
                    let btn_w = 88.0;
                    let input_w = (control_w - btn_w - 8.0).max(120.0);
                    let mut dir = config.save.default_dir.to_string_lossy().to_string();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        if text_input(ui, &mut dir, input_w, "选择保存目录", false).changed()
                        {
                            config.save.default_dir = dir.clone().into();
                            changed = true;
                        }
                        ui.add_space(8.0);
                        if icon_text_button_sized(ui, Icon::Folder, "浏览", false, btn_w, 32.0)
                            .clicked()
                            && let Some(folder) = rfd::FileDialog::new().pick_folder()
                        {
                            config.save.default_dir = folder;
                            changed = true;
                        }
                    });
                    if dir.trim().is_empty() {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("目录为空，将回退到程序当前工作目录")
                                .size(11.2)
                                .color(theme::palette().warning),
                        );
                    }
                },
            );
            setting_row(
                ui,
                "文件名模板",
                "支持 {date} / {time} 占位符；时间精确到秒",
                |ui, control_w| {
                    let w = control_w.min(360.0);
                    if text_input(
                        ui,
                        &mut config.save.filename_template,
                        w,
                        "例如 FlashCap_{date}_{time}",
                        false,
                    )
                    .changed()
                    {
                        changed = true;
                    }
                    ui.add_space(6.0);
                    let preview = config
                        .generate_save_preview_path(None)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    preview_chip(ui, &preview, control_w);
                },
            );
        },
    );
    card(
        ui,
        Icon::Image,
        "图片格式",
        "新保存图片的编码格式；JPG 可调压缩质量",
        |ui| {
            setting_row(
                ui,
                "默认格式",
                "PNG / WebP 无损；JPG 更小",
                |ui, _control_w| {
                    let opts = [
                        (ImageFormatConfig::Png, "PNG"),
                        (ImageFormatConfig::Jpg, "JPG"),
                        (ImageFormatConfig::Webp, "WebP"),
                    ];
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        if segmented(ui, "save_format", &opts, &mut config.save.default_format) {
                            changed = true;
                        }
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(config.save.default_format.display_name())
                                .size(11.5)
                                .color(theme::palette().text_dim),
                        );
                    });
                },
            );
            if config.save.default_format == ImageFormatConfig::Jpg {
                setting_row(
                    ui,
                    "JPG 质量",
                    "数值越高画质越好、文件越大",
                    |ui, control_w| {
                        let mut quality = config.save.jpg_quality as i32;
                        ui.spacing_mut().slider_width = (control_w - 84.0).clamp(150.0, 330.0);
                        if ui
                            .add(
                                egui::Slider::new(&mut quality, 50..=100)
                                    .suffix(" %")
                                    .step_by(1.0)
                                    .trailing_fill(true),
                            )
                            .changed()
                        {
                            config.save.jpg_quality = quality as u8;
                            changed = true;
                        }
                    },
                );
            }
        },
    );
    changed
}

// ───────────────────────── 水印 ─────────────────────────

fn tab_watermark(ui: &mut Ui, config: &mut AppConfig) -> bool {
    let mut changed = false;

    // 启用水印：单独做成一张开关卡片，作为该页的第一决策点。
    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::symmetric(10, 2))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            changed |= toggle_row(
                ui,
                "默认开启导出水印",
                "保存、复制与截图贴图时自动叠加水印；关闭后不叠加任何内容",
                &mut config.watermark.enabled,
            );
        });
    ui.add_space(12.0);

    card(
        ui,
        Icon::Image,
        "水印内容",
        "选择文字或图片水印；文字支持日期与时间占位符",
        |ui| {
            setting_row(
                ui,
                "水印类型",
                "文字标注时间，图片适合 Logo",
                |ui, _control_w| {
                    let mut use_image = config.watermark.use_image;
                    let opts = [(false, "文字水印"), (true, "图片水印")];
                    if segmented(ui, "wm_mode", &opts, &mut use_image) {
                        config.watermark.use_image = use_image;
                        changed = true;
                    }
                },
            );

            if !config.watermark.use_image {
                setting_row(
                    ui,
                    "文字内容",
                    "支持 {date} 与 {time} 占位符",
                    |ui, control_w| {
                        let w = control_w.min(360.0);
                        if text_input(
                            ui,
                            &mut config.watermark.text,
                            w,
                            "例如 FlashCap · {date}",
                            false,
                        )
                        .changed()
                        {
                            changed = true;
                        }
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "当前预览：{}",
                                config.watermark.resolved_text()
                            ))
                            .size(11.3)
                            .color(theme::palette().text_dim),
                        );
                        if config.watermark.text.trim().is_empty() {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("文字内容为空，开启水印也不会叠加任何内容")
                                    .size(11.2)
                                    .color(theme::palette().warning),
                            );
                        }
                    },
                );
            } else {
                setting_row(
                    ui,
                    "图片文件",
                    "建议透明背景 PNG；未选择时回退文字水印",
                    |ui, control_w| {
                        let btn_w = 104.0;
                        let text_w = (control_w - btn_w - 8.0).max(100.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::ZERO;
                            let (name, full) = match &config.watermark.image_path {
                                Some(path) => {
                                    let full = path.display().to_string();
                                    let name = path
                                        .file_name()
                                        .map(|n| n.to_string_lossy().to_string())
                                        .unwrap_or_else(|| full.clone());
                                    (name, Some(full))
                                }
                                None => ("尚未选择图片".to_string(), None),
                            };
                            let has_image = config.watermark.image_path.is_some();
                            let _ = trunc_label(
                                ui,
                                &name,
                                text_w,
                                if has_image {
                                    theme::palette().text
                                } else {
                                    theme::palette().text_dim
                                },
                                full.as_deref(),
                            );
                            ui.add_space(8.0);
                            if icon_text_button_sized(
                                ui,
                                Icon::Folder,
                                "选择图片",
                                false,
                                btn_w,
                                32.0,
                            )
                            .clicked()
                                && let Some(path) = rfd::FileDialog::new()
                                    .add_filter("图片", &["png", "jpg", "jpeg", "webp"])
                                    .pick_file()
                            {
                                config.watermark.image_path = Some(path);
                                config.watermark.use_image = true;
                                changed = true;
                            }
                        });
                        if config.watermark.image_path.is_none() {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("尚未选择图片，导出时将回退为文字水印")
                                    .size(11.2)
                                    .color(theme::palette().warning),
                            );
                        }
                    },
                );
            }
        },
    );

    card(
        ui,
        Icon::Sliders,
        "位置与样式",
        "控制水印的位置与透明度；平铺时可调旋转角度",
        |ui| {
            setting_row(
                ui,
                "位置",
                "平铺适合内部资料防扩散",
                |ui, _control_w| {
                    let opts = [
                        (WatermarkPosition::TopLeft, "左上"),
                        (WatermarkPosition::TopRight, "右上"),
                        (WatermarkPosition::BottomLeft, "左下"),
                        (WatermarkPosition::BottomRight, "右下"),
                        (WatermarkPosition::Tiled, "平铺"),
                    ];
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        if segmented(ui, "wm_pos", &opts, &mut config.watermark.position) {
                            changed = true;
                        }
                    });
                },
            );
            setting_row(
                ui,
                "透明度",
                "建议 20%–40%，避免遮挡内容",
                |ui, control_w| {
                    ui.spacing_mut().slider_width = (control_w - 88.0).clamp(150.0, 330.0);
                    if ui
                        .add(
                            egui::Slider::new(&mut config.watermark.opacity, 0.08..=0.9)
                                .custom_formatter(|n, _| format!("{:.0}%", n * 100.0))
                                .step_by(0.01)
                                .trailing_fill(true),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                },
            );
            // 当前栅格化实现仅在「平铺」位置应用旋转；其余位置隐藏该行，避免无效控件。
            if config.watermark.position == WatermarkPosition::Tiled {
                setting_row(
                    ui,
                    "旋转角度",
                    "负值逆时针；0° 为水平",
                    |ui, control_w| {
                        ui.spacing_mut().slider_width = (control_w - 94.0).clamp(150.0, 326.0);
                        if ui
                            .add(
                                egui::Slider::new(&mut config.watermark.angle_deg, -60.0..=60.0)
                                    .custom_formatter(|n, _| format!("{:.0}°", n))
                                    .step_by(1.0)
                                    .trailing_fill(true),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                    },
                );
            }
        },
    );

    callout(
        ui,
        Icon::Info,
        "导出时生效",
        "水印会在保存、复制与截图贴图时叠加到最终图像；编辑界面仅预览文字水印，图片水印与旋转以导出结果为准。",
        theme::palette().accent_hover,
    );
    changed
}

// ───────────────────────── 文字识别 ─────────────────────────

fn tab_ocr(ui: &mut Ui, config: &mut AppConfig) -> bool {
    let mut changed = false;
    card(
        ui,
        Icon::Ocr,
        "识别设置",
        "选择默认识别语言；「自动」跟随系统语言",
        |ui| {
            setting_row(
                ui,
                "默认识别语言",
                "可指定语言包，对新任务生效",
                |ui, control_w| {
                    let langs = ocr_languages();
                    let current_name = langs
                        .iter()
                        .find(|(t, _)| t == &config.ocr.preferred_language)
                        .map(|(_, n)| n.clone())
                        .unwrap_or_else(|| config.ocr.preferred_language.clone());
                    egui::ComboBox::from_id_salt("settings_ocr_lang")
                        .selected_text(current_name)
                        .width(control_w.min(300.0))
                        .height(240.0)
                        .show_ui(ui, |ui| {
                            for (tag, name) in langs {
                                if ui
                                    .selectable_label(
                                        config.ocr.preferred_language == tag.as_str(),
                                        format!("{name} ({tag})"),
                                    )
                                    .clicked()
                                {
                                    config.ocr.preferred_language = tag.clone();
                                    changed = true;
                                }
                            }
                        });
                },
            );
        },
    );

    card(
        ui,
        Icon::Shield,
        "运行方式",
        "调用 Windows 内置 OCR 引擎，全程本地离线处理",
        |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let _ = status_pill(ui, Icon::Shield, "本地离线", theme::palette().success);
                ui.add_space(6.0);
                let _ = status_pill(ui, Icon::Check, "无需联网", theme::palette().accent_hover);
                ui.add_space(6.0);
                let _ = status_pill(
                    ui,
                    Icon::Ocr,
                    "Windows.Media.Ocr",
                    theme::palette().text_dim,
                );
            });
            ui.add_space(10.0);
            ui.add(
                Label::new(
                    RichText::new(
                        "图像与识别结果不会上传。可在截图工具栏「OCR」、贴图右键菜单「识别文字」或历史记录中调用。",
                    )
                    .size(11.6)
                    .color(theme::palette().text_dim),
                )
                .wrap(),
            );
        },
    );
    changed
}

// ───────────────────────── 截图归档设置 ─────────────────────────

fn tab_archive(ui: &mut Ui, config: &mut AppConfig) -> bool {
    let mut changed = false;
    card(
        ui,
        Icon::History,
        "自动归档",
        "每次截图输出后自动保存一份历史快照，方便回看与重新编辑",
        |ui| {
            changed |= toggle_row(
                ui,
                "自动保存截图历史记录",
                "复制、保存、贴图或长截图后写入本地历史库；关闭后不再写入新记录",
                &mut config.history.enabled,
            );
        },
    );
    card(
        ui,
        Icon::Sliders,
        "清理策略",
        "达到保留上限或超过保留天数后，旧截图会在下次写入历史时自动清理；录屏不参与自动清理",
        |ui| {
            setting_row(
                ui,
                "保留上限",
                "截图库中最多保留的条数",
                |ui, control_w| {
                    let mut max_items = config.history.max_items as i32;
                    ui.spacing_mut().slider_width = (control_w - 88.0).clamp(150.0, 330.0);
                    if ui
                        .add(
                            egui::Slider::new(&mut max_items, 20..=500)
                                .suffix(" 条")
                                .step_by(1.0)
                                .trailing_fill(true),
                        )
                        .changed()
                    {
                        config.history.max_items = max_items as usize;
                        changed = true;
                    }
                },
            );
            setting_row(
                ui,
                "保留天数",
                "超期截图自动清理（含回收站）",
                |ui, control_w| {
                    let mut days = config.history.retention_days as i32;
                    ui.spacing_mut().slider_width = (control_w - 88.0).clamp(150.0, 330.0);
                    if ui
                        .add(
                            egui::Slider::new(&mut days, 1..=365)
                                .suffix(" 天")
                                .step_by(1.0)
                                .trailing_fill(true),
                        )
                        .changed()
                    {
                        config.history.retention_days = days as u32;
                        changed = true;
                    }
                },
            );
        },
    );
    callout(
        ui,
        Icon::Info,
        "本地存储与文件管理",
        "截图归档与录屏文件仅保存在本机；可在「文件管理」中查看、播放、整理截图与录屏，回收站也统一在那里管理。",
        theme::palette().accent_hover,
    );
    changed
}

// ───────────────────────── 系统偏好 ─────────────────────────

fn tab_system(
    ui: &mut Ui,
    state: &mut SettingsUiState,
    config: &mut AppConfig,
    cmd_tx: &Sender<AppCommand>,
) -> bool {
    let mut changed = false;
    let elevated = process_elevated();
    if !state.system.startup_loaded {
        state.system.autostart = crate::platform::startup::autostart_enabled();
        state.system.admin_autostart = crate::platform::startup::admin_autostart_enabled();
        state.system.startup_loaded = true;
    }

    card(
        ui,
        Icon::Settings,
        "主题外观",
        "浅色与深色模式会应用到整个界面，选择后立即生效并自动保存",
        |ui| {
            setting_row(
                ui,
                "界面主题",
                "浅色模式使用深色文字，便于阅读",
                |ui, _control_w| {
                    let options = [(ThemeMode::Light, "浅色"), (ThemeMode::Dark, "深色")];
                    if segmented(ui, "appearance_theme", &options, &mut config.ui.theme) {
                        theme::set_mode(config.ui.theme);
                        theme::apply_visual_style(ui.ctx());
                        changed = true;
                    }
                },
            );
        },
    );

    card(
        ui,
        Icon::Monitor,
        "悬浮小窗口",
        "控制启动时是否显示悬浮工具条及其背景透明度",
        |ui| {
            changed |= toggle_row(
                ui,
                "启动时显示悬浮小窗口",
                "关闭后下次启动仅驻留系统托盘，可从托盘重新显示",
                &mut config.ui.show_dock_on_startup,
            );
            setting_row(
                ui,
                "小窗口透明度",
                "数值越低，悬浮条越通透",
                |ui, control_w| {
                    ui.spacing_mut().slider_width = (control_w - 88.0).clamp(150.0, 330.0);
                    if ui
                        .add(
                            egui::Slider::new(&mut config.ui.dock_opacity, 0.4..=1.0)
                                .custom_formatter(|n, _| format!("{:.0}%", n * 100.0))
                                .step_by(0.01)
                                .trailing_fill(true),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                },
            );
        },
    );

    card(
        ui,
        Icon::Shield,
        "启动与权限",
        "管理员权限可捕获提权窗口，并让全局热键在管理员窗口前台生效；开机自启支持标准与管理员两种方式",
        |ui| {
            setting_row(
                ui,
                "当前权限",
                if elevated {
                    "已以管理员身份运行：可捕获并响应提权窗口，全局热键覆盖管理员窗口。"
                } else {
                    "标准权限：部分管理员窗口受 UIPI 限制，热键在其前台不生效。"
                },
                |ui, _control_w| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                        if elevated {
                            let pill = status_pill(
                                ui,
                                Icon::Check,
                                "管理员权限",
                                theme::palette().success,
                            );
                            let _ = pill.on_hover_text("可正常捕获并响应提权窗口");
                        } else {
                            let pill = status_pill(
                                ui,
                                Icon::Warning,
                                "标准用户",
                                theme::palette().warning,
                            );
                            let _ = pill.on_hover_text("部分管理员窗口无法识别边界或注入滚轮");
                            let resp =
                                icon_text_button(ui, Icon::Shield, "以管理员身份重启", false)
                                    .on_hover_text(
                                        "重启并请求 UAC 管理员授权；正在进行的截图/录制会结束",
                                    );
                            if resp.clicked() {
                                state.system.notice = Some((
                                    "正在请求管理员权限，请在系统 UAC 弹窗中确认…".to_string(),
                                    false,
                                ));
                                let _ = cmd_tx.send(AppCommand::RelaunchElevated);
                            }
                        }
                    });
                },
            );

            // 普通开机自启（HKCU Run 项，标准权限启动）
            let mut autostart = state.system.autostart;
            if toggle_row(
                ui,
                "开机自启动",
                "登录 Windows 后自动启动 FlashCap（标准权限，写入当前用户启动项）",
                &mut autostart,
            ) {
                let desired = autostart;
                let result = crate::platform::startup::set_autostart(desired);
                state.system.notice = Some(match result {
                    Ok(()) if desired => (
                        "已开启开机自启动：下次登录 Windows 后将自动启动 FlashCap（标准权限）"
                            .to_string(),
                        false,
                    ),
                    Ok(()) => ("已关闭开机自启动".to_string(), false),
                    Err(e) => (e, true),
                });
                state.system.autostart = crate::platform::startup::autostart_enabled();
                state.system.admin_autostart = crate::platform::startup::admin_autostart_enabled();
            }

            // 管理员开机自启（登录计划任务 /RL HIGHEST；需要当前已是管理员）
            if elevated {
                let mut admin_autostart = state.system.admin_autostart;
                if toggle_row(
                    ui,
                    "以管理员身份开机自启动",
                    "创建登录计划任务（最高权限）：开机后直接以管理员身份运行、不弹 UAC；开启后替代普通自启",
                    &mut admin_autostart,
                ) {
                    let desired = admin_autostart;
                    let result = crate::platform::startup::set_admin_autostart(desired);
                    state.system.notice = Some(match result {
                        Ok(()) if desired => (
                            "已开启管理员开机自启动：下次登录将以管理员权限自动启动 FlashCap（不弹 UAC）"
                                .to_string(),
                            false,
                        ),
                        Ok(()) => ("已关闭管理员开机自启动".to_string(), false),
                        Err(e) => (e, true),
                    });
                    state.system.autostart = crate::platform::startup::autostart_enabled();
                    state.system.admin_autostart =
                        crate::platform::startup::admin_autostart_enabled();
                }
            } else if state.system.admin_autostart {
                setting_row(
                    ui,
                    "管理员开机自启动",
                    "已设置管理员登录计划任务；关闭需以管理员身份重启后操作",
                    |ui, _control_w| {
                        let pill =
                            status_pill(ui, Icon::Shield, "已启用", theme::palette().success);
                        let _ = pill.on_hover_text("下次登录将以管理员权限自动启动");
                    },
                );
            } else {
                setting_row(
                    ui,
                    "以管理员身份开机自启动",
                    "需先点击上方「以管理员身份重启」获得管理员权限后设置",
                    |ui, _control_w| {
                        let pill = status_pill(
                            ui,
                            Icon::Warning,
                            "需管理员权限",
                            theme::palette().warning,
                        );
                        let _ = pill.on_hover_text("以管理员身份重启后可开启");
                    },
                );
            }

            if let Some((message, error)) = &state.system.notice {
                ui.add_space(4.0);
                let tone = if *error {
                    theme::palette().warning
                } else {
                    theme::palette().success
                };
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                    draw_icon(
                        ui.painter(),
                        Rect::from_center_size(r.center(), Vec2::splat(14.0)),
                        if *error { Icon::Warning } else { Icon::Check },
                        tone,
                        1.7,
                    );
                    ui.add_space(5.0);
                    ui.add(Label::new(RichText::new(message).size(11.3).color(tone)).wrap());
                });
            }
        },
    );

    card(
        ui,
        Icon::Info,
        "关于 FlashCap",
        "版本与本地配置信息",
        |ui| {
            setting_row(ui, "版本", "", |ui, _control_w| {
                ui.label(
                    RichText::new(format!("FlashCap v{}", env!("CARGO_PKG_VERSION")))
                        .size(12.6)
                        .monospace()
                        .color(theme::palette().text),
                );
            });
            setting_row(
                ui,
                "配置文件",
                "除快捷键外，修改即时写入",
                |ui, _control_w| {
                    let full = AppConfig::config_file_path().display().to_string();
                    let resp = ui.add(
                        Label::new(
                            RichText::new(compact_path(&full, 58))
                                .size(11.5)
                                .monospace()
                                .color(theme::palette().text_dim),
                        )
                        .wrap(),
                    );
                    let _ = resp.on_hover_text(full);
                },
            );
        },
    );

    changed
}
