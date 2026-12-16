//! 开机自启动与管理员启动（Windows）
//!
//! - 普通开机自启：写入当前用户注册表启动项
//!   `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（标准权限启动，无需管理员）。
//! - 管理员开机自启：创建登录触发的计划任务（`/RL HIGHEST`），登录后直接以管理员
//!   权限启动且不弹 UAC；创建/删除任务需要当前进程已提权。
//! - 管理员重启：`ShellExecuteW("runas", ...)` 触发 UAC，由 App 负责单实例交接。

use std::path::{Path, PathBuf};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
#[cfg(windows)]
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
#[cfg(windows)]
use windows::Win32::UI::Shell::ShellExecuteW;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
#[cfg(windows)]
use windows::core::{HSTRING, PCWSTR};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "FlashCap";
const TASK_NAME: &str = "FlashCap";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn current_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("无法获取当前程序路径：{e}"))
}

/// 注册表启动项值 / 计划任务 `/TR` 参数使用的可执行文件路径（带引号）。
fn quoted_exe(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// 创建管理员登录任务时传给 `schtasks.exe` 的参数（便于单元测试检查）。
fn admin_task_args(exe: &Path) -> Vec<String> {
    vec![
        "/Create".to_string(),
        "/TN".to_string(),
        TASK_NAME.to_string(),
        "/TR".to_string(),
        quoted_exe(exe),
        "/SC".to_string(),
        "ONLOGON".to_string(),
        "/RL".to_string(),
        "HIGHEST".to_string(),
        "/F".to_string(),
    ]
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn read_run_value() -> Option<String> {
    unsafe {
        let subkey = wide(RUN_KEY);
        let mut hkey = HKEY::default();
        let open = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut hkey,
        );
        if open != ERROR_SUCCESS {
            return None;
        }
        let name = wide(RUN_VALUE);
        let mut size = 0u32;
        let probe = RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        );
        if probe != ERROR_SUCCESS || size == 0 {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let query = RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        if query != ERROR_SUCCESS {
            return None;
        }
        let units: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let text = String::from_utf16_lossy(&units);
        Some(text.trim_end_matches('\0').to_string())
    }
}

#[cfg(windows)]
fn write_run_value(value: &str) -> Result<(), String> {
    unsafe {
        let subkey = wide(RUN_KEY);
        let mut hkey = HKEY::default();
        let err = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            None,
            &mut hkey,
            None,
        );
        if err != ERROR_SUCCESS {
            return Err(format!("打开开机启动注册表项失败（错误码 {}）", err.0));
        }
        let name = wide(RUN_VALUE);
        let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = std::slice::from_raw_parts(
            data.as_ptr() as *const u8,
            data.len() * std::mem::size_of::<u16>(),
        );
        let res = RegSetValueExW(hkey, PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes));
        let _ = RegCloseKey(hkey);
        if res != ERROR_SUCCESS {
            return Err(format!("写入开机启动注册表项失败（错误码 {}）", res.0));
        }
        Ok(())
    }
}

#[cfg(windows)]
fn delete_run_value() -> Result<(), String> {
    unsafe {
        let subkey = wide(RUN_KEY);
        let mut hkey = HKEY::default();
        let open = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if open == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if open != ERROR_SUCCESS {
            return Err(format!("打开开机启动注册表项失败（错误码 {}）", open.0));
        }
        let name = wide(RUN_VALUE);
        let res = RegDeleteValueW(hkey, PCWSTR(name.as_ptr()));
        let _ = RegCloseKey(hkey);
        if res != ERROR_SUCCESS && res != ERROR_FILE_NOT_FOUND {
            return Err(format!("移除开机启动注册表项失败（错误码 {}）", res.0));
        }
        Ok(())
    }
}

#[cfg(windows)]
fn run_hidden(program: &str, args: &[String]) -> Result<(bool, String), String> {
    let mut command = std::process::Command::new(program);
    command.args(args);
    command.creation_flags(CREATE_NO_WINDOW);
    let output = command
        .output()
        .map_err(|e| format!("无法执行 {program}：{e}"))?;
    let mut text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !stderr.is_empty() {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&stderr);
    }
    Ok((output.status.success(), text))
}

pub fn is_elevated() -> bool {
    crate::platform::windows_util::is_current_process_elevated()
}

/// 是否启用了普通（标准权限）开机自启动。
pub fn autostart_enabled() -> bool {
    #[cfg(windows)]
    {
        read_run_value().is_some()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 开关普通开机自启动（写入/移除 HKCU Run 项）。
pub fn set_autostart(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        if !enabled {
            return delete_run_value();
        }
        if admin_autostart_enabled() {
            return Err(
                "已开启「以管理员身份开机自启动」，请先关闭它，再开启普通开机自启动".to_string(),
            );
        }
        let exe = current_exe()?;
        write_run_value(&quoted_exe(&exe))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("开机自启动仅支持 Windows".to_string())
    }
}

/// 是否已创建管理员登录自启计划任务。
pub fn admin_autostart_enabled() -> bool {
    #[cfg(windows)]
    {
        let args = vec![
            "/Query".to_string(),
            "/TN".to_string(),
            TASK_NAME.to_string(),
        ];
        matches!(run_hidden("schtasks", &args), Ok((true, _)))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 开关管理员开机自启动（通过登录计划任务 `/RL HIGHEST`，需要当前已提权）。
pub fn set_admin_autostart(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        if !is_elevated() {
            return Err(
                "需要管理员权限：请先点击「以管理员身份重启」，授权后再设置管理员开机自启"
                    .to_string(),
            );
        }
        if !enabled {
            if !admin_autostart_enabled() {
                return Ok(());
            }
            let args = vec![
                "/Delete".to_string(),
                "/TN".to_string(),
                TASK_NAME.to_string(),
                "/F".to_string(),
            ];
            let (ok, text) = run_hidden("schtasks", &args)?;
            if !ok {
                return Err(format!(
                    "移除管理员开机自启任务失败：{}",
                    if text.is_empty() {
                        "请稍后重试".to_string()
                    } else {
                        text
                    }
                ));
            }
            return Ok(());
        }
        let exe = current_exe()?;
        let args = admin_task_args(&exe);
        let (ok, text) = run_hidden("schtasks", &args)?;
        if !ok {
            return Err(format!(
                "创建管理员开机自启任务失败：{}",
                if text.is_empty() {
                    "请确认系统允许创建登录计划任务".to_string()
                } else {
                    text
                }
            ));
        }
        // 避免与普通启动项重复启动；普通 Run 项当前用户永远可移除。
        let _ = delete_run_value();
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("管理员开机自启动仅支持 Windows".to_string())
    }
}

/// 以管理员身份重新启动本程序（触发 UAC）。调用方负责先释放单实例锁并退出当前进程。
pub fn relaunch_elevated() -> Result<(), String> {
    #[cfg(windows)]
    {
        let exe = current_exe()?;
        let target = HSTRING::from(exe.to_string_lossy().as_ref());
        let verb = HSTRING::from("runas");
        let params = HSTRING::from("--open-settings");
        let result = unsafe { ShellExecuteW(None, &verb, &target, &params, None, SW_SHOWNORMAL) };
        if result.0 as isize > 32 {
            Ok(())
        } else {
            Err("已取消管理员授权或系统拒绝提权（请确认 UAC 已允许，然后重试）".to_string())
        }
    }
    #[cfg(not(windows))]
    {
        Err("管理员重启仅支持 Windows".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_value_quotes_paths_with_spaces() {
        let exe = Path::new(r"C:\Program Files\FlashCap\flashcap.exe");
        assert_eq!(
            quoted_exe(exe),
            "\"C:\\Program Files\\FlashCap\\flashcap.exe\""
        );
        assert!(!quoted_exe(Path::new(r"C:\FlashCap\flashcap.exe")).contains("  "));
    }

    #[test]
    fn admin_task_uses_logon_and_highest_privileges() {
        let args = admin_task_args(Path::new(r"C:\Tools\FlashCap\flashcap.exe"));
        assert_eq!(args[0], "/Create");
        assert!(args.windows(2).any(|w| w[0] == "/SC" && w[1] == "ONLOGON"));
        assert!(args.windows(2).any(|w| w[0] == "/RL" && w[1] == "HIGHEST"));
        assert!(args.contains(&"/F".to_string()));
        assert!(args.contains(&"\"C:\\Tools\\FlashCap\\flashcap.exe\"".to_string()));
    }

    #[test]
    fn admin_autostart_is_rejected_without_elevation() {
        if !is_elevated() {
            assert!(
                set_admin_autostart(true).is_err(),
                "标准权限下不应允许创建管理员登录任务"
            );
        }
    }
}
