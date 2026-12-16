//! 全局热键优先接管：当 `RegisterHotKey` 被系统或其他程序占用时，
//! 使用低级键盘钩子（`WH_KEYBOARD_LL`）接管该组合键。
//!
//! 设计要点：
//! - 只有 `RegisterHotKey` 注册失败的槽位才会写入钩子绑定表；正常注册的热键仍然
//!   走 `global-hotkey`，钩子不会拦截它们。
//! - 命中时同时吞掉 keydown 与 keyup，避免前台程序收到半截按键；按住不放产生的
//!   自动重复 keydown 也一并吞掉且不重复触发动作（与 `MOD_NOREPEAT` 语义一致）。
//! - 修饰键精确匹配：配置要求的修饰键必须按下，未配置的修饰键必须未按下，
//!   因此 `Ctrl+F1` 不会误触配置为 `F1` 的热键。修饰键状态由钩子事件流自行维护
//!   （`LowLevelKeyboardProc` 回调内 `GetAsyncKeyState` 对正在变化的键不可靠，
//!   Win 键尤其如此），钩子线程启动时用 `GetAsyncKeyState` 做一次初始同步。
//! - 设置页打开/编辑快捷键期间由 `set_suppressed` 通知钩子放行所有按键，关闭后恢复。
//! - 钩子线程只安装一次；后续 `reload_hotkeys` 仅替换绑定表，绑定表为空时全部放行。
//!
//! 已知限制：
//! - UIPI：非管理员进程在前台管理员窗口获得焦点时收不到键盘事件，无法拦截；
//!   以管理员身份运行 FlashCap 即可（不尝试绕过系统安全边界）。
//! - 仅支持可映射到 Windows 虚拟键码的按键（F1–F24、字母、数字、PrintScreen、
//!   Space、Tab、Enter、Esc、方向键、编辑键、媒体键、数字小键盘与常见 OEM 符号键等）；
//!   不在支持范围内的组合键保持注册失败。
//! - 少数被系统保留的组合键（如 Ctrl+Alt+Del、Win+L）不会传递给低级键盘钩子，
//!   无法接管或吞掉。

#![cfg_attr(not(windows), allow(dead_code))]

use crate::core::state::AppCommand;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

/// 修饰键位标记（仅用于本模块内部匹配，与 Windows 的 `MOD_*` 无关）。
pub const MOD_CTRL: u8 = 0b0001;
pub const MOD_ALT: u8 = 0b0010;
pub const MOD_SHIFT: u8 = 0b0100;
pub const MOD_WIN: u8 = 0b1000;

// 本模块直接引用的 Windows 虚拟键码（保持跨平台可编译、可单测）。
pub const VK_F1: u32 = 0x70;
pub const VK_F24: u32 = 0x87;
pub const VK_PRINTSCREEN: u32 = 0x2C;
pub const VK_SPACE: u32 = 0x20;
pub const VK_TAB: u32 = 0x09;
pub const VK_ENTER: u32 = 0x0D;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;

/// 设置页打开/编辑快捷键期间暂停钩子接管。
static HOOK_SUPPRESSED: AtomicBool = AtomicBool::new(false);

/// 通知低级键盘钩子：设置页打开期间放行所有按键，关闭后恢复接管。
pub fn set_suppressed(suppressed: bool) {
    HOOK_SUPPRESSED.store(suppressed, Ordering::Relaxed);
}

/// 一个可被低级键盘钩子匹配的按键组合。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyChord {
    /// 必须精确按下的修饰键集合（`MOD_*` 位或）。
    pub mods: u8,
    /// Windows 虚拟键码。
    pub vk: u32,
}

/// 钩子兜底绑定：命中的组合键与要发送给 App 的命令。
#[derive(Debug, Clone)]
pub struct HookBinding {
    pub chord: KeyChord,
    pub command: AppCommand,
}

/// 把配置中的快捷键文本解析为「修饰键集合 + 虚拟键码」。
///
/// 支持与设置页一致的写法：`F1`、`Ctrl+Shift+F2`、`Alt+A`、`Win+Space`、
/// `PrintScreen` / `PrtSc` 等；大小写不敏感。无法映射时返回 `None`。
pub fn parse_chord(raw: &str) -> Option<KeyChord> {
    let normalized = raw.trim();
    if normalized.is_empty() {
        return None;
    }
    let mut mods = 0u8;
    let mut vk: Option<u32> = None;
    for part in normalized.split('+').map(str::trim) {
        if part.is_empty() {
            return None;
        }
        if let Some(flag) = modifier_flag(part) {
            if vk.is_some() {
                return None; // 修饰键必须写在主键之前
            }
            mods |= flag;
            continue;
        }
        if vk.is_some() {
            return None; // 只允许一个主键
        }
        vk = Some(key_token_to_vk(part)?);
    }
    Some(KeyChord { mods, vk: vk? })
}

/// 修饰键精确匹配：主键一致，且按下/未按下的修饰键集合完全一致。
///
/// 例如配置为 `F1` 时，`Ctrl+F1` 不会误触发；配置为 `Ctrl+F1` 时，
/// 只有 Ctrl 按下且 Shift / Alt / Win 均未按下才会命中。
pub fn chord_matches(chord: &KeyChord, vk: u32, active_mods: u8) -> bool {
    chord.vk == vk && chord.mods == active_mods
}

/// 在绑定表中查找命中项（`active_mods` 同样要求精确匹配）。
pub fn find_binding(bindings: &[HookBinding], vk: u32, active_mods: u8) -> Option<usize> {
    bindings
        .iter()
        .position(|binding| chord_matches(&binding.chord, vk, active_mods))
}

/// 由四个修饰键的按下状态合成位标记。
pub const fn modifier_mask(ctrl: bool, alt: bool, shift: bool, win: bool) -> u8 {
    let mut mask = 0u8;
    if ctrl {
        mask |= MOD_CTRL;
    }
    if alt {
        mask |= MOD_ALT;
    }
    if shift {
        mask |= MOD_SHIFT;
    }
    if win {
        mask |= MOD_WIN;
    }
    mask
}

fn modifier_flag(token: &str) -> Option<u8> {
    match token.trim().to_ascii_uppercase().as_str() {
        "CTRL" | "CONTROL" | "COMMANDORCONTROL" | "COMMANDORCTRL" | "CMDORCTRL"
        | "CMDORCONTROL" => Some(MOD_CTRL),
        "ALT" | "OPTION" => Some(MOD_ALT),
        "SHIFT" => Some(MOD_SHIFT),
        "WIN" | "SUPER" | "META" | "CMD" | "COMMAND" => Some(MOD_WIN),
        _ => None,
    }
}

fn key_token_to_vk(token: &str) -> Option<u32> {
    let upper = token.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return None;
    }

    // F1–F24
    if let Some(rest) = upper.strip_prefix('F') {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(n) = rest.parse::<u32>() {
                let vk = n
                    .checked_sub(1)
                    .and_then(|offset| VK_F1.checked_add(offset));
                if let Some(vk) = vk
                    && (VK_F1..=VK_F24).contains(&vk)
                {
                    return Some(vk);
                }
            }
            return None; // F0 / F25+ 不支持
        }
    }

    match upper.as_str() {
        "PRINTSCREEN" | "PRTSC" | "PRTSCN" | "SNAPSHOT" => return Some(VK_PRINTSCREEN),
        "SPACE" => return Some(VK_SPACE),
        "TAB" => return Some(VK_TAB),
        "ENTER" | "RETURN" | "NUMPADENTER" | "NUMENTER" => return Some(VK_ENTER),
        "ESC" | "ESCAPE" => return Some(VK_ESCAPE),
        "BACKSPACE" | "BACK" => return Some(0x08),
        "DELETE" | "DEL" => return Some(0x2E),
        "INSERT" | "INS" => return Some(0x2D),
        "HOME" => return Some(0x24),
        "END" => return Some(0x23),
        "PAGEUP" | "PGUP" | "PRIOR" => return Some(0x21),
        "PAGEDOWN" | "PGDN" | "NEXT" => return Some(0x22),
        "UP" | "ARROWUP" => return Some(VK_UP),
        "DOWN" | "ARROWDOWN" => return Some(VK_DOWN),
        "LEFT" | "ARROWLEFT" => return Some(VK_LEFT),
        "RIGHT" | "ARROWRIGHT" => return Some(VK_RIGHT),
        "PAUSE" | "PAUSEBREAK" => return Some(0x13),
        "SCROLLLOCK" => return Some(0x91),
        "NUMLOCK" => return Some(0x90),
        "CAPSLOCK" => return Some(0x14),
        "CONTEXTMENU" => return Some(0x5D),
        "MEDIAPLAYPAUSE" | "PLAYPAUSE" => return Some(0xB3),
        "MEDIASTOP" => return Some(0xB2),
        "MEDIATRACKNEXT" => return Some(0xB0),
        "MEDIATRACKPREV" | "MEDIATRACKPREVIOUS" => return Some(0xB1),
        "VOLUMEUP" | "AUDIOVOLUMEUP" => return Some(0xAF),
        "VOLUMEDOWN" | "AUDIOVOLUMEDOWN" => return Some(0xAE),
        "VOLUMEMUTE" | "AUDIOVOLUMEMUTE" => return Some(0xAD),
        // OEM 符号键
        "BACKQUOTE" | "`" => return Some(0xC0),
        "MINUS" | "-" => return Some(0xBD),
        "EQUAL" | "=" => return Some(0xBB),
        "BRACKETLEFT" | "[" => return Some(0xDB),
        "BRACKETRIGHT" | "]" => return Some(0xDD),
        "BACKSLASH" | "\\" => return Some(0xDC),
        "SEMICOLON" | ";" => return Some(0xBA),
        "QUOTE" | "'" => return Some(0xDE),
        "COMMA" | "," => return Some(0xBC),
        "PERIOD" | "." => return Some(0xBE),
        "SLASH" | "/" => return Some(0xBF),
        _ => {}
    }

    // 数字小键盘（Num0–Num9 / Numpad0–Numpad9 及常见运算键）
    if let Some(rest) = upper
        .strip_prefix("NUMPAD")
        .or_else(|| upper.strip_prefix("NUM"))
    {
        if rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit() {
            return Some(0x60 + u32::from(rest.as_bytes()[0] - b'0'));
        }
        match rest {
            "MULTIPLY" => return Some(0x6A),
            "ADD" | "PLUS" => return Some(0x6B),
            "SUBTRACT" => return Some(0x6D),
            "DECIMAL" => return Some(0x6E),
            "DIVIDE" => return Some(0x6F),
            _ => {}
        }
    }

    // KeyA / Digit1 形式
    if let Some(letter) = upper.strip_prefix("KEY") {
        if letter.len() == 1 && letter.as_bytes()[0].is_ascii_uppercase() {
            return Some(u32::from(letter.as_bytes()[0]));
        }
    }
    if let Some(digit) = upper.strip_prefix("DIGIT") {
        if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() {
            return Some(u32::from(digit.as_bytes()[0]));
        }
    }

    // 单字母（VK_A..VK_Z = 0x41..0x5A）/ 单数字（VK_0..VK_9 = 0x30..0x39）
    if upper.len() == 1 {
        let b = upper.as_bytes()[0];
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            return Some(u32::from(b));
        }
    }
    None
}

/// 用给定绑定表替换钩子兜底绑定。
///
/// - `bindings` 为空时仅清空旧绑定，不安装钩子，所有按键放行；
/// - 首次出现非空绑定时安装一次低级键盘钩子线程，之后 reload 只更新绑定表；
/// - 钩子安装或映射失败时返回错误，绑定表保持为空（由调用方保留原注册失败信息）。
pub fn apply_fallback_bindings(
    bindings: Vec<HookBinding>,
    cmd_tx: &Sender<AppCommand>,
    egui_ctx: &egui::Context,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        imp::apply(bindings, cmd_tx, egui_ctx)
    }
    #[cfg(not(windows))]
    {
        let _ = (cmd_tx, egui_ctx);
        if bindings.is_empty() {
            Ok(())
        } else {
            Err("当前系统不支持低级键盘钩子兜底".to_string())
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::atomic::AtomicU16;
    use std::sync::{Mutex, OnceLock, RwLock, mpsc};
    use std::time::Duration;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU,
        VK_RSHIFT, VK_RWIN,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, MSG, SetWindowsHookExW,
        TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN,
        WM_SYSKEYUP,
    };

    /// 安装钩子的握手超时（正常应在毫秒级内完成）。
    const INSTALL_TIMEOUT: Duration = Duration::from_secs(3);

    struct Dispatcher {
        cmd_tx: Sender<AppCommand>,
        egui_ctx: egui::Context,
    }

    enum InstallState {
        NotInstalled,
        Installed,
        Failed(String),
    }

    static BINDINGS: OnceLock<RwLock<Vec<HookBinding>>> = OnceLock::new();
    static DISPATCHER: OnceLock<Dispatcher> = OnceLock::new();
    static INSTALL_STATE: Mutex<InstallState> = Mutex::new(InstallState::NotInstalled);
    /// 已被本钩子吞掉 keydown 的按键；其 keyup 也必须吞掉，避免前台收到半截按键。
    static SWALLOWED: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

    // 修饰键跟踪位：左右键分开记录，另保留通用 VK（部分注入/远程输入会使用）。
    const TRACK_CTRL_L: u16 = 1 << 0;
    const TRACK_CTRL_R: u16 = 1 << 1;
    const TRACK_CTRL: u16 = 1 << 2;
    const TRACK_ALT_L: u16 = 1 << 3;
    const TRACK_ALT_R: u16 = 1 << 4;
    const TRACK_ALT: u16 = 1 << 5;
    const TRACK_SHIFT_L: u16 = 1 << 6;
    const TRACK_SHIFT_R: u16 = 1 << 7;
    const TRACK_SHIFT: u16 = 1 << 8;
    const TRACK_WIN_L: u16 = 1 << 9;
    const TRACK_WIN_R: u16 = 1 << 10;
    /// 当前按下的修饰键集合（仅钩子线程读写；启动时由 `GetAsyncKeyState` 初始化）。
    static MOD_STATE: AtomicU16 = AtomicU16::new(0);

    fn bindings_lock() -> &'static RwLock<Vec<HookBinding>> {
        BINDINGS.get_or_init(|| RwLock::new(Vec::new()))
    }

    fn set_bindings(bindings: Vec<HookBinding>) {
        match bindings_lock().write() {
            Ok(mut guard) => *guard = bindings,
            Err(poisoned) => *poisoned.into_inner() = bindings,
        }
    }

    pub(super) fn apply(
        bindings: Vec<HookBinding>,
        cmd_tx: &Sender<AppCommand>,
        egui_ctx: &egui::Context,
    ) -> Result<(), String> {
        // 先清空旧绑定：即使新钩子安装失败，也不再拦截旧组合键。
        set_bindings(Vec::new());
        if bindings.is_empty() {
            return Ok(());
        }
        ensure_installed(cmd_tx, egui_ctx)?;
        set_bindings(bindings);
        Ok(())
    }

    fn ensure_installed(
        cmd_tx: &Sender<AppCommand>,
        egui_ctx: &egui::Context,
    ) -> Result<(), String> {
        let _ = DISPATCHER.get_or_init(|| Dispatcher {
            cmd_tx: cmd_tx.clone(),
            egui_ctx: egui_ctx.clone(),
        });
        let mut state = INSTALL_STATE
            .lock()
            .map_err(|_| "低级键盘钩子状态异常".to_string())?;
        match &*state {
            InstallState::Installed => return Ok(()),
            // 上次安装失败时重试一次；线程若未建成则不存在重复钩子。
            InstallState::Failed(previous) => {
                tracing::warn!("重新尝试安装低级键盘钩子（上次失败: {previous}）");
                *state = InstallState::NotInstalled;
            }
            InstallState::NotInstalled => {}
        }
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let spawn = std::thread::Builder::new()
            .name("flashcap-hotkey-hook".to_string())
            .spawn(move || hook_thread(ready_tx));
        if let Err(e) = spawn {
            let msg = format!("创建低级键盘钩子线程失败: {e}");
            *state = InstallState::Failed(msg.clone());
            return Err(msg);
        }
        match ready_rx.recv_timeout(INSTALL_TIMEOUT) {
            Ok(Ok(())) => {
                *state = InstallState::Installed;
                Ok(())
            }
            Ok(Err(e)) => {
                *state = InstallState::Failed(e.clone());
                Err(e)
            }
            Err(_) => {
                let msg = "安装低级键盘钩子超时".to_string();
                *state = InstallState::Failed(msg.clone());
                Err(msg)
            }
        }
    }

    fn hook_thread(ready_tx: mpsc::Sender<Result<(), String>>) {
        // 钩子安装前先同步一次物理修饰键状态（之后完全由钩子事件流维护）。
        init_modifier_state();
        let hook =
            match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), None, 0) } {
                Ok(hook) => hook,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("安装低级键盘钩子失败: {e}")));
                    return;
                }
            };
        let _ = ready_tx.send(Ok(()));

        // 低级键盘钩子依赖本线程的消息循环接收回调；循环在 WM_QUIT / 出错时退出。
        let mut msg = MSG::default();
        unsafe {
            loop {
                let result = GetMessageW(&mut msg, None, 0, 0);
                if result.0 <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnhookWindowsHookEx(hook);
        }
    }

    unsafe extern "system" fn keyboard_hook_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let pass_through = || unsafe { CallNextHookEx(None, code, wparam, lparam) };
        if code < 0 || lparam.0 == 0 {
            return pass_through();
        }
        let message = wparam.0 as u32;
        let key_down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        let key_up = message == WM_KEYUP || message == WM_SYSKEYUP;
        if !key_down && !key_up {
            return pass_through();
        }
        let vk = unsafe { (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode };
        if vk > u32::from(u8::MAX) {
            return pass_through();
        }

        // 先维护修饰键状态（即使处于抑制期或该键不被接管，也必须持续跟踪）。
        // 修饰键本身永远不作为主键，记录后直接放行。
        if track_modifier(vk, key_down) {
            return pass_through();
        }

        // 设置页打开/编辑快捷键期间：一律放行，并清理可能残留的吞键状态。
        if HOOK_SUPPRESSED.load(Ordering::Relaxed) {
            if key_up {
                clear_swallowed(vk);
            }
            return pass_through();
        }

        if key_up {
            if clear_swallowed(vk) {
                return LRESULT(1);
            }
            return pass_through();
        }

        // keydown：该键的按下已被吞掉时，自动重复的 keydown 继续吞掉且不重复触发动作。
        if is_swallowed(vk) {
            return LRESULT(1);
        }
        let active_mods = current_mods();
        if dispatch_if_matched(vk, active_mods) {
            mark_swallowed(vk);
            return LRESULT(1);
        }
        pass_through()
    }

    fn dispatch_if_matched(vk: u32, active_mods: u8) -> bool {
        let Ok(guard) = bindings_lock().read() else {
            return false;
        };
        let Some(index) = find_binding(&guard, vk, active_mods) else {
            return false;
        };
        let Some(binding) = guard.get(index) else {
            return false;
        };
        let Some(dispatcher) = DISPATCHER.get() else {
            return false;
        };
        let _ = dispatcher.cmd_tx.send(binding.command.clone());
        dispatcher.egui_ctx.request_repaint();
        true
    }

    fn is_key_down(vk: u16) -> bool {
        let state = unsafe { GetAsyncKeyState(i32::from(vk)) };
        (state as u16 & 0x8000) != 0
    }

    fn init_modifier_state() {
        let mut state = 0u16;
        if is_key_down(VK_LCONTROL.0) {
            state |= TRACK_CTRL_L;
        }
        if is_key_down(VK_RCONTROL.0) {
            state |= TRACK_CTRL_R;
        }
        if is_key_down(VK_LMENU.0) {
            state |= TRACK_ALT_L;
        }
        if is_key_down(VK_RMENU.0) {
            state |= TRACK_ALT_R;
        }
        if is_key_down(VK_LSHIFT.0) {
            state |= TRACK_SHIFT_L;
        }
        if is_key_down(VK_RSHIFT.0) {
            state |= TRACK_SHIFT_R;
        }
        if is_key_down(VK_LWIN.0) {
            state |= TRACK_WIN_L;
        }
        if is_key_down(VK_RWIN.0) {
            state |= TRACK_WIN_R;
        }
        MOD_STATE.store(state, Ordering::Relaxed);
    }

    /// 若是修饰键则更新跟踪状态并返回 `true`。
    fn track_modifier(vk: u32, down: bool) -> bool {
        let bit = match vk {
            0xA2 => TRACK_CTRL_L,
            0xA3 => TRACK_CTRL_R,
            0x11 => TRACK_CTRL,
            0xA4 => TRACK_ALT_L,
            0xA5 => TRACK_ALT_R,
            0x12 => TRACK_ALT,
            0xA0 => TRACK_SHIFT_L,
            0xA1 => TRACK_SHIFT_R,
            0x10 => TRACK_SHIFT,
            0x5B => TRACK_WIN_L,
            0x5C => TRACK_WIN_R,
            _ => return false,
        };
        let current = MOD_STATE.load(Ordering::Relaxed);
        let updated = if down { current | bit } else { current & !bit };
        MOD_STATE.store(updated, Ordering::Relaxed);
        true
    }

    fn current_mods() -> u8 {
        let state = MOD_STATE.load(Ordering::Relaxed);
        modifier_mask(
            state & (TRACK_CTRL_L | TRACK_CTRL_R | TRACK_CTRL) != 0,
            state & (TRACK_ALT_L | TRACK_ALT_R | TRACK_ALT) != 0,
            state & (TRACK_SHIFT_L | TRACK_SHIFT_R | TRACK_SHIFT) != 0,
            state & (TRACK_WIN_L | TRACK_WIN_R) != 0,
        )
    }

    fn is_swallowed(vk: u32) -> bool {
        SWALLOWED
            .get(vk as usize)
            .map(|flag| flag.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    fn mark_swallowed(vk: u32) {
        if let Some(flag) = SWALLOWED.get(vk as usize) {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn clear_swallowed(vk: u32) -> bool {
        match SWALLOWED.get(vk as usize) {
            Some(flag) => flag.swap(false, Ordering::Relaxed),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::state::CaptureMode;

    fn chord(raw: &str) -> KeyChord {
        parse_chord(raw).unwrap_or_else(|| panic!("{raw:?} should parse"))
    }

    #[test]
    fn parse_f1_maps_to_virtual_key_f1_without_modifiers() {
        let parsed = chord("F1");
        assert_eq!((parsed.mods, parsed.vk), (0, VK_F1));
        assert_eq!((parsed.mods, parsed.vk), (0, 0x70));
    }

    #[test]
    fn parse_ctrl_shift_f2() {
        let parsed = chord("Ctrl+Shift+F2");
        assert_eq!(parsed.mods, MOD_CTRL | MOD_SHIFT);
        assert_eq!(parsed.vk, 0x71);
        // 空格与大小写不敏感
        assert_eq!(
            parse_chord(" ctrl + SHIFT + f2 ").map(|c| (c.mods, c.vk)),
            Some((MOD_CTRL | MOD_SHIFT, 0x71))
        );
    }

    #[test]
    fn parse_supports_ctrl_alt_shift_win_and_aliases() {
        assert_eq!(
            parse_chord("Alt+A").map(|c| (c.mods, c.vk)),
            Some((MOD_ALT, 0x41))
        );
        assert_eq!(
            parse_chord("Win+F5").map(|c| (c.mods, c.vk)),
            Some((MOD_WIN, 0x74))
        );
        assert_eq!(
            parse_chord("Control+Alt+Shift+Meta+PrintScreen").map(|c| (c.mods, c.vk)),
            Some((MOD_CTRL | MOD_ALT | MOD_SHIFT | MOD_WIN, VK_PRINTSCREEN))
        );
        assert_eq!(
            parse_chord("PrtSc").map(|c| (c.mods, c.vk)),
            Some((0, VK_PRINTSCREEN))
        );
        assert_eq!(
            parse_chord("Super+KeyA").map(|c| (c.mods, c.vk)),
            Some((MOD_WIN, 0x41))
        );
        assert_eq!(
            parse_chord("Option+Digit1").map(|c| (c.mods, c.vk)),
            Some((MOD_ALT, 0x31))
        );
    }

    #[test]
    fn parse_supports_common_keys() {
        let cases: [(&str, u32); 27] = [
            ("F1", VK_F1),
            ("F2", 0x71),
            ("F12", 0x7B),
            ("F13", 0x7C),
            ("F24", VK_F24),
            ("A", 0x41),
            ("z", 0x5A),
            ("0", 0x30),
            ("9", 0x39),
            ("PrintScreen", VK_PRINTSCREEN),
            ("Space", VK_SPACE),
            ("Tab", VK_TAB),
            ("Enter", VK_ENTER),
            ("Return", VK_ENTER),
            ("Esc", VK_ESCAPE),
            ("Escape", VK_ESCAPE),
            ("Left", VK_LEFT),
            ("Up", VK_UP),
            ("Right", VK_RIGHT),
            ("Down", VK_DOWN),
            ("ArrowUp", VK_UP),
            ("Delete", 0x2E),
            ("Insert", 0x2D),
            ("Home", 0x24),
            ("End", 0x23),
            ("PageUp", 0x21),
            ("PageDown", 0x22),
        ];
        for (raw, vk) in cases {
            let parsed = chord(raw);
            assert_eq!((parsed.mods, parsed.vk), (0, vk), "raw={raw}");
        }
    }

    #[test]
    fn parse_unknown_or_invalid_returns_none() {
        for raw in [
            "",
            "   ",
            "Ctrl+",
            "Ctrl",
            "+F1",
            "Ctrl+Banana",
            "Ctrl+A+B",
            "Ctrl+Alt",
            "F0",
            "F25",
            "F100",
            "Alt+Win",
            "Foo+Bar",
            "A+Ctrl",
        ] {
            assert!(parse_chord(raw).is_none(), "raw={raw:?} should fail");
        }
    }

    #[test]
    fn matching_requires_exact_modifier_set() {
        let f1 = chord("F1");
        assert!(chord_matches(&f1, VK_F1, 0));
        assert!(!chord_matches(&f1, VK_F1, MOD_CTRL));
        assert!(!chord_matches(&f1, VK_F1, MOD_ALT));
        assert!(!chord_matches(&f1, VK_F1, MOD_SHIFT));
        assert!(!chord_matches(&f1, VK_F1, MOD_WIN));
        assert!(!chord_matches(&f1, 0x71, 0));

        let ctrl_f1 = chord("Ctrl+F1");
        assert!(chord_matches(&ctrl_f1, VK_F1, MOD_CTRL));
        assert!(!chord_matches(&ctrl_f1, VK_F1, 0));
        assert!(!chord_matches(&ctrl_f1, VK_F1, MOD_CTRL | MOD_SHIFT));
        assert!(!chord_matches(&ctrl_f1, VK_F1, MOD_CTRL | MOD_ALT));
        assert!(!chord_matches(&ctrl_f1, VK_F1, MOD_CTRL | MOD_WIN));
        assert!(!chord_matches(&ctrl_f1, 0x71, MOD_CTRL));
    }

    #[test]
    fn modifier_mask_sets_expected_bits() {
        assert_eq!(modifier_mask(false, false, false, false), 0);
        assert_eq!(modifier_mask(true, false, false, false), MOD_CTRL);
        assert_eq!(modifier_mask(false, true, false, false), MOD_ALT);
        assert_eq!(modifier_mask(false, false, true, false), MOD_SHIFT);
        assert_eq!(modifier_mask(false, false, false, true), MOD_WIN);
        assert_eq!(
            modifier_mask(true, true, true, true),
            MOD_CTRL | MOD_ALT | MOD_SHIFT | MOD_WIN
        );
    }

    #[test]
    fn find_binding_only_matches_its_own_chord() {
        let bindings = vec![
            HookBinding {
                chord: chord("F1"),
                command: AppCommand::TriggerCapture(CaptureMode::RegionOrWindow),
            },
            HookBinding {
                chord: chord("Ctrl+Shift+F2"),
                command: AppCommand::StartRecording,
            },
            HookBinding {
                chord: chord("PrintScreen"),
                command: AppCommand::TriggerCapture(CaptureMode::FullScreen),
            },
        ];
        assert_eq!(find_binding(&bindings, VK_F1, 0), Some(0));
        assert_eq!(find_binding(&bindings, VK_F1, MOD_CTRL), None);
        assert_eq!(find_binding(&bindings, 0x71, MOD_CTRL | MOD_SHIFT), Some(1));
        assert_eq!(find_binding(&bindings, 0x71, MOD_CTRL), None);
        assert_eq!(find_binding(&bindings, VK_PRINTSCREEN, 0), Some(2));
        assert_eq!(find_binding(&bindings, VK_PRINTSCREEN, MOD_ALT), None);
        assert_eq!(find_binding(&bindings, 0x72, 0), None);
        assert_eq!(find_binding(&[], VK_F1, 0), None);
    }

    /// 真实桌面冒烟测试：安装钩子后通过 SendInput 注入 Ctrl+Shift+F24，
    /// 验证「修饰键事件流跟踪 → 精确匹配 → 发送 AppCommand」整条链路。
    ///
    /// 默认忽略（会向系统注入真实按键，且需要交互式桌面会话）；手动运行：
    /// `cargo test hook_runtime_smoke -- --ignored --nocapture`。
    ///
    /// 注意 UIPI：本测试进程通常是非管理员进程，若运行瞬间前台是管理员窗口
    /// （例如以管理员身份运行的 FlashCap 截图遮罩），钩子收不到按键会失败；
    /// 请先切到普通窗口（或让 FlashCap 以非管理员运行）再执行。测试最多重试 5 次
    /// 以容忍短暂的焦点切换。
    #[cfg(windows)]
    #[test]
    #[ignore = "需要交互式桌面并会注入真实按键；手动运行：cargo test hook_runtime_smoke -- --ignored --nocapture"]
    fn hook_runtime_smoke_dispatches_injected_ctrl_shift_f24() {
        use crate::core::state::AppCommand;
        use std::sync::mpsc;
        use std::time::Duration;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
            VK_F24, VK_LCONTROL, VK_LSHIFT,
        };

        fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: if up {
                            KEYEVENTF_KEYUP
                        } else {
                            Default::default()
                        },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }
        }

        let (tx, rx) = mpsc::channel::<AppCommand>();
        let ctx = egui::Context::default();
        let bindings = vec![HookBinding {
            chord: chord("Ctrl+Shift+F24"),
            command: AppCommand::PinFromClipboard,
        }];
        apply_fallback_bindings(bindings, &tx, &ctx).expect("低级键盘钩子应能安装");
        std::thread::sleep(Duration::from_millis(400));

        let inputs = [
            key(VK_LCONTROL, false),
            key(VK_LSHIFT, false),
            key(VK_F24, false),
            key(VK_F24, true),
            key(VK_LSHIFT, true),
            key(VK_LCONTROL, true),
        ];
        let mut received = false;
        for _ in 0..5 {
            let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
            assert_eq!(
                sent as usize,
                inputs.len(),
                "SendInput 应成功注入全部按键事件"
            );
            if matches!(
                rx.recv_timeout(Duration::from_millis(500)),
                Ok(AppCommand::PinFromClipboard)
            ) {
                received = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        // 无论成败都先清空绑定，避免残留吞键。
        apply_fallback_bindings(Vec::new(), &tx, &ctx).expect("清空绑定应成功");
        assert!(
            received,
            "钩子未命中注入的 Ctrl+Shift+F24。若前台是管理员窗口（UIPI）或正被截图遮罩占用，请先切到普通窗口再重试。"
        );
    }
}
