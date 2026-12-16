//! 录制交互界面（v1.2 / F-REC-01）
//! - 录制范围选择工作台：横向工具栏风格（范围入口 + 常用视频尺寸预设 + 底部信息条）、键盘 1/2/3、Esc 退出
//! - 3 秒倒计时提示（可取消）
//! - 录制中悬浮控制条（录制状态、计时、帧数/格式、暂停/继续、结束并保存）

use crate::core::config::RecordConfig;
use crate::core::recorder::RecordRegion;
use crate::ui::icons::{Icon, danger_icon_text_button, draw_icon, icon_text_button};
use crate::ui::theme;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Key, Label, Layout, Margin,
    Pos2, Rect, Response, RichText, Sense, Stroke, Ui, Vec2, ViewportBuilder, ViewportCommand,
    ViewportId,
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

/// 范围选择窗返回给 App 的动作。
pub enum RecordSetupAction {
    /// 用户选择了某类录制范围
    Start(RecordScopeChoice),
    /// 常用视频尺寸预设：先跟随鼠标定位固定尺寸区域，单击确认后进入倒计时
    StartPreset {
        width: u32,
        height: u32,
    },
    Cancel,
    /// 打开设置中心「屏幕录制」页（App 负责关闭范围窗并定位设置页）
    OpenSettings,
}

/// 范围选择窗展示所需的当前录制配置摘要（由 App 组装）。
pub struct RecordSetupInfo<'a> {
    /// 如 "MP4 视频 (H.264)" / "GIF 动图"
    pub format_label: &'a str,
    /// "mp4" / "gif"
    pub format_ext: &'a str,
    /// 实际生效帧率（GIF 已按 20 上限收敛）
    pub fps: u32,
    /// 当前格式的时长上限（秒）
    pub max_duration_secs: u32,
    /// 光标所在显示器的物理像素宽高；用于过滤能完整放下的尺寸预设与窗口定位
    pub monitor_size: (u32, u32),
    /// 默认保存目录
    pub save_dir: &'a std::path::Path,
    /// 开始录制热键；可能为空
    pub hotkey: &'a str,
}

// ───────────────────────── 通用小工具 ─────────────────────────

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

fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// 把秒数格式化为 `MM:SS`（超过 99 分钟时分钟位自然增长）。
fn mmss(secs: u32) -> String {
    let s = secs.min(359_999);
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// 把浮点秒数格式化为 `MM:SS`；对 NaN/负数/超大值做保护，避免异常显示。
fn elapsed_label(elapsed_secs: f32) -> String {
    let secs = if elapsed_secs.is_finite() {
        elapsed_secs.clamp(0.0, 359_999.0)
    } else {
        0.0
    };
    let total = secs.floor() as u64;
    format!("{:02}:{:02}", total / 60, total % 60)
}

fn ext_suffix(ext: &str) -> String {
    let ext = ext.trim().trim_start_matches('.');
    if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    }
}

fn hrule(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(0), color);
}

/// 由主视口监视器尺寸估算居中位置（多屏原点信息不可得时退化为主屏居中）。
fn centered_position(ctx: &egui::Context, w: f32, h: f32) -> [f32; 2] {
    let monitor = ctx
        .input(|i| i.viewport().monitor_size)
        .unwrap_or(Vec2::new(1920.0, 1080.0));
    let monitor = Vec2::new(monitor.x.max(320.0), monitor.y.max(240.0));
    [
        ((monitor.x - w) * 0.5).max(0.0),
        ((monitor.y - h) * 0.5).max(0.0),
    ]
}

// ───────────────────────── 常用视频尺寸预设 ─────────────────────────

#[derive(Clone, Copy)]
struct VideoPreset {
    width: u32,
    height: u32,
    ratio: &'static str,
    tag: &'static str,
}

/// 常用视频尺寸（按显示器过滤后展示；1920×1080 屏展示 4 个，4K 屏展示全部 7 个）。
const VIDEO_PRESETS: [VideoPreset; 7] = [
    VideoPreset {
        width: 1920,
        height: 1080,
        ratio: "16:9",
        tag: "全高清",
    },
    VideoPreset {
        width: 1280,
        height: 720,
        ratio: "16:9",
        tag: "高清",
    },
    VideoPreset {
        width: 2560,
        height: 1440,
        ratio: "16:9",
        tag: "2K",
    },
    VideoPreset {
        width: 3840,
        height: 2160,
        ratio: "16:9",
        tag: "4K",
    },
    VideoPreset {
        width: 1440,
        height: 1080,
        ratio: "4:3",
        tag: "演示",
    },
    VideoPreset {
        width: 1080,
        height: 1080,
        ratio: "1:1",
        tag: "方形",
    },
    VideoPreset {
        width: 1080,
        height: 1920,
        ratio: "9:16",
        tag: "竖屏",
    },
];

/// 显示器尺寸缺失/异常时按 1920×1080 兜底（与常见默认桌面一致）。
fn effective_monitor_size(monitor_size: (u32, u32)) -> (u32, u32) {
    if monitor_size.0 >= 320 && monitor_size.1 >= 240 {
        monitor_size
    } else {
        (1920, 1080)
    }
}

/// 只保留能完整放进当前显示器的预设；若显示器过小导致一个都放不下，
/// 再按 1280×720 / 1920×1080 兜底筛选（仍然只取放得下的）。
fn presets_for_monitor(monitor_size: (u32, u32)) -> Vec<VideoPreset> {
    let (mw, mh) = effective_monitor_size(monitor_size);
    let fits = |p: &VideoPreset| p.width <= mw && p.height <= mh;
    let list: Vec<VideoPreset> = VIDEO_PRESETS.iter().copied().filter(fits).collect();
    if !list.is_empty() {
        return list;
    }
    VIDEO_PRESETS
        .iter()
        .copied()
        .filter(|p| (p.width == 1280 && p.height == 720) || (p.width == 1920 && p.height == 1080))
        .filter(fits)
        .collect()
}

/// 单行最多放几个预设：至少 108px 宽，宽屏可一排 7 个，窄屏自动换行。
fn preset_columns(avail: f32, count: usize) -> usize {
    if count == 0 {
        return 1;
    }
    let max_cols = (((avail + PRESET_GAP) / (PRESET_MIN_W + PRESET_GAP)).floor() as usize).max(1);
    count.min(max_cols)
}

fn preset_card_width(avail: f32, cols: usize) -> f32 {
    let cols = cols.max(1);
    ((avail - PRESET_GAP * (cols as f32 - 1.0)) / cols as f32).clamp(96.0, PRESET_MAX_W)
}

// ───────────────────────── 范围选择窗 ─────────────────────────

const SETUP_W: f32 = 840.0;
const SETUP_H: f32 = 390.0;
const SETUP_PAD_X: i8 = 18;
const SETUP_PAD_Y: i8 = 14;
/// 小屏自适应时的最小窗口宽度（再窄三张范围卡会放不下说明文字）。
const SETUP_MIN_W: f32 = 740.0;
const SETUP_MARGIN: f32 = 16.0;
const SCOPE_CARD_H: f32 = 78.0;
const SCOPE_CARD_GAP: f32 = 10.0;
const PRESET_H: f32 = 64.0;
const PRESET_GAP: f32 = 7.0;
const PRESET_MIN_W: f32 = 108.0;
const PRESET_MAX_W: f32 = 204.0;
const PRESET_ROW_STEP: f32 = PRESET_H + PRESET_GAP;

/// 范围窗布局（按光标所在显示器计算并缓存到 egui 临时数据，避免每帧枚举显示器）。
#[derive(Clone, Copy)]
struct SetupLayout {
    key: (u32, u32, u32),
    win_w: f32,
    win_h: f32,
    pos: [f32; 2],
}

fn setup_layout_id() -> egui::Id {
    egui::Id::unique("flashcap_record_setup_layout_v3")
}

/// 查找光标所在显示器（复用录制区域→显示器的查询逻辑；1×1 区域即光标点）。
fn cursor_monitor_rect() -> Option<PhysicalMonitor> {
    let (cx, cy) = crate::platform::windows_util::get_cursor_screen_pos()?;
    query_monitor_for_region(RecordRegion::new(cx, cy, 1, 1))
}

fn compute_setup_layout(ctx: &egui::Context, info: &RecordSetupInfo<'_>, ppp: f32) -> SetupLayout {
    let effective = effective_monitor_size(info.monitor_size);
    let key = (effective.0, effective.1, ppp.to_bits());
    let ctx_mon = ctx
        .input(|i| i.viewport().monitor_size)
        .unwrap_or(Vec2::new(1920.0, 1080.0));
    let ctx_mon = Vec2::new(ctx_mon.x.max(320.0), ctx_mon.y.max(240.0));

    // 优先把范围窗放在光标所在显示器（也是预设尺寸的过滤基准）；无法定位光标显示器时
    // 退回 App 传入的显示器尺寸 / 主视口监视器尺寸。
    let monitor = cursor_monitor_rect().unwrap_or_else(|| {
        let (w, h) = if info.monitor_size.0 >= 320 && info.monitor_size.1 >= 240 {
            info.monitor_size
        } else {
            (
                (ctx_mon.x * ppp).round().max(320.0) as u32,
                (ctx_mon.y * ppp).round().max(240.0) as u32,
            )
        };
        PhysicalMonitor {
            x: 0,
            y: 0,
            width: w,
            height: h,
        }
    });

    let mon_x = monitor.x as f32 / ppp;
    let mon_y = monitor.y as f32 / ppp;
    let mon_w = (monitor.width as f32 / ppp).max(320.0);
    let mon_h = (monitor.height as f32 / ppp).max(240.0);

    // 常规窗口收紧到 840×352；显示器不够宽时收缩窗口，预设换行时向下增高（封顶不超屏）。
    let win_w = SETUP_W.min((mon_w - SETUP_MARGIN).max(SETUP_MIN_W));
    let content_w = (win_w - SETUP_PAD_X as f32 * 2.0).max(120.0);
    let presets = presets_for_monitor(info.monitor_size);
    let cols = preset_columns(content_w, presets.len());
    let rows = if presets.is_empty() {
        1
    } else {
        presets.len().div_ceil(cols.max(1))
    };
    let base_h = SETUP_H + (rows.saturating_sub(1) as f32) * PRESET_ROW_STEP;
    let win_h = base_h.min((mon_h - SETUP_MARGIN).max(300.0));
    let pos = [
        mon_x + ((mon_w - win_w) * 0.5).max(0.0),
        mon_y + ((mon_h - win_h) * 0.5).max(0.0),
    ];
    SetupLayout {
        key,
        win_w,
        win_h,
        pos,
    }
}

/// 录制启动前的范围选择工作台（独立小窗）。
/// 返回 Some(action) 表示用户已做出决定；同时会把 `open` 置为 false。
pub fn render_record_setup(
    ctx: &egui::Context,
    open: &mut bool,
    info: &RecordSetupInfo<'_>,
    record: &mut RecordConfig,
) -> Option<RecordSetupAction> {
    let layout_id = setup_layout_id();
    if !*open {
        // 关闭期间清掉布局缓存：下次打开重新按光标所在显示器定位。
        ctx.data_mut(|d| d.remove::<SetupLayout>(layout_id));
        return None;
    }

    let ppp = ctx.pixels_per_point().max(1.0);
    let effective = effective_monitor_size(info.monitor_size);
    let expected_key = (effective.0, effective.1, ppp.to_bits());
    let layout = match ctx.data_mut(|d| d.get_temp::<SetupLayout>(layout_id)) {
        Some(cached) if cached.key == expected_key => cached,
        _ => {
            let computed = compute_setup_layout(ctx, info, ppp);
            ctx.data_mut(|d| d.insert_temp(layout_id, computed));
            computed
        }
    };
    let presets = presets_for_monitor(info.monitor_size);

    let vp_id = ViewportId::from_hash_of("flashcap_record_setup");
    let builder = ViewportBuilder::default()
        .with_title("FlashCap 屏幕录制")
        .with_inner_size([layout.win_w, layout.win_h])
        .with_resizable(false)
        .with_always_on_top()
        .with_position(layout.pos);

    let mut action: Option<RecordSetupAction> = None;

    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let vp_ctx = vp_ui.ctx().clone();

        // 关闭按钮 / Alt+F4：视为取消，避免留下悬空窗口状态。
        if vp_ctx.input(|i| i.viewport().close_requested()) {
            action = Some(RecordSetupAction::Cancel);
            return;
        }

        // 键盘：Esc 取消；1/2/3 直接选择三种范围（不拦截其他按键）。
        let mut key_action: Option<RecordSetupAction> = None;
        vp_ctx.input(|i| {
            let plain = !i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.command;
            if i.key_pressed(Key::Escape) {
                key_action = Some(RecordSetupAction::Cancel);
            } else if plain && i.key_pressed(Key::Num1) {
                key_action = Some(RecordSetupAction::Start(RecordScopeChoice::Selection));
            } else if plain && i.key_pressed(Key::Num2) {
                key_action = Some(RecordSetupAction::Start(RecordScopeChoice::CurrentMonitor));
            } else if plain && i.key_pressed(Key::Num3) {
                key_action = Some(RecordSetupAction::Start(RecordScopeChoice::AllMonitors));
            }
        });
        if key_action.is_some() {
            action = key_action;
            return;
        }

        let panel_frame = Frame::NONE
            .fill(theme::palette().bg_panel)
            .inner_margin(Margin::symmetric(SETUP_PAD_X, SETUP_PAD_Y));
        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(vp_ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                // 纯文本行不需要默认 28px 的交互高度；压紧后窗口可完整容纳全部内容。
                ui.spacing_mut().interact_size.y = 20.0;

                // ── 顶部标题区：录制徽标 + 标题 + 配置胶囊 + 本地徽标 / 录制设置 / 取消 ──
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let (badge, _) = ui.allocate_exact_size(Vec2::splat(42.0), Sense::hover());
                    ui.painter().rect_filled(
                        badge,
                        CornerRadius::same(12),
                        blend(theme::palette().bg_panel, theme::palette().danger, 0.22),
                    );
                    ui.painter().rect_stroke(
                        badge,
                        CornerRadius::same(12),
                        Stroke::new(
                            1.0,
                            blend(theme::palette().border_soft, theme::palette().danger, 0.38),
                        ),
                        egui::StrokeKind::Inside,
                    );
                    draw_icon(
                        ui.painter(),
                        Rect::from_center_size(badge.center(), Vec2::splat(theme::ICON_24)),
                        Icon::Record,
                        theme::palette().danger,
                        2.0,
                    );
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 5.0;
                        ui.label(
                            RichText::new("屏幕录制")
                                .size(18.0)
                                .strong()
                                .color(theme::palette().text),
                        );
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                            meta_chip(ui, info.format_label);
                            meta_chip(ui, &format!("{} fps", info.fps));
                            meta_chip(ui, &format!("最长 {}", mmss(info.max_duration_secs)));
                            meta_chip(ui, "3 秒倒计时");
                        });
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_text_button(ui, Icon::Close, "取消", false)
                            .on_hover_text("取消录制（Esc）")
                            .clicked()
                        {
                            action = Some(RecordSetupAction::Cancel);
                        }
                        ui.add_space(8.0);
                        if icon_text_button(ui, Icon::Sliders, "录制设置", false)
                            .on_hover_text("打开设置中心「屏幕录制」页，调整格式、帧率与时长上限")
                            .clicked()
                        {
                            action = Some(RecordSetupAction::OpenSettings);
                        }
                        ui.add_space(10.0);
                        local_badge(ui);
                    });
                });

                ui.add_space(10.0);
                hrule(ui, theme::palette().border_soft);
                ui.add_space(10.0);

                // ── 范围选择：横向三张卡片，点击后进入对应范围流程 ──
                section_header(
                    ui,
                    Icon::Region,
                    "选择录制范围",
                    "范围确认后倒计时 3 秒 · 快捷键 1 / 2 / 3 · Esc 取消",
                );
                ui.add_space(7.0);

                let choices: [(&'static str, Icon, &str, &str, RecordScopeChoice, &str); 3] = [
                    (
                        "1",
                        Icon::Region,
                        "自定义区域 / 窗口",
                        "拖动框选，或单击窗口",
                        RecordScopeChoice::Selection,
                        "进入框选：拖动选择区域，单击窗口直接录制（快捷键 1）",
                    ),
                    (
                        "2",
                        Icon::Monitor,
                        "当前屏幕（全屏）",
                        "录制光标所在显示器",
                        RecordScopeChoice::CurrentMonitor,
                        "录制光标所在显示器全屏（快捷键 2）",
                    ),
                    (
                        "3",
                        Icon::Monitors,
                        "所有显示器",
                        "拼接全部显示器画面",
                        RecordScopeChoice::AllMonitors,
                        "录制全部显示器拼接画面（快捷键 3）",
                    ),
                ];
                let avail = ui.available_width();
                let scope_w = ((avail - SCOPE_CARD_GAP * 2.0) / 3.0).max(120.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(SCOPE_CARD_GAP, 0.0);
                    for (key, icon, title, desc, choice, tooltip) in choices {
                        if scope_tool_card(ui, scope_w, key, icon, title, desc, tooltip) {
                            action = Some(RecordSetupAction::Start(choice));
                        }
                    }
                });

                ui.add_space(12.0);

                // ── 常用视频尺寸：按当前显示器过滤，点击后进入鼠标定位预览 ──
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                    draw_icon(
                        ui.painter(),
                        Rect::from_center_size(r.center(), Vec2::splat(14.0)),
                        Icon::Monitor,
                        theme::palette().accent_hover,
                        1.8,
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("常用视频尺寸")
                            .size(12.8)
                            .strong()
                            .color(theme::palette().text),
                    );
                    ui.add_space(8.0);
                    monitor_chip(ui, effective);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("移动鼠标定位区域 · 单击确认后倒计时")
                                .size(10.6)
                                .color(theme::palette().text_muted),
                        );
                    });
                });
                ui.add_space(7.0);

                if presets.is_empty() {
                    empty_presets_row(ui);
                } else {
                    let cols = preset_columns(avail, presets.len()).max(1);
                    let tile_w = preset_card_width(avail, cols);
                    for (row_idx, row) in presets.chunks(cols).enumerate() {
                        if row_idx > 0 {
                            ui.add_space(PRESET_GAP);
                        }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(PRESET_GAP, 0.0);
                            for preset in row {
                                if preset_tile(ui, tile_w, *preset) {
                                    action = Some(RecordSetupAction::StartPreset {
                                        width: preset.width,
                                        height: preset.height,
                                    });
                                }
                            }
                        });
                    }
                }

                ui.add_space(8.0);
                audio_capture_row(ui, info, record);
                ui.add_space(10.0);

                // ── 底部信息条：保存目录 / 热键 / 输出格式 ──
                info_bar(ui, info);
            });
    });

    if action.is_some() {
        *open = false;
        // 本次打开结束：清掉布局缓存，下次打开按当时的光标显示器重新定位。
        ctx.data_mut(|d| d.remove::<SetupLayout>(layout_id));
    }
    action
}

fn audio_capture_row(ui: &mut Ui, info: &RecordSetupInfo<'_>, record: &mut RecordConfig) {
    let supports_audio = info.format_ext.eq_ignore_ascii_case("mp4");
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
        draw_icon(
            ui.painter(),
            Rect::from_center_size(r.center(), Vec2::splat(14.0)),
            Icon::Volume,
            theme::palette().accent_hover,
            1.8,
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new("音频来源")
                .size(12.2)
                .strong()
                .color(theme::palette().text),
        );
        ui.add_space(10.0);
        let system_changed = compact_audio_toggle(
            ui,
            Icon::Volume,
            "系统声音",
            &mut record.capture_system_audio,
            supports_audio,
            "采集默认播放设备的系统声音（WASAPI）",
        );
        let microphone_changed = compact_audio_toggle(
            ui,
            Icon::Mic,
            "麦克风",
            &mut record.capture_microphone,
            supports_audio,
            "采集 Windows 默认麦克风输入",
        );
        if system_changed || microphone_changed {
            ui.ctx().request_repaint();
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let hint = if supports_audio {
                "可在录制设置中调整"
            } else {
                "GIF 不包含音轨"
            };
            ui.label(
                RichText::new(hint)
                    .size(10.5)
                    .color(theme::palette().text_muted),
            );
        });
    });
}

fn compact_audio_toggle(
    ui: &mut Ui,
    icon: Icon,
    title: &str,
    value: &mut bool,
    enabled: bool,
    tooltip: &str,
) -> bool {
    let (rect, mut response) = ui.allocate_exact_size(Vec2::new(124.0, 28.0), Sense::click());
    let id = response.id;
    let t = ui.ctx().animate_bool(id.with("value"), *value);
    let hovered = enabled && response.hovered();
    let fill = if *value {
        blend(theme::palette().bg_surface, theme::palette().accent, 0.15)
    } else if hovered {
        theme::palette().bg_surface_hover
    } else {
        theme::palette().bg_inset
    };
    let edge = if *value {
        theme::palette().accent_border
    } else {
        theme::palette().border_soft
    };
    let text_color = if enabled {
        if *value {
            theme::palette().text
        } else {
            theme::palette().text_dim
        }
    } else {
        theme::palette().text_muted
    };

    ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, edge),
        egui::StrokeKind::Inside,
    );
    draw_icon(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.min.x + 16.0, rect.center().y),
            Vec2::splat(14.0),
        ),
        icon,
        if enabled && *value {
            theme::palette().accent_hover
        } else {
            text_color
        },
        1.55,
    );
    ui.painter().text(
        Pos2::new(rect.min.x + 29.0, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(10.8),
        text_color,
    );

    let switch = Rect::from_min_size(
        Pos2::new(rect.max.x - 34.0, rect.center().y - 8.0),
        Vec2::new(25.0, 16.0),
    );
    let switch_bg = if *value {
        theme::palette().accent
    } else {
        theme::palette().border
    };
    ui.painter()
        .rect_filled(switch, CornerRadius::same(8), switch_bg);
    let knob_x = egui::lerp(switch.left() + 8.0..=switch.right() - 8.0, t);
    ui.painter()
        .circle_filled(Pos2::new(knob_x, switch.center().y), 5.5, Color32::WHITE);

    if !enabled {
        response = response.on_hover_text("音频轨道仅适用于 MP4 格式");
    } else {
        response = response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tooltip);
    }
    if enabled && response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    response.changed()
}

/// 顶部配置摘要胶囊（格式 / 帧率 / 时长 / 倒计时）。
fn meta_chip(ui: &mut Ui, text: &str) {
    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.spacing_mut().interact_size.y = 14.0;
            ui.label(
                RichText::new(text)
                    .size(10.6)
                    .color(theme::palette().text_dim),
            );
        });
}

/// 分组标题：图标 + 标题 + 右侧提示。
fn section_header(ui: &mut Ui, icon: Icon, title: &str, hint: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
        draw_icon(
            ui.painter(),
            Rect::from_center_size(r.center(), Vec2::splat(14.0)),
            icon,
            theme::palette().accent_hover,
            1.8,
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new(title)
                .size(12.8)
                .strong()
                .color(theme::palette().text),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(hint)
                    .size(10.8)
                    .color(theme::palette().text_muted),
            );
        });
    });
}

fn local_badge(ui: &mut Ui) {
    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let (r, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                ui.painter()
                    .circle_filled(r.center(), 3.0, theme::palette().success);
                ui.add_space(5.0);
                ui.label(
                    RichText::new("本地录制")
                        .size(10.6)
                        .color(theme::palette().text_dim),
                );
            });
        });
}

/// 范围工具卡：图标 + 标题 + 快捷键徽标 + 说明与开始提示；返回 true 表示被点击。
fn scope_tool_card(
    ui: &mut Ui,
    width: f32,
    key: &'static str,
    icon: Icon,
    title: &str,
    desc: &str,
    tooltip: &str,
) -> bool {
    let (_, rect) = ui.allocate_space(Vec2::new(width, SCOPE_CARD_H));
    let id = ui.make_persistent_id(("flashcap_record_scope", key));
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let focused = resp.has_focus();
    // 悬停动画：背景、描边与图标颜色平滑过渡
    let t = ui.ctx().animate_bool(id.with("hover_anim"), hovered);
    let cr = CornerRadius::same(theme::RADIUS_CARD);

    {
        let p = ui.painter();
        let base_fill = blend(
            theme::palette().bg_surface,
            theme::palette().bg_surface_hover,
            t,
        );
        let fill = if pressed {
            theme::palette().bg_pressed
        } else if focused {
            blend(base_fill, theme::palette().accent, 0.10)
        } else {
            base_fill
        };
        p.rect_filled(rect, cr, fill);
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(
                if hovered { 1.4 } else { 1.0 },
                if focused {
                    theme::palette().accent_focus
                } else {
                    blend(
                        theme::palette().border_soft,
                        blend(theme::palette().border, theme::palette().accent, 0.55),
                        t,
                    )
                },
            ),
            egui::StrokeKind::Inside,
        );

        // 图标徽标
        let badge = Rect::from_min_size(
            Pos2::new(rect.min.x + 12.0, rect.min.y + 10.0),
            Vec2::splat(36.0),
        );
        p.rect_filled(
            badge,
            CornerRadius::same(theme::RADIUS_CONTROL),
            blend(fill, theme::palette().accent, 0.14 + 0.12 * t),
        );
        draw_icon(
            p,
            Rect::from_center_size(badge.center(), Vec2::splat(20.0)),
            icon,
            blend(theme::palette().accent, theme::palette().accent_hover, t),
            1.9,
        );

        // 标题
        p.text(
            Pos2::new(rect.min.x + 58.0, rect.min.y + 27.0),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(13.8),
            theme::palette().text,
        );

        // 右上角快捷键徽标
        let kb = Rect::from_min_size(
            Pos2::new(rect.max.x - 12.0 - 26.0, rect.min.y + 10.0),
            Vec2::new(26.0, 22.0),
        );
        p.rect_filled(
            kb,
            CornerRadius::same(theme::RADIUS_CONTROL),
            blend(
                theme::palette().bg_inset,
                with_alpha(theme::palette().accent, 40),
                t,
            ),
        );
        p.rect_stroke(
            kb,
            CornerRadius::same(theme::RADIUS_CONTROL),
            Stroke::new(
                1.0,
                blend(
                    theme::palette().border_soft,
                    blend(theme::palette().border, theme::palette().accent, 0.45),
                    t,
                ),
            ),
            egui::StrokeKind::Inside,
        );
        p.text(
            kb.center(),
            Align2::CENTER_CENTER,
            key,
            FontId::proportional(11.0),
            blend(theme::palette().text_dim, theme::palette().text, t),
        );

        // 说明（位于图标行下方，整行宽度）
        p.text(
            Pos2::new(rect.min.x + 58.0, rect.min.y + 44.0),
            Align2::LEFT_TOP,
            desc,
            FontId::proportional(11.2),
            blend(theme::palette().text_dim, theme::palette().text, 0.25 * t),
        );

        // 右下角播放标识常驻提示可点击；悬停时加深底色与强调色。
        let action_center = Pos2::new(rect.max.x - 20.0, rect.max.y - 17.0);
        p.circle_filled(
            action_center,
            10.0,
            blend(
                theme::palette().bg_inset,
                with_alpha(theme::palette().accent, 72),
                t,
            ),
        );
        draw_icon(
            p,
            Rect::from_center_size(action_center, Vec2::splat(12.0)),
            Icon::Play,
            blend(
                theme::palette().text_muted,
                theme::palette().accent_hover,
                t,
            ),
            1.6,
        );
    }

    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip)
        .clicked()
}

/// 当前显示器尺寸小标签（说明预设过滤基准）。
fn monitor_chip(ui: &mut Ui, monitor: (u32, u32)) {
    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
        .inner_margin(Margin::symmetric(7, 3))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.spacing_mut().interact_size.y = 14.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let (r, _) = ui.allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(r.center(), Vec2::splat(10.0)),
                    Icon::Monitor,
                    theme::palette().text_muted,
                    1.4,
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("当前显示器 {}×{}", monitor.0, monitor.1))
                        .size(10.2)
                        .color(theme::palette().text_muted),
                );
            });
        });
}

/// 单个尺寸预设卡片：比例示意图 + 大号尺寸 + 比例/用途说明，居中排版；返回 true 表示被点击。
fn preset_tile(ui: &mut Ui, width: f32, preset: VideoPreset) -> bool {
    let (_, rect) = ui.allocate_space(Vec2::new(width, PRESET_H));
    let id = ui.make_persistent_id(("flashcap_record_preset", preset.width, preset.height));
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let focused = resp.has_focus();
    let t = ui.ctx().animate_bool(id.with("hover_anim"), hovered);
    let cr = CornerRadius::same(theme::RADIUS_CARD);

    {
        let p = ui.painter();
        let fill = if pressed {
            theme::palette().bg_pressed
        } else if focused {
            blend(theme::palette().bg_inset, theme::palette().accent, 0.18)
        } else {
            blend(
                theme::palette().bg_inset,
                blend(theme::palette().bg_surface, theme::palette().accent, 0.16),
                t,
            )
        };
        p.rect_filled(rect, cr, fill);
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(
                if hovered { 1.4 } else { 1.0 },
                if focused {
                    theme::palette().accent_focus
                } else {
                    blend(
                        theme::palette().border_soft,
                        theme::palette().accent_border,
                        t,
                    )
                },
            ),
            egui::StrokeKind::Inside,
        );

        // 比例示意图：按预设宽高比绘制小圆角矩形
        let ratio = preset.width as f32 / preset.height.max(1) as f32;
        let max_w = 26.0_f32;
        let max_h = 16.0_f32;
        let (gw, gh) = if ratio >= max_w / max_h {
            (max_w, (max_w / ratio).max(5.0))
        } else {
            ((max_h * ratio).max(5.0), max_h)
        };
        let glyph = Rect::from_center_size(
            Pos2::new(rect.center().x, rect.min.y + 17.0),
            Vec2::new(gw, gh),
        );
        if t > 0.01 {
            p.rect_filled(
                glyph,
                CornerRadius::same(2),
                with_alpha(theme::palette().accent, (t * 46.0) as u8),
            );
        }
        p.rect_stroke(
            glyph,
            CornerRadius::same(2),
            Stroke::new(
                1.6,
                blend(
                    theme::palette().text_muted,
                    theme::palette().accent_hover,
                    t,
                ),
            ),
            egui::StrokeKind::Inside,
        );

        p.text(
            Pos2::new(rect.center().x, rect.min.y + 41.0),
            Align2::CENTER_CENTER,
            format!("{}×{}", preset.width, preset.height),
            FontId::proportional(12.6),
            blend(theme::palette().text, theme::palette().accent_hover, t),
        );
        p.text(
            Pos2::new(rect.center().x, rect.min.y + 56.0),
            Align2::CENTER_CENTER,
            format!("{} · {}", preset.ratio, preset.tag),
            FontId::proportional(10.2),
            blend(theme::palette().text_muted, theme::palette().text_dim, t),
        );
    }

    let tooltip = format!(
        "移动鼠标定位并单击确认 {}×{}（{} · {}），随后开始倒计时",
        preset.width, preset.height, preset.ratio, preset.tag
    );
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip)
        .clicked()
}

/// 显示器过小、没有任何可完整放下的预设时的占位说明。
fn empty_presets_row(ui: &mut Ui) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), PRESET_H), Sense::hover());
    let p = ui.painter();
    p.rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS_CARD),
        theme::palette().bg_inset,
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_CARD),
        Stroke::new(1.0, theme::palette().border_soft),
        egui::StrokeKind::Inside,
    );
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + 24.0, rect.center().y),
        Vec2::splat(14.0),
    );
    draw_icon(p, icon_rect, Icon::Info, theme::palette().text_muted, 1.5);
    p.text(
        Pos2::new(rect.min.x + 40.0, rect.center().y),
        Align2::LEFT_CENTER,
        "当前显示器尺寸较小，暂无可完整放下的常用尺寸；请使用上方范围入口开始录制",
        FontId::proportional(11.2),
        theme::palette().text_dim,
    );
}

/// 底部信息条：保存目录（截断 + tooltip）｜热键提示｜输出格式与自动入库。
fn info_bar(ui: &mut Ui, info: &RecordSetupInfo<'_>) {
    Frame::NONE
        .fill(theme::palette().bg_surface)
        .stroke(Stroke::new(1.0, theme::palette().border_soft))
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(Margin::symmetric(14, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            let avail = ui.available_width();
            let full = info.save_dir.display().to_string();
            let empty = full.trim().is_empty();
            let shown = if empty {
                "未设置，将回退到程序当前工作目录".to_string()
            } else {
                full.clone()
            };
            let path_color = if empty {
                theme::palette().warning
            } else {
                theme::palette().text
            };

            let hotkey = info.hotkey.trim();
            let hot_text = if hotkey.is_empty() {
                "未设置录制热键".to_string()
            } else {
                format!("热键 {hotkey}")
            };
            let ext = ext_suffix(info.format_ext);
            let out_text = if ext.is_empty() {
                "自动加入文件管理".to_string()
            } else {
                format!("输出 {ext} · 自动加入文件管理")
            };

            // 先按与绘制一致的字号量出固定元素宽度，剩余宽度留给保存路径（截断显示）。
            let save_w = ui
                .painter()
                .layout_no_wrap(
                    "保存到".to_owned(),
                    FontId::proportional(10.8),
                    theme::palette().text_dim,
                )
                .size()
                .x;
            let hot_w = ui
                .painter()
                .layout_no_wrap(
                    hot_text.clone(),
                    FontId::proportional(10.8),
                    theme::palette().text_dim,
                )
                .size()
                .x;
            let out_w = ui
                .painter()
                .layout_no_wrap(
                    out_text.clone(),
                    FontId::proportional(10.4),
                    theme::palette().text_muted,
                )
                .size()
                .x;
            let fixed =
                14.0 + 6.0 + save_w + 6.0 + 12.0 + 1.0 + 12.0 + 14.0 + 6.0 + hot_w + 14.0 + out_w;
            let path_w = (avail - fixed - 4.0).max(80.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(r.center(), Vec2::splat(13.0)),
                    Icon::Folder,
                    theme::palette().accent_hover,
                    1.6,
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("保存到")
                        .size(10.8)
                        .color(theme::palette().text_dim),
                );
                ui.add_space(6.0);

                let path_resp = ui
                    .allocate_ui_with_layout(
                        Vec2::new(path_w, 18.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(shown.as_str()).size(11.0).color(path_color),
                                )
                                .truncate()
                                .selectable(false),
                            )
                        },
                    )
                    .inner;
                let _ = path_resp.on_hover_text(if empty {
                    "默认保存目录为空，将回退到程序当前工作目录；可在「保存与导出」中修改"
                        .to_string()
                } else {
                    full
                });

                ui.add_space(12.0);
                let (vr, _) = ui.allocate_exact_size(Vec2::new(1.0, 14.0), Sense::hover());
                ui.painter()
                    .rect_filled(vr, CornerRadius::same(0), theme::palette().border_soft);
                ui.add_space(12.0);

                let (kr, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                draw_icon(
                    ui.painter(),
                    Rect::from_center_size(kr.center(), Vec2::splat(13.0)),
                    Icon::Keyboard,
                    theme::palette().accent_hover,
                    1.6,
                );
                ui.add_space(6.0);
                let _ = ui
                    .label(
                        RichText::new(hot_text)
                            .size(10.8)
                            .color(theme::palette().text_dim),
                    )
                    .on_hover_text(if hotkey.is_empty() {
                        "可在「快捷键」页设置屏幕录制热键，或从托盘/悬浮条启动录制"
                    } else {
                        "按该热键打开此录屏选项面板；可在「快捷键」页修改"
                    });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(out_text)
                            .size(10.4)
                            .color(theme::palette().text_muted),
                    );
                });
            });
        });
}

// ───────────────────────── 倒计时 ─────────────────────────

/// 3 秒倒计时浮层（独立小窗，用户可点击「取消」或按 Esc 取消）。返回 true 表示取消录制。
/// `region` 用于把倒计时放到录制区域所在显示器上（双屏录制副屏时也能就地提示）。
pub fn render_record_countdown(
    ctx: &egui::Context,
    secs_left: f32,
    region: Option<RecordRegion>,
) -> bool {
    let win_w = 392.0_f32;
    let win_h = 184.0_f32;
    let pos = region
        .and_then(monitor_for_region)
        .map(|m| {
            let ppp = ctx.pixels_per_point().max(1.0);
            let mx = m.x as f32 / ppp;
            let my = m.y as f32 / ppp;
            let mw = m.width as f32 / ppp;
            let mh = m.height as f32 / ppp;
            [
                mx + ((mw - win_w) * 0.5).max(0.0),
                my + ((mh - win_h) * 0.5).max(0.0),
            ]
        })
        .unwrap_or_else(|| centered_position(ctx, win_w, win_h));

    let vp_id = ViewportId::from_hash_of("flashcap_record_countdown");
    let builder = ViewportBuilder::default()
        .with_title("FlashCap 录制准备")
        .with_inner_size([win_w, win_h])
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_position(pos)
        .with_taskbar(false);

    let secs = if secs_left.is_finite() {
        secs_left.clamp(0.0, 9.0)
    } else {
        0.0
    };
    let mut cancelled = false;

    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let vp_ctx = vp_ui.ctx().clone();
        if vp_ctx.input(|i| i.viewport().close_requested()) {
            cancelled = true;
            return;
        }
        if vp_ctx.input(|i| i.key_pressed(Key::Escape)) {
            cancelled = true;
            return;
        }

        let frame = theme::overlay_frame(
            250,
            blend(theme::palette().border, theme::palette().danger, 0.42),
        )
        .corner_radius(CornerRadius::same(theme::RADIUS_PANEL))
        .inner_margin(Margin::symmetric(16, 13));
        egui::CentralPanel::default()
            .frame(frame)
            .show(vp_ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                // 倒计时圆环作为视觉焦点，右侧同步给出状态、剩余时间和进度。
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    let (ring_rect, _) = ui.allocate_exact_size(Vec2::splat(82.0), Sense::hover());
                    let remaining = (secs / 3.0).clamp(0.0, 1.0);
                    draw_countdown_ring(ui.painter(), ring_rect.center(), remaining, secs);

                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                            ui.painter()
                                .circle_filled(dot.center(), 3.2, theme::palette().danger);
                            ui.label(
                                RichText::new("准备录制")
                                    .size(10.8)
                                    .strong()
                                    .color(theme::palette().danger),
                            );
                        });
                        ui.label(
                            RichText::new("即将开始录制")
                                .size(16.0)
                                .strong()
                                .color(theme::palette().text),
                        );
                        let seconds_label =
                            format!("{} 秒后开始 · 按 Esc 可取消", secs.ceil() as u32);
                        ui.label(
                            RichText::new(seconds_label)
                                .size(11.2)
                                .color(theme::palette().text_dim),
                        );
                        ui.add_space(5.0);

                        let bar_w = ui.available_width().max(80.0);
                        let (bar_rect, _) =
                            ui.allocate_exact_size(Vec2::new(bar_w, 5.0), Sense::hover());
                        ui.painter().rect_filled(
                            bar_rect,
                            CornerRadius::same(3),
                            theme::palette().bg_inset,
                        );
                        if remaining > 0.0 {
                            let fill = Rect::from_min_size(
                                bar_rect.min,
                                Vec2::new(bar_w * remaining, bar_rect.height()),
                            );
                            ui.painter().rect_filled(
                                fill,
                                CornerRadius::same(3),
                                theme::palette().danger,
                            );
                        }
                    });
                });

                ui.add_space(10.0);
                hrule(ui, theme::palette().border_soft);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (hint_rect, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                    draw_icon(
                        ui.painter(),
                        Rect::from_center_size(hint_rect.center(), Vec2::splat(13.0)),
                        Icon::Info,
                        theme::palette().text_muted,
                        1.5,
                    );
                    ui.label(
                        RichText::new("倒计时期间不会采集画面")
                            .size(10.5)
                            .color(theme::palette().text_muted),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn_rect = ui.allocate_space(Vec2::new(94.0, 29.0)).1;
                        if countdown_cancel_button(ui, btn_rect).clicked() {
                            cancelled = true;
                        }
                    });
                });
            });
    });

    cancelled
}

/// 绘制剩余时间环：完整圆环表示 3 秒，随倒计时推进逐渐收缩。
fn draw_countdown_ring(painter: &egui::Painter, center: Pos2, remaining: f32, secs: f32) {
    let radius = 37.0;
    painter.circle_filled(center, radius + 4.0, theme::palette().bg_inset);
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(5.0, theme::palette().border_soft),
    );

    let sweep = std::f32::consts::TAU * remaining.clamp(0.0, 1.0);
    if sweep > 0.01 {
        let steps = ((sweep / std::f32::consts::TAU) * 64.0).ceil().max(2.0) as usize;
        let points = (0..=steps)
            .map(|index| {
                let angle = -std::f32::consts::FRAC_PI_2 + sweep * index as f32 / steps as f32;
                Pos2::new(
                    center.x + radius * angle.cos(),
                    center.y + radius * angle.sin(),
                )
            })
            .collect();
        painter.add(egui::Shape::line(
            points,
            Stroke::new(5.0, theme::palette().danger),
        ));
    }

    let number = secs.ceil().clamp(1.0, 9.0) as u32;
    painter.text(
        center,
        Align2::CENTER_CENTER,
        number.to_string(),
        FontId::proportional(31.0),
        theme::palette().text,
    );
}

fn countdown_cancel_button(ui: &mut Ui, rect: Rect) -> Response {
    let id = ui.make_persistent_id("flashcap_record_countdown_cancel");
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let focused = resp.has_focus();
    {
        let p = ui.painter();
        let fill = if pressed {
            theme::palette().bg_pressed
        } else if hovered {
            theme::palette().bg_hover
        } else {
            theme::palette().bg_card
        };
        p.rect_filled(rect, CornerRadius::same(8), fill);
        p.rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(
                1.0,
                if hovered {
                    theme::palette().border
                } else {
                    theme::palette().border_soft
                },
            ),
            egui::StrokeKind::Inside,
        );
        if focused {
            p.rect_stroke(
                rect.shrink(1.0),
                CornerRadius::same(theme::RADIUS_CONTROL),
                Stroke::new(2.0, theme::palette().accent_focus),
                egui::StrokeKind::Inside,
            );
        }
        let font = FontId::proportional(12.5);
        let galley = p.layout_no_wrap("取消".to_owned(), font, theme::palette().text);
        let icon_w = 13.0_f32;
        let gap = 5.0_f32;
        let content_w = icon_w + gap + galley.size().x;
        let start_x = rect.center().x - content_w * 0.5;
        draw_icon(
            p,
            Rect::from_center_size(
                Pos2::new(start_x + icon_w * 0.5, rect.center().y),
                Vec2::splat(13.0),
            ),
            Icon::Close,
            if hovered {
                theme::palette().text
            } else {
                theme::palette().text_dim
            },
            1.6,
        );
        p.galley(
            Pos2::new(
                start_x + icon_w + gap,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            theme::palette().text,
        );
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("取消录制（Esc）")
}

// ───────────────────────── 录制控制条 ─────────────────────────

pub enum RecordControlAction {
    TogglePause,
    Stop,
}

const BAR_W: f32 = 500.0;
const BAR_H: f32 = 56.0;

/// 录制中悬浮控制条。位于录制区域上方并夹取在录制所在显示器内，支持暂停/继续与结束并保存。
pub fn render_record_control_bar(
    ctx: &egui::Context,
    region: RecordRegion,
    paused: bool,
    frames: u64,
    elapsed_secs: f32,
    format_ext: &str,
) -> Option<RecordControlAction> {
    let vp_id = ViewportId::from_hash_of("flashcap_record_bar");
    let pos = control_bar_position(ctx, region, BAR_W, BAR_H);
    let state_color = if paused {
        theme::palette().warning
    } else {
        theme::palette().danger
    };

    let builder = ViewportBuilder::default()
        .with_title("FlashCap 录制控制")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_resizable(false)
        .with_position(pos)
        .with_inner_size([BAR_W, BAR_H]);

    let mut action = None;
    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let frame = theme::overlay_frame(248, state_color)
            .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
            .inner_margin(Margin::symmetric(12, 6));
        egui::CentralPanel::default()
            .frame(frame)
            .show(vp_ui, |ui| {
                // 计时行使用大号字体，但无需默认 28px 的交互行高，避免 56px 控制条内溢出。
                ui.spacing_mut().interact_size.y = 20.0;
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    // 状态图标徽标：录制中为红色、暂停为警告黄
                    let (badge, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                    ui.painter().rect_filled(
                        badge,
                        CornerRadius::same(8),
                        with_alpha(state_color, 36),
                    );
                    draw_icon(
                        ui.painter(),
                        Rect::from_center_size(badge.center(), Vec2::splat(17.0)),
                        if paused { Icon::Pause } else { Icon::Record },
                        state_color,
                        1.8,
                    );

                    // 状态 + 计时 + 帧数/格式
                    let ext = format_ext.trim().trim_start_matches('.');
                    let fmt_label = ext.to_uppercase();
                    let meta = if fmt_label.is_empty() {
                        format!("{frames} 帧")
                    } else {
                        format!("{frames} 帧 · {fmt_label}")
                    };
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(
                            RichText::new(if paused { "已暂停" } else { "录制中" })
                                .size(11.5)
                                .strong()
                                .color(state_color),
                        );
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.label(
                                RichText::new(elapsed_label(elapsed_secs))
                                    .size(20.0)
                                    .strong()
                                    .monospace()
                                    .color(theme::palette().text),
                            )
                            .on_hover_text(format!(
                                "录制区域 {}×{} px · 已录制 {} 帧",
                                region.width, region.height, frames
                            ));
                            ui.label(
                                RichText::new(meta)
                                    .size(11.0)
                                    .color(theme::palette().text_dim),
                            )
                            .on_hover_text(if fmt_label.is_empty() {
                                "输出格式未知".to_string()
                            } else {
                                format!("输出格式：{fmt_label}（.{ext}）")
                            });
                        });
                    });

                    // 右侧：结束并保存（红）+ 暂停/继续
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if danger_icon_text_button(ui, Icon::Stop, "结束并保存")
                            .on_hover_text(
                                "结束录制并保存；完成后自动出现在「文件管理」，可立即播放",
                            )
                            .clicked()
                        {
                            action = Some(RecordControlAction::Stop);
                        }
                        if icon_text_button(
                            ui,
                            if paused { Icon::Play } else { Icon::Pause },
                            if paused { "继续" } else { "暂停" },
                            false,
                        )
                        .on_hover_text(if paused {
                            "继续录制"
                        } else {
                            "暂停录制；暂停期间不再采集新画面，结束后仍会保存已录制内容"
                        })
                        .clicked()
                        {
                            action = Some(RecordControlAction::TogglePause);
                        }
                    });
                });
                // 暂停/继续或结束点击后，主动再绘制一帧：暂停期间录制线程不再推送进度，
                // 否则状态切换要等到下一次鼠标事件才会反映到控制条上。
                if action.is_some() {
                    ui.ctx().request_repaint();
                }
            });
    });
    action
}

// ───────────────────────── 控制条屏幕定位 ─────────────────────────

#[derive(Clone, Copy)]
struct PhysicalMonitor {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

/// 查找与录制区域重叠面积最大的显示器（物理像素坐标），并缓存结果：
/// 一次录制过程中区域不变，避免每帧枚举显示器。
fn monitor_for_region(region: RecordRegion) -> Option<PhysicalMonitor> {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<Option<(RecordRegion, Option<PhysicalMonitor>)>>> =
        OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cache.lock() {
        if let Some((cached_region, cached)) = *guard
            && cached_region == region
        {
            return cached;
        }
        let found = query_monitor_for_region(region);
        *guard = Some((region, found));
        return found;
    }
    // 锁中毒时仍可退化为即时查询，不影响控制条显示。
    query_monitor_for_region(region)
}

fn query_monitor_for_region(region: RecordRegion) -> Option<PhysicalMonitor> {
    let monitors = xcap::Monitor::all().ok()?;
    let rx0 = region.x as i64;
    let ry0 = region.y as i64;
    let rx1 = rx0 + region.width as i64;
    let ry1 = ry0 + region.height as i64;

    let mut best: Option<(i64, PhysicalMonitor)> = None;
    for m in &monitors {
        let x = m.x().unwrap_or(0);
        let y = m.y().unwrap_or(0);
        let w = m.width().unwrap_or(0);
        let h = m.height().unwrap_or(0);
        if w == 0 || h == 0 {
            continue;
        }
        let mx0 = x as i64;
        let my0 = y as i64;
        let mx1 = mx0 + w as i64;
        let my1 = my0 + h as i64;
        let overlap_w = rx1.min(mx1) - rx0.max(mx0);
        let overlap_h = ry1.min(my1) - ry0.max(my0);
        let area = if overlap_w > 0 && overlap_h > 0 {
            overlap_w.saturating_mul(overlap_h)
        } else {
            0
        };
        let candidate = PhysicalMonitor {
            x,
            y,
            width: w,
            height: h,
        };
        match best {
            Some((best_area, _)) if best_area >= area => {}
            _ => best = Some((area, candidate)),
        }
    }
    best.map(|(_, m)| m)
}

/// 控制条放在录制区域上方、水平居中；夹取在录制所在显示器范围内，避免超出屏幕。
/// 无法枚举显示器时退化为原来的 `>= 8` 逻辑（保留多屏自定义区域的原有定位行为）。
fn control_bar_position(
    ctx: &egui::Context,
    region: RecordRegion,
    bar_w: f32,
    bar_h: f32,
) -> [f32; 2] {
    let ppp = ctx.pixels_per_point().max(1.0);
    let reg_x = region.x as f32 / ppp;
    let reg_y = region.y as f32 / ppp;
    let reg_w = region.width as f32 / ppp;

    let mut x = reg_x + reg_w * 0.5 - bar_w * 0.5;
    let mut y = reg_y - bar_h - 10.0;

    if let Some(m) = monitor_for_region(region) {
        let mx = m.x as f32 / ppp;
        let my = m.y as f32 / ppp;
        let mw = m.width as f32 / ppp;
        let mh = m.height as f32 / ppp;
        let margin = 8.0_f32;

        if mw >= bar_w + margin * 2.0 {
            x = x.clamp(mx + margin, mx + mw - bar_w - margin);
        } else {
            x = mx + ((mw - bar_w) * 0.5).max(0.0);
        }
        if mh >= bar_h + margin * 2.0 {
            y = y.clamp(my + margin, my + mh - bar_h - margin);
        } else {
            y = my;
        }
    } else {
        x = x.max(8.0);
        y = y.max(8.0);
    }
    [x, y]
}

// ───────────────────────── 录制区域边界框 ─────────────────────────

/// 边界框窗口标题。App 侧用 `SetWindowDisplayAffinity` 按标题查找 HWND，二者必须一致。
pub const RECORD_BORDER_TITLE: &str = "FlashCap 录制边框";

/// 边界框在录制区域四周外扩的逻辑像素（给 2px 描边与角标留视觉呼吸空间）。
const BORDER_PAD: f32 = 12.0;

/// 录制中显示的区域边界框：让用户一眼看清正在录制的范围。
///
/// 该视口由 App 每帧调用 `exclude_window_from_capture(RECORD_BORDER_TITLE)` 标记为
/// `WDA_EXCLUDEFROMCAPTURE`，因此底层 GDI 抓帧完全看不到它——边框不会被录进视频。
/// 同时开启鼠标穿透，不干扰被录制窗口的正常操作。
pub fn render_record_border(ctx: &egui::Context, region: RecordRegion, paused: bool) {
    let vp_id = ViewportId::from_hash_of("flashcap_record_border");
    let ppp = ctx.pixels_per_point().max(1.0);
    let pos = [
        region.x as f32 / ppp - BORDER_PAD,
        region.y as f32 / ppp - BORDER_PAD,
    ];
    let size = [
        (region.width as f32 / ppp + BORDER_PAD * 2.0).max(48.0),
        (region.height as f32 / ppp + BORDER_PAD * 2.0).max(48.0),
    ];

    let builder = ViewportBuilder::default()
        .with_title(RECORD_BORDER_TITLE)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_resizable(false)
        .with_mouse_passthrough(true)
        .with_position(pos)
        .with_inner_size(size);

    ctx.show_viewport_immediate(vp_id, builder, |vp_ui, _class| {
        let vp_ctx = vp_ui.ctx().clone();
        // 无边框窗口仍可能被 Alt+F4 关掉；取消关闭，保证录制期间边界框始终存在。
        if vp_ctx.input(|i| i.viewport().close_requested()) {
            vp_ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }

        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(vp_ui, |ui| {
                let rect = ui.max_rect();
                let p = ui.painter();
                let color = if paused {
                    theme::palette().warning
                } else {
                    theme::palette().danger
                };

                // 主边框略微内缩，避免描边被视口边缘裁掉。
                let frame = rect.shrink(2.0);
                p.rect_stroke(
                    frame,
                    CornerRadius::same(3),
                    Stroke::new(2.0, with_alpha(color, 225)),
                    egui::StrokeKind::Inside,
                );

                // 四角加粗角标，强化「录制范围」的视觉识别。
                let arm = 22.0_f32;
                for (corner, sx, sy) in [
                    (frame.left_top(), 1.0, 1.0),
                    (frame.right_top(), -1.0, 1.0),
                    (frame.left_bottom(), 1.0, -1.0),
                    (frame.right_bottom(), -1.0, -1.0),
                ] {
                    p.line_segment(
                        [corner, Pos2::new(corner.x + arm * sx, corner.y)],
                        Stroke::new(3.5, color),
                    );
                    p.line_segment(
                        [corner, Pos2::new(corner.x, corner.y + arm * sy)],
                        Stroke::new(3.5, color),
                    );
                }

                // 左上角状态标签：整个窗口都不进入录制画面，可以放心绘制。
                let text = if paused { "已暂停" } else { "录制中" };
                let galley = p.layout_no_wrap(
                    format!("{text} · {}×{}", region.width, region.height),
                    FontId::proportional(11.5),
                    theme::palette().text,
                );
                let dot_r = 3.0_f32;
                let gap = 5.0_f32;
                let pad = Vec2::new(8.0, 5.0);
                let content_w = dot_r * 2.0 + gap + galley.size().x;
                let label_rect = Rect::from_min_size(
                    Pos2::new(frame.min.x + 8.0, frame.min.y + 8.0),
                    Vec2::new(content_w + pad.x * 2.0, galley.size().y + pad.y * 2.0),
                );
                p.rect_filled(
                    label_rect,
                    CornerRadius::same(6),
                    Color32::from_black_alpha(200),
                );
                p.rect_stroke(
                    label_rect,
                    CornerRadius::same(6),
                    Stroke::new(1.0, with_alpha(color, 130)),
                    egui::StrokeKind::Inside,
                );
                p.circle_filled(
                    Pos2::new(label_rect.min.x + pad.x + dot_r, label_rect.center().y),
                    dot_r,
                    color,
                );
                p.galley(
                    Pos2::new(
                        label_rect.min.x + pad.x + dot_r * 2.0 + gap,
                        label_rect.min.y + pad.y,
                    ),
                    galley,
                    theme::palette().text,
                );
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(list: &[VideoPreset]) -> Vec<(u32, u32)> {
        list.iter().map(|p| (p.width, p.height)).collect()
    }

    #[test]
    fn presets_filter_by_monitor_size() {
        // 1920×1080 屏：1920×1080、1280×720、1440×1080、1080×1080
        assert_eq!(
            sizes(&presets_for_monitor((1920, 1080))),
            vec![(1920, 1080), (1280, 720), (1440, 1080), (1080, 1080)]
        );
        // 4K 屏：全部 7 个
        let four_k = sizes(&presets_for_monitor((3840, 2160)));
        assert_eq!(four_k.len(), 7);
        assert!(four_k.contains(&(3840, 2160)));
        assert!(four_k.contains(&(1080, 1920)));
        // 2560×1440：5 个（不含 4K 与 9:16 竖屏）
        let two_k = sizes(&presets_for_monitor((2560, 1440)));
        assert_eq!(two_k.len(), 5);
        assert!(two_k.contains(&(2560, 1440)));
        assert!(!two_k.contains(&(3840, 2160)));
        assert!(!two_k.contains(&(1080, 1920)));
        // 1366×768 只能放下 1280×720；1024×768 一个也放不下（UI 显示提示行）。
        assert_eq!(sizes(&presets_for_monitor((1366, 768))), vec![(1280, 720)]);
        assert!(presets_for_monitor((1024, 768)).is_empty());
        // 显示器尺寸未知时按 1920×1080 兜底。
        assert_eq!(
            sizes(&presets_for_monitor((0, 0))),
            sizes(&presets_for_monitor((1920, 1080)))
        );
    }

    #[test]
    fn preset_filter_only_keeps_fitting_sizes() {
        for (mw, mh) in [
            (1920u32, 1080u32),
            (2560, 1440),
            (3840, 2160),
            (1366, 768),
            (1920, 1200),
            (1024, 768),
        ] {
            for p in presets_for_monitor((mw, mh)) {
                assert!(
                    p.width <= mw && p.height <= mh,
                    "{}×{} 不应出现在 {}×{} 屏",
                    p.width,
                    p.height,
                    mw,
                    mh
                );
            }
        }
    }

    #[test]
    fn preset_grid_fits_available_width() {
        // 880 窗口内容宽 840：4/6/7 个预设均能一排铺满且不溢出。
        for count in [4usize, 6, 7] {
            let avail = 840.0_f32;
            let cols = preset_columns(avail, count);
            assert_eq!(cols, count);
            let w = preset_card_width(avail, cols);
            let used = w * cols as f32 + PRESET_GAP * (cols as f32 - 1.0);
            assert!(
                used <= avail + 0.01,
                "count={count} used={used} avail={avail}"
            );
            assert!(w >= 96.0 && w <= PRESET_MAX_W);
        }
        // 窄内容宽时自动换行：7 个预设分成两排，且每排不溢出。
        let avail = 744.0_f32;
        let cols = preset_columns(avail, 7);
        assert!(cols < 7);
        let w = preset_card_width(avail, cols);
        let used = w * cols as f32 + PRESET_GAP * (cols as f32 - 1.0);
        assert!(used <= avail + 0.01);
        assert_eq!(7usize.div_ceil(cols), 2);
    }

    #[test]
    fn setup_base_size_matches_design() {
        // 设计目标：约 840×350，小屏最小宽度 740。
        assert!((800.0..=860.0).contains(&SETUP_W));
        assert!((370.0..=410.0).contains(&SETUP_H));
        assert!(SETUP_MIN_W >= 700.0 && SETUP_MIN_W <= SETUP_W);
    }
}
