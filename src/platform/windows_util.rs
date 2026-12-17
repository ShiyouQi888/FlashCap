use std::fs;
use std::path::Path;

#[cfg(windows)]
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, POINT, RECT,
};
#[cfg(windows)]
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, HBITMAP, HDC, HGDIOBJ, BitBlt, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC,
    SRCCOPY, SelectObject,
};
#[cfg(windows)]
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
#[cfg(windows)]
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
#[cfg(windows)]
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
};
#[cfg(windows)]
use windows::Win32::UI::Shell::ShellExecuteW;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetCursorPos, SetCursorPos, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
};
#[cfg(windows)]
use windows::core::HSTRING;
#[cfg(windows)]
use windows::core::PCWSTR;

pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: HANDLE,
}

impl SingleInstanceGuard {
    pub fn try_acquire() -> Result<Self, String> {
        #[cfg(windows)]
        {
            let name: Vec<u16> = "Local\\FlashCap_SingleInstance_Mutex\0"
                .encode_utf16()
                .collect();
            unsafe {
                let handle = CreateMutexW(None, false, PCWSTR::from_raw(name.as_ptr()))
                    .map_err(|e| format!("创建单实例互斥体失败: {e}"))?;
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    return Err("FlashCap 已在运行中，请查看系统托盘图标或悬浮小窗口。".to_string());
                }
                Ok(Self { handle })
            }
        }
        #[cfg(not(windows))]
        {
            Ok(Self {})
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if !self.handle.is_invalid() {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

pub fn enable_per_monitor_dpi_awareness() {
    #[cfg(windows)]
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn get_cursor_screen_pos() -> Option<(i32, i32)> {
    #[cfg(windows)]
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            return Some((pt.x, pt.y));
        }
    }
    None
}

/// 将光标移动到物理坐标并发送垂直滚轮事件（负值向下滚动）
pub fn send_mouse_wheel_at(x: i32, y: i32, wheel_delta: i32) {
    #[cfg(windows)]
    unsafe {
        let _ = SetCursorPos(x, y);
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: wheel_delta as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
    #[cfg(not(windows))]
    let _ = (x, y, wheel_delta);
}

/// 使用 Win32 GDI BitBlt 高速截取虚拟屏幕局部物理矩形（耗时通常 < 4ms）
pub fn capture_screen_region_rgba(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> Result<image::RgbaImage, String> {
    if width == 0 || height == 0 {
        return Err("捕获区域宽高不能为 0".to_string());
    }
    #[cfg(windows)]
    unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return Err("获取屏幕 DC 失败".to_string());
        }
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        if hdc_mem.is_invalid() {
            let _ = ReleaseDC(None, hdc_screen);
            return Err("创建内存 DC 失败".to_string());
        }
        let hbm = CreateCompatibleBitmap(hdc_screen, width as i32, height as i32);
        if hbm.is_invalid() {
            let _ = DeleteDC(hdc_mem);
            let _ = ReleaseDC(None, hdc_screen);
            return Err("创建兼容位图失败".to_string());
        }
        let old_obj = SelectObject(hdc_mem, hbm.into());
        let blit_ok = BitBlt(
            hdc_mem,
            0,
            0,
            width as i32,
            height as i32,
            Some(hdc_screen),
            x,
            y,
            SRCCOPY,
        )
        .is_ok();

        let mut buf = vec![0u8; (width * height * 4) as usize];
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let lines = if blit_ok {
            GetDIBits(
                hdc_mem,
                hbm,
                0,
                height,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        let _ = SelectObject(hdc_mem, old_obj);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(hdc_mem);
        let _ = ReleaseDC(None, hdc_screen);

        if !blit_ok || lines == 0 {
            return Err("GDI 区域抓屏失败".to_string());
        }

        // BGRA -> RGBA (alpha = 255)
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }

        image::RgbaImage::from_raw(width, height, buf).ok_or_else(|| "构造区域位图失败".to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = (x, y);
        Err("当前平台不支持 GDI 区域抓屏".to_string())
    }
}

/// 可复用的高速抓帧器：屏幕 DC、内存 DC、兼容位图跨帧缓存，只创建一次。
///
/// 抓帧写入调用方提供的缓冲区（`capture_into`），这样录制线程可以循环复用一组
/// RGBA buffer，避免每帧重建 GDI 对象 + 重分配 8MB buffer。
/// 注意：真正的耗时大头是 BitBlt（实测 1080p 约 21ms，RDP 会话下更慢），
/// GetDIBits 与 BGRA→RGBA 转换都 <1ms；因此录制必须把抓帧与编码分到两个线程。
pub struct ScreenCapturer {
    #[cfg(windows)]
    hdc_screen: HDC,
    #[cfg(windows)]
    hdc_mem: HDC,
    #[cfg(windows)]
    hbm: HBITMAP,
    #[cfg(windows)]
    old_obj: HGDIOBJ,
    width: u32,
    height: u32,
}

// GDI 句柄（HDC/HBITMAP）是指针包装，windows-rs 未标记 Send。
// ScreenCapturer 在其创建的线程内独占使用这些句柄（抓帧线程 new + 使用 + Drop 都在同一线程），
// 不跨线程共享，故 Send 是安全的。
#[cfg(windows)]
unsafe impl Send for ScreenCapturer {}

impl ScreenCapturer {
    /// 创建抓帧器，尺寸固定（录制区域的物理像素）。区域尺寸变化需重建实例。
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err("捕获区域宽高不能为 0".to_string());
        }
        #[cfg(windows)]
        unsafe {
            let hdc_screen = GetDC(None);
            if hdc_screen.is_invalid() {
                return Err("获取屏幕 DC 失败".to_string());
            }
            let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
            if hdc_mem.is_invalid() {
                let _ = ReleaseDC(None, hdc_screen);
                return Err("创建内存 DC 失败".to_string());
            }
            let hbm = CreateCompatibleBitmap(hdc_screen, width as i32, height as i32);
            if hbm.is_invalid() {
                let _ = DeleteDC(hdc_mem);
                let _ = ReleaseDC(None, hdc_screen);
                return Err("创建兼容位图失败".to_string());
            }
            let old_obj = SelectObject(hdc_mem, hbm.into());
            Ok(Self {
                hdc_screen,
                hdc_mem,
                hbm,
                old_obj,
                width,
                height,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (width, height);
            Err("当前平台不支持 GDI 区域抓屏".to_string())
        }
    }

    pub fn buffer_size(&self) -> usize {
        (self.width * self.height * 4) as usize
    }

    /// 抓取左上角 (x, y) 处 width×height 区域，写入调用方提供的 RGBA 缓冲区。
    /// `dst` 长度须 ≥ `buffer_size()`。缓冲区归调用方所有，可跨帧复用。
    pub fn capture_into(&mut self, x: i32, y: i32, dst: &mut [u8]) -> Result<(), String> {
        #[cfg(windows)]
        unsafe {
            if dst.len() < self.buffer_size() {
                return Err("抓帧目标缓冲区过小".to_string());
            }
            let blit_ok = BitBlt(
                self.hdc_mem,
                0,
                0,
                self.width as i32,
                self.height as i32,
                Some(self.hdc_screen),
                x,
                y,
                SRCCOPY,
            )
            .is_ok();
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: self.width as i32,
                    biHeight: -(self.height as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let lines = if blit_ok {
                GetDIBits(
                    self.hdc_mem,
                    self.hbm,
                    0,
                    self.height,
                    Some(dst.as_mut_ptr() as *mut core::ffi::c_void),
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            } else {
                0
            };
            if !blit_ok || lines == 0 {
                return Err("GDI 区域抓屏失败".to_string());
            }
            // BGRA -> RGBA (alpha = 255)
            for px in dst[..self.buffer_size()].chunks_exact_mut(4) {
                px.swap(0, 2);
                px[3] = 255;
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (x, y, dst);
            Err("当前平台不支持 GDI 区域抓屏".to_string())
        }
    }
}

impl Drop for ScreenCapturer {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            let _ = SelectObject(self.hdc_mem, self.old_obj);
            let _ = DeleteObject(self.hbm.into());
            let _ = DeleteDC(self.hdc_mem);
            let _ = ReleaseDC(None, self.hdc_screen);
        }
    }
}

/// 获取剔除 Win10/11 隐形阴影边框后的真实窗口物理矩形
pub fn get_dwm_extended_frame_bounds(hwnd_raw: usize) -> Option<(i32, i32, u32, u32)> {
    #[cfg(windows)]
    unsafe {
        if hwnd_raw == 0 {
            return None;
        }
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let mut rect = RECT::default();
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        );
        if hr.is_ok() && rect.right > rect.left && rect.bottom > rect.top {
            return Some((
                rect.left,
                rect.top,
                (rect.right - rect.left) as u32,
                (rect.bottom - rect.top) as u32,
            ));
        }
    }
    None
}

pub fn is_current_process_elevated() -> bool {
    #[cfg(windows)]
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_ok() {
            let mut elevation = TOKEN_ELEVATION::default();
            let mut ret_len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut elevation as *mut _ as *mut core::ffi::c_void),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
            .is_ok();
            let _ = CloseHandle(token);
            if ok {
                return elevation.TokenIsElevated != 0;
            }
        }
    }
    false
}

pub fn is_pid_elevated(pid: u32) -> bool {
    #[cfg(windows)]
    unsafe {
        if pid == 0 {
            return false;
        }
        let Ok(proc_handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            // 无法打开目标进程通常意味着目标权限高于当前普通进程（如提权/受保护进程）
            return !is_current_process_elevated();
        };
        let mut token = HANDLE::default();
        let elevated = if OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token).is_ok() {
            let mut elevation = TOKEN_ELEVATION::default();
            let mut ret_len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut elevation as *mut _ as *mut core::ffi::c_void),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
            .is_ok();
            let _ = CloseHandle(token);
            ok && elevation.TokenIsElevated != 0
        } else {
            false
        };
        let _ = CloseHandle(proc_handle);
        elevated
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

pub fn find_system_cjk_font_bytes() -> Option<Vec<u8>> {
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        r"C:\Windows\Fonts\Deng.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
    ];
    for p in candidates {
        let path = Path::new(p);
        if path.exists()
            && let Ok(bytes) = fs::read(path)
        {
            return Some(bytes);
        }
    }
    None
}

/// 用系统默认程序打开文件或文件夹（如默认播放器、资源管理器）。
pub fn open_path_in_system(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("文件或文件夹不存在：{}", path.display()));
    }
    #[cfg(windows)]
    {
        let target = HSTRING::from(path.to_string_lossy().as_ref());
        let verb = HSTRING::from("open");
        let result = unsafe { ShellExecuteW(None, &verb, &target, None, None, SW_SHOWNORMAL) };
        if result.0 as isize > 32 {
            Ok(())
        } else {
            Err(format!("无法用系统程序打开：{}", path.display()))
        }
    }
    #[cfg(not(windows))]
    {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        std::process::Command::new(opener)
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("无法用系统程序打开：{e}"))
    }
}

/// 让指定标题的顶层窗口不出现在屏幕捕获 / 录屏画面中（Windows 10 2004+）。
///
/// 用于录制控制条：它必须悬浮在录制区域上方，但不应被自己录进画面。
/// 失败（旧系统 / 窗口尚未创建）时返回 false，由调用方按帧重试。
pub fn exclude_window_from_capture(title: &str) -> bool {
    #[cfg(windows)]
    {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let Ok(hwnd) = FindWindowW(None, PCWSTR(wide.as_ptr())) else {
                return false;
            };
            if hwnd.0.is_null() {
                return false;
            }
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok()
        }
    }
    #[cfg(not(windows))]
    {
        let _ = title;
        false
    }
}
