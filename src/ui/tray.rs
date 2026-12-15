use crate::core::config::HotkeyConfig;
use crate::core::state::{AppCommand, CaptureMode};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::collections::HashMap;
use std::str::FromStr;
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
            ("剪贴板直接贴图", cfg.pin_clipboard.as_str(), AppCommand::PinFromClipboard),
            ("屏幕录制", cfg.screen_record.as_str(), AppCommand::StartRecording),
        ];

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

            match parse_hotkey_string(trimmed) {
                Ok(hk) => {
                    if let Some(mgr) = &self.hotkey_manager {
                        match mgr.register(hk) {
                            Ok(()) => {
                                let id = hk.id();
                                self.registered_hotkeys.push(hk);
                                self.id_to_command.insert(id, cmd);
                                self.hotkey_statuses.push(HotkeySlotStatus {
                                    action_name: label,
                                    shortcut: trimmed.to_string(),
                                    registered: true,
                                    error: None,
                                });
                            }
                            Err(e) => {
                                self.hotkey_statuses.push(HotkeySlotStatus {
                                    action_name: label,
                                    shortcut: trimmed.to_string(),
                                    registered: false,
                                    error: Some(format!("热键已被系统或其他程序占用 ({e})")),
                                });
                            }
                        }
                    } else {
                        self.hotkey_statuses.push(HotkeySlotStatus {
                            action_name: label,
                            shortcut: trimmed.to_string(),
                            registered: false,
                            error: Some("热键管理器不可用".to_string()),
                        });
                    }
                }
                Err(e) => {
                    self.hotkey_statuses.push(HotkeySlotStatus {
                        action_name: label,
                        shortcut: trimmed.to_string(),
                        registered: false,
                        error: Some(e),
                    });
                }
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
    let item_pin = MenuItem::new("剪贴板直接贴图", true, None);
    let item_paste = MenuItem::new("粘贴剪贴板图像并编辑", true, None);
    let item_record = MenuItem::new("屏幕录制...", true, None);
    let item_record_monitor = MenuItem::new("录制当前屏幕", true, None);
    let item_dock = MenuItem::new("显示 / 隐藏悬浮小窗口", true, None);
    let item_history = MenuItem::new("历史记录与回收站...", true, None);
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
    id_map.insert(item_dock.id().clone(), AppCommand::ToggleDock);
    id_map.insert(item_history.id().clone(), AppCommand::OpenHistory);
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
        return Ok(hk);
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
            other => {
                if let Ok(c) = Code::from_str(other) {
                    key_code = Some(c);
                } else if let Ok(c) = Code::from_str(&format!("Key{}", other.to_ascii_uppercase())) {
                    key_code = Some(c);
                } else {
                    return Err(format!("无法识别的按键名称: {part}"));
                }
            }
        }
    }

    let code = key_code.ok_or_else(|| "快捷键缺少主键".to_string())?;
    let mods_opt = if mods.is_empty() { None } else { Some(mods) };
    Ok(HotKey::new(mods_opt, code))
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
