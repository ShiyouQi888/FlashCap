use crate::core::config::HotkeyConfig;
use crate::core::state::{AppCommand, CaptureMode};
use crate::platform::hotkey_hook::{self, HookBinding};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Debug, Clone)]
pub struct HotkeySlotStatus {
    #[allow(dead_code)]
    pub action_name: &'static str,
    pub shortcut: String,
    pub registered: bool,
    pub error: Option<String>,
}

pub struct TrayAndHotkeyService {
    _tray: Option<TrayIcon>,
    hotkey_manager: Option<GlobalHotKeyManager>,
    registered_hotkeys: Vec<HotKey>,
    id_to_command: HashMap<u32, AppCommand>,
    pub hotkey_statuses: Vec<HotkeySlotStatus>,
    #[allow(dead_code)]
    pub tray_error: Option<String>,
    /// 低级键盘钩子兜底分发所需的命令通道与重绘上下文（热键注册失败时使用）。
    cmd_tx: Sender<AppCommand>,
    egui_ctx: egui::Context,
}

impl TrayAndHotkeyService {
    pub fn init(
        hotkeys_cfg: &HotkeyConfig,
        cmd_tx: Sender<AppCommand>,
        egui_ctx: egui::Context,
    ) -> Self {
        let mut menu_ids = HashMap::new();
        let tray_menu = build_tray_menu(&mut menu_ids);

        let tray = match create_brand_icon().and_then(|icon| {
            TrayIconBuilder::new()
                .with_menu(Box::new(tray_menu))
                .with_tooltip("FlashCap - 极速截图与贴图工具")
                .with_icon(icon)
                .build()
                .map_err(|e| format!("创建托盘图标失败: {e}"))
        }) {
            Ok(t) => Some(t),
            Err(e) => {
                tracing::warn!("{e}");
                None
            }
        };

        let tray_error = if tray.is_none() {
            Some("系统托盘初始化失败".to_string())
        } else {
            None
        };

        // 绑定托盘菜单事件回调（直接通过 request_repaint 唤醒事件循环，空闲 0 CPU）
        let tx_menu = cmd_tx.clone();
        let ctx_menu = egui_ctx.clone();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            if let Some(cmd) = menu_ids.get(&event.id).cloned() {
                let _ = tx_menu.send(cmd);
                ctx_menu.request_repaint();
            }
        })));

        // 左键单击托盘图标切换悬浮小窗口，双击直接触发区域截图
        let tx_tray = cmd_tx.clone();
        let ctx_tray = egui_ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| match event {
            TrayIconEvent::DoubleClick { .. } => {
                let _ = tx_tray.send(AppCommand::TriggerCapture(CaptureMode::RegionOrWindow));
                ctx_tray.request_repaint();
            }
            TrayIconEvent::Click {
                button: tray_icon::MouseButton::Left,
                button_state: tray_icon::MouseButtonState::Up,
                ..
            } => {
                let _ = tx_tray.send(AppCommand::ToggleDock);
                ctx_tray.request_repaint();
            }
            _ => {}
        }));

        let hotkey_manager = match GlobalHotKeyManager::new() {
            Ok(m) => Some(m),
            Err(e) => {
                tracing::warn!("初始化全局热键管理器失败: {e}");
                None
            }
        };

        let mut service = Self {
            _tray: tray,
            hotkey_manager,
            registered_hotkeys: Vec::new(),
            id_to_command: HashMap::new(),
            hotkey_statuses: Vec::new(),
            tray_error,
            cmd_tx: cmd_tx.clone(),
            egui_ctx: egui_ctx.clone(),
        };

        service.reload_hotkeys(hotkeys_cfg);

        // 全局热键监听：仅当键匹配注册表且为 Pressed 状态时发送命令
        // 注意：需要共享一份最新 id_to_command，使用全局静态/线程安全映射更稳妥
        install_hotkey_dispatcher(cmd_tx, egui_ctx);

        service
    }

    pub fn reload_hotkeys(&mut self, cfg: &HotkeyConfig) {
        if let Some(mgr) = &self.hotkey_manager
            && !self.registered_hotkeys.is_empty()
        {
            let _ = mgr.unregister_all(&self.registered_hotkeys);
        }
        self.registered_hotkeys.clear();
        self.id_to_command.clear();
        self.hotkey_statuses.clear();

        let specs = [
            (
                "区域 / 窗口截图",
                cfg.region_capture.as_str(),
                AppCommand::TriggerCapture(CaptureMode::RegionOrWindow),
            ),
            (
                "全屏截图",
                cfg.fullscreen_capture.as_str(),
                AppCommand::TriggerCapture(CaptureMode::FullScreen),
            ),
            (
                "窗口选择截图",
                cfg.window_capture.as_str(),
                AppCommand::TriggerCapture(CaptureMode::WindowOnly),
            ),
            ("钉图", cfg.pin_clipboard.as_str(), AppCommand::PinFromClipboard),
            (
                "屏幕录制",
                cfg.screen_record.as_str(),
                AppCommand::OpenRecordSetup,
            ),
        ];

        // RegisterHotKey 失败的槽位交给低级键盘钩子兜底（只对这些组合键生效）。
        let mut fallback_bindings: Vec<HookBinding> = Vec::new();
        let mut fallback_slots: Vec<usize> = Vec::new();
        // 已占用的组合键：同一按键只允许一个槽位生效（避免一次按键触发多个动作）。
        let mut seen_chords: Vec<hotkey_hook::KeyChord> = Vec::new();

        for (label, raw, cmd) in specs {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                self.hotkey_statuses.push(HotkeySlotStatus {
                    action_name: label,
                    shortcut: String::new(),
                    registered: false,
                    error: Some("未设置快捷键".to_string()),
                });
                continue;
            }

            let hk = match parse_hotkey_string(trimmed) {
                Ok(hk) => hk,
                Err(e) => {
                    self.hotkey_statuses.push(HotkeySlotStatus {
                        action_name: label,
                        shortcut: trimmed.to_string(),
                        registered: false,
                        error: Some(e),
                    });
                    continue;
                }
            };

            // 与前面槽位重复的组合键：直接保持失败，不再注册或加入钩子兜底。
            let chord = hotkey_hook::parse_chord(trimmed);
            if let Some(chord) = chord {
                if seen_chords.contains(&chord) {
                    self.hotkey_statuses.push(HotkeySlotStatus {
                        action_name: label,
                        shortcut: trimmed.to_string(),
                        registered: false,
                        error: Some("与其它槽位的快捷键重复".to_string()),
                    });
                    continue;
                }
                seen_chords.push(chord);
            }

            // 1) 优先尝试系统级 RegisterHotKey；成功时继续走 global-hotkey。
            let mut registered_hk: Option<HotKey> = None;
            let mut register_error: Option<String> = None;
            match &self.hotkey_manager {
                Some(mgr) => match mgr.register(hk) {
                    Ok(()) => registered_hk = Some(hk),
                    Err(e) => {
                        register_error =
                            Some(format!("热键已被系统或其他程序占用 ({e})"));
                    }
                },
                None => register_error = Some("热键管理器不可用".to_string()),
            }

            if let Some(hk) = registered_hk {
                let id = hk.id();
                self.registered_hotkeys.push(hk);
                self.id_to_command.insert(id, cmd);
                self.hotkey_statuses.push(HotkeySlotStatus {
                    action_name: label,
                    shortcut: trimmed.to_string(),
                    registered: true,
                    error: None,
                });
            } else {
                // 2) 注册失败：先按原样记录失败状态，再尝试映射为钩子绑定。
                let error = register_error.unwrap_or_else(|| "热键注册失败".to_string());
                let slot_index = self.hotkey_statuses.len();
                self.hotkey_statuses.push(HotkeySlotStatus {
                    action_name: label,
                    shortcut: trimmed.to_string(),
                    registered: false,
                    error: Some(error),
                });
                if let Some(chord) = chord {
                    fallback_bindings.push(HookBinding {
                        chord,
                        command: cmd,
                    });
                    fallback_slots.push(slot_index);
                } else {
                    tracing::warn!(
                        "热键 {trimmed} 注册失败，且该按键暂不支持低级键盘钩子兜底"
                    );
                }
            }
        }

        // 每次 reload 都先清空旧兜底绑定再设置新绑定；空表时全部放行。
        // 钩子安装/映射失败时保留各槽位原先的注册失败信息。
        match hotkey_hook::apply_fallback_bindings(
            fallback_bindings,
            &self.cmd_tx,
            &self.egui_ctx,
        ) {
            Ok(()) => {
                for idx in &fallback_slots {
                    if let Some(status) = self.hotkey_statuses.get_mut(*idx) {
                        status.registered = true;
                        status.error = None;
                    }
                }
                if !fallback_slots.is_empty() {
                    tracing::info!(
                        "已由低级键盘钩子接管 {} 个被占用的热键",
                        fallback_slots.len()
                    );
                }
            }
            Err(e) => {
                tracing::warn!("低级键盘钩子兜底不可用，被占用的热键仍保持注册失败: {e}");
            }
        }

        update_hotkey_dispatch_map(&self.id_to_command);
    }

    pub fn has_hotkey_conflicts(&self) -> bool {
        self.hotkey_statuses
            .iter()
            .any(|s| !s.shortcut.is_empty() && !s.registered)
    }
}

static HOTKEY_MAP: std::sync::OnceLock<std::sync::RwLock<HashMap<u32, AppCommand>>> =
    std::sync::OnceLock::new();

/// 设置页打开期间暂停全局热键：避免在「快捷键」输入框中输入已注册组合时直接触发截图/录制。
static HOTKEYS_SUPPRESSED: AtomicBool = AtomicBool::new(false);

pub fn set_hotkeys_suppressed(suppressed: bool) {
    HOTKEYS_SUPPRESSED.store(suppressed, Ordering::Relaxed);
    // 设置页期间低级键盘钩子兜底也必须放行所有按键。
    hotkey_hook::set_suppressed(suppressed);
}

fn update_hotkey_dispatch_map(map: &HashMap<u32, AppCommand>) {
    let lock = HOTKEY_MAP.get_or_init(|| std::sync::RwLock::new(HashMap::new()));
    if let Ok(mut guard) = lock.write() {
        *guard = map.clone();
    }
}

fn install_hotkey_dispatcher(cmd_tx: Sender<AppCommand>, egui_ctx: egui::Context) {
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state != HotKeyState::Pressed {
            return;
        }
        if HOTKEYS_SUPPRESSED.load(Ordering::Relaxed) {
            return;
        }
        if let Some(lock) = HOTKEY_MAP.get()
            && let Ok(guard) = lock.read()
            && let Some(cmd) = guard.get(&event.id).cloned()
        {
            let _ = cmd_tx.send(cmd);
            egui_ctx.request_repaint();
        }
    }));
}

fn build_tray_menu(id_map: &mut HashMap<MenuId, AppCommand>) -> Menu {
    let menu = Menu::new();
    let item_region = MenuItem::new("区域 / 窗口截图", true, None);
    let item_full = MenuItem::new("全屏截图", true, None);
    let item_pin = MenuItem::new("钉图", true, None);
    let item_paste = MenuItem::new("粘贴剪贴板图像并编辑", true, None);
    let item_record = MenuItem::new("框选区域 / 窗口录制", true, None);
    let item_record_monitor = MenuItem::new("录制当前屏幕", true, None);
    let item_record_setup = MenuItem::new("录制范围与参数...", true, None);
    let item_dock = MenuItem::new("显示 / 隐藏悬浮小窗口", true, None);
    let item_history = MenuItem::new("文件管理...", true, None);
    let item_unlock_pins = MenuItem::new("解除贴图鼠标穿透", true, None);
    let item_settings = MenuItem::new("设置中心...", true, None);
    let item_quit = MenuItem::new("退出 FlashCap", true, None);

    id_map.insert(
        item_region.id().clone(),
        AppCommand::TriggerCapture(CaptureMode::RegionOrWindow),
    );
    id_map.insert(
        item_full.id().clone(),
        AppCommand::TriggerCapture(CaptureMode::FullScreen),
    );
    id_map.insert(item_pin.id().clone(), AppCommand::PinFromClipboard);
    id_map.insert(item_paste.id().clone(), AppCommand::PasteToEditor);
    id_map.insert(item_record.id().clone(), AppCommand::StartRecording);
    id_map.insert(item_record_monitor.id().clone(), AppCommand::RecordCurrentMonitor);
    id_map.insert(item_record_setup.id().clone(), AppCommand::OpenRecordSetup);
    id_map.insert(item_dock.id().clone(), AppCommand::ToggleDock);
    id_map.insert(item_history.id().clone(), AppCommand::OpenFiles);
    id_map.insert(
        item_unlock_pins.id().clone(),
        AppCommand::DisablePinClickThrough,
    );
    id_map.insert(item_settings.id().clone(), AppCommand::OpenSettings);
    id_map.insert(item_quit.id().clone(), AppCommand::Quit);

    let _ = menu.append(&item_region);
    let _ = menu.append(&item_full);
    let _ = menu.append(&item_pin);
    let _ = menu.append(&item_paste);
    let _ = menu.append(&item_record);
    let _ = menu.append(&item_record_monitor);
    let _ = menu.append(&item_record_setup);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_dock);
    let _ = menu.append(&item_history);
    let _ = menu.append(&item_unlock_pins);
    let _ = menu.append(&item_settings);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_quit);
    menu
}

pub fn parse_hotkey_string(input: &str) -> Result<HotKey, String> {
    let normalized = input.trim();
    if let Ok(hk) = HotKey::from_str(normalized) {
        return validate_hotkey(hk);
    }

    let mut mods = Modifiers::empty();
    let mut key_code: Option<Code> = None;

    for part in normalized.split('+').map(|s| s.trim()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "alt" => mods |= Modifiers::ALT,
            "shift" => mods |= Modifiers::SHIFT,
            "win" | "super" | "meta" => mods |= Modifiers::META,
            "printscreen" | "prtsc" | "prtscn" | "snapshot" => key_code = Some(Code::PrintScreen),
            _ => {
                if key_code.is_some() {
                    return Err(format!("快捷键只能包含一个主键: {part}"));
                }
                if let Some(c) = resolve_key_code(part) {
                    key_code = Some(c);
                } else {
                    return Err(format!("无法识别的按键名称: {part}"));
                }
            }
        }
    }

    let code = key_code.ok_or_else(|| "快捷键缺少主键".to_string())?;
    let mods_opt = if mods.is_empty() { None } else { Some(mods) };
    validate_hotkey(HotKey::new(mods_opt, code))
}

/// 解析主键名称（大小写不敏感，覆盖功能键、字母、数字、常用命名键与别称）。
///
/// `HotKey::from_str` 已能处理大部分标准写法；这里补齐它不接受的 `Win`/`Super`/`Meta`
/// 修饰键组合中的主键，以及 `PrtSc`、`F1`（小写）等常见输入。
fn resolve_key_code(part: &str) -> Option<Code> {
    let trimmed = part.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 1) 标准 Code 名称（如 "F1"、"PrintScreen"、"KeyA"）
    if let Ok(code) = Code::from_str(trimmed) {
        return Some(code);
    }
    let upper = trimmed.to_ascii_uppercase();
    // 2) 常见命名键的大小写/别称写法
    let canonical = match upper.as_str() {
        "SPACE" => Some("Space"),
        "TAB" => Some("Tab"),
        "ENTER" | "RETURN" => Some("Enter"),
        "ESC" | "ESCAPE" => Some("Escape"),
        "BACKSPACE" | "BACK" => Some("Backspace"),
        "DELETE" | "DEL" => Some("Delete"),
        "INSERT" | "INS" => Some("Insert"),
        "HOME" => Some("Home"),
        "END" => Some("End"),
        "PAGEUP" | "PGUP" | "PRIOR" => Some("PageUp"),
        "PAGEDOWN" | "PGDN" | "NEXT" => Some("PageDown"),
        "UP" | "ARROWUP" => Some("ArrowUp"),
        "DOWN" | "ARROWDOWN" => Some("ArrowDown"),
        "LEFT" | "ARROWLEFT" => Some("ArrowLeft"),
        "RIGHT" | "ARROWRIGHT" => Some("ArrowRight"),
        "PRINTSCREEN" | "PRTSC" | "PRTSCN" | "SNAPSHOT" => Some("PrintScreen"),
        "PAUSE" | "PAUSEBREAK" => Some("Pause"),
        "SCROLLLOCK" => Some("ScrollLock"),
        "NUMLOCK" => Some("NumLock"),
        "CAPSLOCK" => Some("CapsLock"),
        "CONTEXTMENU" => Some("ContextMenu"),
        "MEDIAPLAYPAUSE" | "PLAYPAUSE" => Some("MediaPlayPause"),
        "MEDIASTOP" => Some("MediaStop"),
        "MEDIATRACKNEXT" | "NEXTTRACK" => Some("MediaTrackNext"),
        "MEDIATRACKPREV" | "MEDIATRACKPREVIOUS" | "PREVTRACK" => Some("MediaTrackPrevious"),
        _ => None,
    };
    if let Some(name) = canonical
        && let Ok(code) = Code::from_str(name)
    {
        return Some(code);
    }
    // 3) F1–F24（大小写不敏感）
    if let Some(rest) = upper.strip_prefix('F')
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
        && let Ok(code) = Code::from_str(&format!("F{rest}"))
    {
        return Some(code);
    }
    // 4) 单字母 / 单数字
    if upper.len() == 1 {
        let b = upper.as_bytes()[0];
        if b.is_ascii_uppercase()
            && let Ok(code) = Code::from_str(&format!("Key{upper}"))
        {
            return Some(code);
        }
        if b.is_ascii_digit()
            && let Ok(code) = Code::from_str(&format!("Digit{upper}"))
        {
            return Some(code);
        }
    }
    // 5) KeyA / Digit1 形式（大小写不敏感）
    if let Some(rest) = upper.strip_prefix("KEY")
        && rest.len() == 1
        && let Ok(code) = Code::from_str(&format!("Key{rest}"))
    {
        return Some(code);
    }
    if let Some(rest) = upper.strip_prefix("DIGIT")
        && rest.len() == 1
        && let Ok(code) = Code::from_str(&format!("Digit{rest}"))
    {
        return Some(code);
    }
    None
}

/// 允许不搭配修饰键单独注册的按键（功能键与系统媒体键）。
fn allows_standalone(key: Code) -> bool {
    matches!(
        key,
        Code::F1
            | Code::F2
            | Code::F3
            | Code::F4
            | Code::F5
            | Code::F6
            | Code::F7
            | Code::F8
            | Code::F9
            | Code::F10
            | Code::F11
            | Code::F12
            | Code::F13
            | Code::F14
            | Code::F15
            | Code::F16
            | Code::F17
            | Code::F18
            | Code::F19
            | Code::F20
            | Code::F21
            | Code::F22
            | Code::F23
            | Code::F24
            | Code::PrintScreen
            | Code::Pause
            | Code::Insert
            | Code::ScrollLock
            | Code::NumLock
            | Code::MediaPlayPause
            | Code::MediaStop
            | Code::MediaTrackNext
            | Code::MediaTrackPrevious
    )
}

/// 拒绝裸字母/数字/空格/回车等：它们会被 Windows 全局劫持，严重干扰正常输入。
fn validate_hotkey(hk: HotKey) -> Result<HotKey, String> {
    if hk.mods.is_empty() && !allows_standalone(hk.key) {
        return Err(
            "字母、数字、空格、回车等按键需要搭配 Ctrl / Alt / Shift / Win 使用".to_string(),
        );
    }
    Ok(hk)
}

fn create_brand_icon() -> Result<Icon, String> {
    let size = 32u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= 14.5 {
                // 深蓝渐变背景
                let t = y as f32 / size as f32;
                rgba[idx] = (37.0 + t * 20.0) as u8;
                rgba[idx + 1] = (99.0 + t * 30.0) as u8;
                rgba[idx + 2] = 235;
                rgba[idx + 3] = 255;

                // 中心白色闪电/取景框图案
                let in_bolt = (y >= 6 && y <= 16 && x >= (18 - y / 2) && x <= (22 - y / 2))
                    || (y >= 14 && y <= 17 && x >= 11 && x <= 21)
                    || (y >= 16 && y <= 26 && x >= (23 - y / 2) && x <= (27 - y / 2));
                if in_bolt {
                    rgba[idx] = 255;
                    rgba[idx + 1] = 250;
                    rgba[idx + 2] = 210;
                }
            }
        }
    }
    Icon::from_rgba(rgba, size, size).map_err(|e| format!("构造托盘图标失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hotkey_accepts_function_keys_and_modifier_combos() {
        assert!(parse_hotkey_string("F3").is_ok());
        assert!(parse_hotkey_string("PrintScreen").is_ok());
        assert!(parse_hotkey_string("Alt+A").is_ok());
        assert!(parse_hotkey_string("Ctrl+Shift+Alt+W").is_ok());
    }

    #[test]
    fn parse_hotkey_rejects_bare_typing_keys() {
        for raw in ["A", "Space", "Enter", "Tab", "1"] {
            let err = parse_hotkey_string(raw).expect_err(raw);
            assert!(err.contains("需要搭配"), "unexpected error for {raw}: {err}");
        }
    }

    #[test]
    fn parse_hotkey_accepts_win_and_alias_forms() {
        for raw in [
            "Win+F1",
            "win+f1",
            "Super+Space",
            "Meta+ArrowUp",
            "Win+PrtSc",
            "PrtSc",
            "ctrl+alt+f9",
            "Ctrl+PrintScreen",
        ] {
            assert!(parse_hotkey_string(raw).is_ok(), "should parse: {raw}");
        }
    }

    #[test]
    fn hotkey_strings_are_parseable_by_fallback_hook() {
        use crate::platform::hotkey_hook;

        let raws = [
            "F1",
            "F2",
            "F3",
            "F4",
            "F5",
            "PrintScreen",
            "Alt+A",
            "Alt+W",
            "Alt+Shift+R",
            "Ctrl+Shift+F2",
            "Win+F1",
            "Ctrl+Alt+PrintScreen",
            "Ctrl+Space",
            "Ctrl+Tab",
            "Alt+Enter",
            "Ctrl+Esc",
            "Ctrl+ArrowUp",
        ];
        for raw in raws {
            assert!(
                parse_hotkey_string(raw).is_ok(),
                "tray should parse hotkey: {raw}"
            );
            assert!(
                hotkey_hook::parse_chord(raw).is_some(),
                "fallback hook should map hotkey: {raw}"
            );
        }
    }
}
