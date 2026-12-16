//! 系统剪贴板图像读写（v1.2 优化）
//!
//! 写入（Windows）：同时写入三种格式，最大化跨应用粘贴兼容性：
//! - PNG（注册格式 "PNG"）：保留完整 alpha，现代应用优先读取
//! - CF_DIBV5（BITMAPV5HEADER）：32 位带 alpha，Windows / Office 系
//! - CF_DIB（BITMAPINFOHEADER）：32 位 BI_RGB，兼容只认旧位图格式的老程序
//!
//! 读取（Windows）：依次尝试 PNG → CF_DIBV5 → CF_DIB → CF_BITMAP，
//! 解决仅提供 CF_DIB / CF_BITMAP 的软件（部分截图/聊天/办公工具）无法被粘贴的问题。
//! 上述格式全部失败时，再兜底读取 shell 文件剪贴板：
//! - `FileContents`：RDP 会话中 rdpclip.exe 会把图片剪贴板重写为临时 PNG 文件，
//!   此时只有 FileGroupDescriptorW + FileContents，直接按图片字节解码；
//! - `CF_HDROP`：资源管理器复制图片文件时，从文件列表中取第一个可解码的图片。
//!
//! 另提供进程内“最近一次成功复制图像”缓存 `last_copied_image()`，供调用方在
//! 剪贴板被系统改写且无法从字节解码时兜底。
//!
//! 非 Windows 平台保留 arboard 实现。

use image::RgbaImage;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

// 剪贴板格式常量（与 Win32 定义一致）
const CF_BITMAP: u32 = 2;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_DIBV5: u32 = 17;
const CF_HDROP: u32 = 15;

/// 最近复制图像缓存的最大像素数（约 64MP，RGBA 约 256MB）；超过则不缓存并清空旧值。
const MAX_CACHED_PIXELS: u64 = 64_000_000;
/// 读取 shell 文件剪贴板（FileContents / CF_HDROP）时的单份数据上限，避免误读大文件。
const MAX_SHELL_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// CF_HDROP 中允许尝试读取的图片扩展名（对应 image 依赖启用的 PNG/JPEG/WebP/BMP）。
const HDROP_IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "bmp", "webp"];

/// 将 RGBA 图像编码为 PNG 字节流
pub fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let mut buf = Vec::new();
    let enc = image::codecs::png::PngEncoder::new(&mut buf);
    enc.write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|e| format!("PNG 编码失败: {e}"))?;
    Ok(buf)
}

/// 将 RGBA 图像编码为 CF_DIB（BITMAPINFOHEADER 40 字节 + 32bpp BI_RGB，自下而上）
pub fn encode_dib(img: &RgbaImage) -> Vec<u8> {
    let (w, h) = (img.width(), img.height());
    let mut out = Vec::with_capacity(40 + (w * h * 4) as usize);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes()); // 正数：自下而上
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(w * h * 4).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // xpels, ypels, clrUsed, clrImportant
    for y in (0..h).rev() {
        for x in 0..w {
            let p = img.get_pixel(x, y).0;
            // CF_DIB BI_RGB 高字节（alpha）多数程序忽略，写 255 避免被误判透明
            out.extend_from_slice(&[p[2], p[1], p[0], 255]);
        }
    }
    out
}

/// 将 RGBA 图像编码为 CF_DIBV5（BITMAPV5HEADER 124 字节 + 32bpp BI_BITFIELDS，自下而上，含 alpha）
pub fn encode_dibv5(img: &RgbaImage) -> Vec<u8> {
    let (w, h) = (img.width(), img.height());
    let mut out = Vec::with_capacity(124 + (w * h * 4) as usize);
    out.extend_from_slice(&124u32.to_le_bytes()); // bV5Size
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes()); // 正数：自下而上（Word/WordPad 不支持负高度）
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
    out.extend_from_slice(&(w * h * 4).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // xpels, ypels, clrUsed, clrImportant
    out.extend_from_slice(&0x00ff_0000u32.to_le_bytes()); // red mask
    out.extend_from_slice(&0x0000_ff00u32.to_le_bytes()); // green mask
    out.extend_from_slice(&0x0000_00ffu32.to_le_bytes()); // blue mask
    out.extend_from_slice(&0xff00_0000u32.to_le_bytes()); // alpha mask
    out.extend_from_slice(&0x7352_4742u32.to_le_bytes()); // LCS_sRGB
    out.extend_from_slice(&[0u8; 36]); // CIEXYZTRIPLE endpoints
    out.extend_from_slice(&[0u8; 12]); // gamma R/G/B
    out.extend_from_slice(&4u32.to_le_bytes()); // LCS_GM_IMAGES
    out.extend_from_slice(&[0u8; 12]); // profileData, profileSize, reserved
    for y in (0..h).rev() {
        for x in 0..w {
            let p = img.get_pixel(x, y).0;
            out.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
    }
    out
}

fn extract_channel(v: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).count_ones();
    let max = if bits >= 32 {
        u32::MAX
    } else {
        (1u32 << bits) - 1
    };
    let raw = (v & mask) >> shift;
    ((raw as u64 * 255) / max.max(1) as u64) as u8
}

/// 解析 CF_DIB / CF_DIBV5 字节流为 RGBA 图像。支持 24/32 位、BI_RGB / BI_BITFIELDS、正/负高度。
pub fn decode_dib(bytes: &[u8]) -> Result<RgbaImage, String> {
    if bytes.len() < 40 {
        return Err("DIB 数据长度不足".to_string());
    }
    let header_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    if header_size < 40 || header_size > bytes.len() {
        return Err("DIB 头大小异常".to_string());
    }
    let w = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let h_signed = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
    if w <= 0 || h_signed == 0 {
        return Err("DIB 尺寸异常".to_string());
    }
    let top_down = h_signed < 0;
    let h = h_signed.unsigned_abs() as usize;
    let w_usize = w as usize;
    let bpp = u16::from_le_bytes(bytes[12 + 2..14 + 2].try_into().unwrap()) as usize;
    let compression = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
    let clr_used = u32::from_le_bytes(bytes[32..36].try_into().unwrap()) as usize;

    if bpp != 24 && bpp != 32 {
        return Err(format!("不支持的剪贴板位深: {bpp} bpp"));
    }
    if compression != 0 && compression != 3 {
        return Err(format!("不支持的 DIB 压缩方式: {compression}"));
    }

    // 读取颜色掩码（BI_BITFIELDS）
    let mut masks = (0x00ff_0000u32, 0x0000_ff00u32, 0x0000_00ffu32);
    let mut pixel_offset = header_size;
    if compression == 3 {
        if header_size >= 52 {
            masks.0 = u32::from_le_bytes(bytes[40..44].try_into().unwrap());
            masks.1 = u32::from_le_bytes(bytes[44..48].try_into().unwrap());
            masks.2 = u32::from_le_bytes(bytes[48..52].try_into().unwrap());
        } else {
            if bytes.len() < 52 {
                return Err("DIB 掩码数据缺失".to_string());
            }
            masks.0 = u32::from_le_bytes(bytes[40..44].try_into().unwrap());
            masks.1 = u32::from_le_bytes(bytes[44..48].try_into().unwrap());
            masks.2 = u32::from_le_bytes(bytes[48..52].try_into().unwrap());
            pixel_offset = 52;
        }
    }
    // 调色板（<=8bpp 未支持，上面已拒绝；>8bpp 仅当 clrUsed 非 0 时跳过）
    if bpp <= 8 {
        return Err("不支持调色板 DIB".to_string());
    }
    if clr_used > 0 {
        pixel_offset += clr_used * 4;
    }

    let bytes_pp = bpp / 8;
    let stride = (w_usize * bpp + 31) / 32 * 4;
    let needed = pixel_offset
        .checked_add(stride.checked_mul(h).ok_or("DIB 尺寸溢出")?)
        .ok_or("DIB 尺寸溢出")?;
    if bytes.len() < needed {
        return Err("DIB 像素数据不完整".to_string());
    }

    let mut out = vec![0u8; w_usize * h * 4];
    let mut any_alpha = false;
    for y in 0..h {
        let src_y = if top_down { y } else { h - 1 - y };
        let row = &bytes
            [pixel_offset + src_y * stride..pixel_offset + src_y * stride + w_usize * bytes_pp];
        let dst_row = &mut out[y * w_usize * 4..(y + 1) * w_usize * 4];
        for x in 0..w_usize {
            let s = &row[x * bytes_pp..(x + 1) * bytes_pp];
            let dst = &mut dst_row[x * 4..(x + 1) * 4];
            if bpp == 32 {
                let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                dst[0] = extract_channel(v, masks.0);
                dst[1] = extract_channel(v, masks.1);
                dst[2] = extract_channel(v, masks.2);
                dst[3] = if compression == 3 {
                    if s[3] != 0 {
                        any_alpha = true;
                    }
                    s[3]
                } else {
                    255 // BI_RGB 下的第 4 字节不可信，按不透明处理
                };
            } else {
                dst[0] = s[2];
                dst[1] = s[1];
                dst[2] = s[0];
                dst[3] = 255;
            }
        }
    }
    // 部分程序写入的 32bpp BI_BITFIELDS alpha 全为 0，视为不透明
    if bpp == 32 && compression == 3 && !any_alpha {
        for px in out.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
    RgbaImage::from_raw(w_usize as u32, h as u32, out)
        .ok_or_else(|| "构造剪贴板图像失败".to_string())
}

/// 将剪贴板 / 文件字节流按图片格式解码为 RGBA。
///
/// 适用于 FileContents（RDP 图片剪贴板里的临时 PNG）与 CF_HDROP 指向的图片文件。
/// 空数据、非图片数据或多文件拼接导致无法识别时返回 `None`，由调用方继续尝试其他兜底。
#[cfg_attr(not(windows), allow(dead_code))]
fn decode_image_payload(bytes: &[u8]) -> Option<RgbaImage> {
    if bytes.is_empty() {
        return None;
    }
    image::load_from_memory(bytes)
        .ok()
        .map(|img| img.to_rgba8())
}

/// 从候选文件列表中找到第一个可解码的图片文件并读取。
///
/// 仅考虑常见图片扩展名，并限制单文件大小，避免误读 CF_HDROP 中的大文件；
/// 读取或解码失败的文件会被跳过，继续尝试后续文件。
#[cfg_attr(not(windows), allow(dead_code))]
fn load_first_image_file(paths: &[PathBuf]) -> Option<RgbaImage> {
    for path in paths {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if !HDROP_IMAGE_EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_SHELL_IMAGE_BYTES as u64 {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        if let Some(img) = decode_image_payload(&bytes) {
            return Some(img);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 进程内“最近一次成功复制图像”缓存
// ---------------------------------------------------------------------------

static LAST_COPIED_IMAGE: OnceLock<Mutex<Option<RgbaImage>>> = OnceLock::new();

fn last_copied_slot() -> &'static Mutex<Option<RgbaImage>> {
    LAST_COPIED_IMAGE.get_or_init(|| Mutex::new(None))
}

/// 将图像存入指定缓存槽。空图或超过 `max_pixels` 时清空缓存，
/// 避免回退到更早的过期图像。锁中毒时取回内部值，避免 panic。
fn store_cached_image_limited(slot: &Mutex<Option<RgbaImage>>, img: &RgbaImage, max_pixels: u64) {
    let pixels = u64::from(img.width()) * u64::from(img.height());
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if pixels == 0 || pixels > max_pixels {
        *guard = None;
        return;
    }
    *guard = Some(img.clone());
}

fn store_cached_image(slot: &Mutex<Option<RgbaImage>>, img: &RgbaImage) {
    store_cached_image_limited(slot, img, MAX_CACHED_PIXELS);
}

fn load_cached_image(slot: &Mutex<Option<RgbaImage>>) -> Option<RgbaImage> {
    slot.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// 记录最近一次成功写入剪贴板的图像。仅在写入成功路径调用；失败时保留上一次成功值。
fn remember_copied_image(img: &RgbaImage) {
    store_cached_image(last_copied_slot(), img);
}

/// 最近一次由本进程成功复制到系统剪贴板的图像（进程内缓存，返回克隆）。
///
/// 用途：RDP 等环境下系统可能把剪贴板改写成 `FileGroupDescriptorW` + `FileContents`，
/// 或第三方程序随后覆盖剪贴板，导致 `read_image_from_clipboard` 读不到图像；
/// 调用方可在此返回值存在时作为兜底（例如 F3 钉图、粘贴）。
///
/// 注意：该缓存只在 `write_image_to_clipboard` 成功时更新，不会感知系统剪贴板被
/// 其他程序改写；调用方应仅在确认当前剪贴板没有可读图像时使用，避免粘贴旧图。
pub fn last_copied_image() -> Option<RgbaImage> {
    load_cached_image(last_copied_slot())
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, GetDC,
        GetDIBits, HBITMAP, HGDIOBJ, ReleaseDC,
    };
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    use windows::core::PCWSTR;

    struct ClipboardGuard;
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    fn open_with_retry() -> Result<ClipboardGuard, String> {
        for attempt in 0..6u64 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(ClipboardGuard);
            }
            std::thread::sleep(std::time::Duration::from_millis(15 * (attempt + 1)));
        }
        Err("打开系统剪贴板失败（可能被其他程序占用）".to_string())
    }

    fn register_format(name: &str) -> u32 {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { RegisterClipboardFormatW(PCWSTR::from_raw(wide.as_ptr())) }
    }

    fn register_png_format() -> u32 {
        register_format("PNG")
    }

    fn put_bytes(format: u32, bytes: &[u8]) -> Result<(), String> {
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len())
                .map_err(|e| format!("分配剪贴板内存失败: {e}"))?;
            let p = GlobalLock(h);
            if p.is_null() {
                let _ = GlobalFree(Some(h));
                return Err("锁定剪贴板内存失败".to_string());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
            let _ = GlobalUnlock(h);
            match SetClipboardData(format, Some(HANDLE(h.0))) {
                Ok(_) => Ok(()),
                Err(e) => {
                    let _ = GlobalFree(Some(h));
                    Err(format!("写入剪贴板失败: {e}"))
                }
            }
        }
    }

    fn get_bytes_with_limit(format: u32, max_size: usize) -> Option<Vec<u8>> {
        unsafe {
            if IsClipboardFormatAvailable(format).is_err() {
                return None;
            }
            let handle = GetClipboardData(format).ok()?;
            let hglobal = HGLOBAL(handle.0);
            let size = GlobalSize(hglobal);
            if size == 0 || size > max_size {
                return None;
            }
            let p = GlobalLock(hglobal);
            if p.is_null() {
                return None;
            }
            let slice = std::slice::from_raw_parts(p as *const u8, size);
            let v = slice.to_vec();
            let _ = GlobalUnlock(hglobal);
            Some(v)
        }
    }

    fn get_bytes(format: u32) -> Option<Vec<u8>> {
        get_bytes_with_limit(format, usize::MAX)
    }

    /// 兜底：读取 shell 文件剪贴板的 `FileContents`。
    /// RDP 图片剪贴板会提供单个临时 PNG 文件的字节（HGLOBAL/CB 格式），
    /// 按图片字节解码；多文件拼接或非图片内容解码失败时忽略并返回 None。
    fn read_file_contents_image() -> Option<RgbaImage> {
        let fmt = register_format("FileContents");
        if fmt == 0 {
            return None;
        }
        let bytes = get_bytes_with_limit(fmt, MAX_SHELL_IMAGE_BYTES)?;
        decode_image_payload(&bytes)
    }

    /// 兜底：读取 `CF_HDROP`（资源管理器复制的图片文件）中的第一个可解码图片。
    fn read_cf_hdrop_image() -> Option<RgbaImage> {
        let paths = collect_hdrop_paths();
        if paths.is_empty() {
            return None;
        }
        load_first_image_file(&paths)
    }

    /// 在剪贴板仍打开时用 DragQueryFileW 取出 CF_HDROP 的文件列表。
    fn collect_hdrop_paths() -> Vec<PathBuf> {
        let mut paths = Vec::new();
        unsafe {
            if IsClipboardFormatAvailable(CF_HDROP).is_err() {
                return paths;
            }
            let Ok(handle) = GetClipboardData(CF_HDROP) else {
                return paths;
            };
            let hdrop = HDROP(handle.0);
            // ifile = 0xFFFFFFFF 时返回文件数量
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            // 防御异常剪贴板：限制枚举数量
            const MAX_HDROP_ENTRIES: u32 = 4096;
            for i in 0..count.min(MAX_HDROP_ENTRIES) {
                let len = DragQueryFileW(hdrop, i, None) as usize;
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u16; len + 1];
                let written = DragQueryFileW(hdrop, i, Some(&mut buf)) as usize;
                if written == 0 {
                    continue;
                }
                buf.truncate(written);
                paths.push(PathBuf::from(OsString::from_wide(&buf)));
            }
        }
        paths
    }

    /// 兜底：读取 CF_BITMAP（HBITMAP）并通过 GetDIBits 转换为 RGBA
    fn read_cf_bitmap() -> Result<RgbaImage, String> {
        unsafe {
            if IsClipboardFormatAvailable(CF_BITMAP).is_err() {
                return Err("剪贴板无位图格式".to_string());
            }
            let handle = GetClipboardData(CF_BITMAP).map_err(|e| format!("读取位图失败: {e}"))?;
            let hbm = HBITMAP(handle.0);

            let hdc_screen = GetDC(None);
            if hdc_screen.is_invalid() {
                return Err("获取屏幕 DC 失败".to_string());
            }
            let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
            if hdc_mem.is_invalid() {
                ReleaseDC(None, hdc_screen);
                return Err("创建兼容 DC 失败".to_string());
            }

            // 通过 GetObject 获取 BITMAP 尺寸
            let mut bmp = windows::Win32::Graphics::Gdi::BITMAP::default();
            let got = windows::Win32::Graphics::Gdi::GetObjectW(
                HGDIOBJ(hbm.0),
                std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAP>() as i32,
                Some(&mut bmp as *mut _ as *mut core::ffi::c_void),
            );
            if got == 0 || bmp.bmWidth <= 0 || bmp.bmHeight <= 0 {
                let _ = DeleteDC(hdc_mem);
                ReleaseDC(None, hdc_screen);
                return Err("无法获取位图尺寸".to_string());
            }
            let w = bmp.bmWidth as usize;
            let h = bmp.bmHeight as usize;

            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // 自上而下
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: (w * h * 4) as u32,
                ..Default::default()
            };
            let mut buf = vec![0u8; w * h * 4];
            let lines = GetDIBits(
                hdc_mem,
                hbm,
                0,
                h as u32,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            let _ = DeleteDC(hdc_mem);
            ReleaseDC(None, hdc_screen);
            if lines == 0 {
                return Err("读取位图像素失败".to_string());
            }
            for px in buf.chunks_exact_mut(4) {
                px.swap(0, 2);
                px[3] = 255;
            }
            RgbaImage::from_raw(w as u32, h as u32, buf)
                .ok_or_else(|| "构造剪贴板位图失败".to_string())
        }
    }

    pub fn write_image_to_clipboard(img: &RgbaImage) -> Result<(), String> {
        let png = encode_png(img)?;
        let dibv5 = encode_dibv5(img);
        let dib = encode_dib(img);

        let _guard = open_with_retry()?;
        unsafe {
            EmptyClipboard().map_err(|e| format!("清空剪贴板失败: {e}"))?;
        }
        let png_fmt = register_png_format();
        if png_fmt != 0 {
            put_bytes(png_fmt, &png)?;
        }
        put_bytes(CF_DIBV5, &dibv5)?;
        put_bytes(CF_DIB, &dib)?;
        // 全部格式写入成功后才记录，失败时保留上一次成功缓存
        remember_copied_image(img);
        Ok(())
    }

    pub fn write_text_to_clipboard(text: &str) -> Result<(), String> {
        let _guard = open_with_retry()?;
        unsafe {
            EmptyClipboard().map_err(|e| format!("清空剪贴板失败: {e}"))?;
        }
        // CF_UNICODETEXT 需要以 UTF-16LE 存储，并包含结尾的空字符。
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes: Vec<u8> = wide.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        put_bytes(CF_UNICODETEXT, &bytes)
    }

    pub fn read_image_from_clipboard() -> Result<RgbaImage, String> {
        let _guard = open_with_retry()?;
        let png_fmt = register_png_format();
        if png_fmt != 0
            && let Some(bytes) = get_bytes(png_fmt)
            && let Ok(decoded) = image::load_from_memory(&bytes)
        {
            return Ok(decoded.to_rgba8());
        }
        if let Some(bytes) = get_bytes(CF_DIBV5)
            && let Ok(img) = decode_dib(&bytes)
        {
            return Ok(img);
        }
        if let Some(bytes) = get_bytes(CF_DIB)
            && let Ok(img) = decode_dib(&bytes)
        {
            return Ok(img);
        }
        if let Ok(img) = read_cf_bitmap() {
            return Ok(img);
        }
        // RDP 会话中 rdpclip.exe 会用 FileGroupDescriptorW + FileContents（临时 PNG 文件）
        // 替换所有原生图像格式；以下为 shell 文件剪贴板兜底。
        if let Some(img) = read_file_contents_image() {
            return Ok(img);
        }
        if let Some(img) = read_cf_hdrop_image() {
            return Ok(img);
        }
        Err(
            "剪贴板中没有可读取的图像（已尝试 PNG / CF_DIBV5 / CF_DIB / CF_BITMAP / FileContents / CF_HDROP）"
                .to_string(),
        )
    }
}

#[cfg(windows)]
pub fn write_image_to_clipboard(img: &RgbaImage) -> Result<(), String> {
    win_impl::write_image_to_clipboard(img)
}

#[cfg(windows)]
pub fn write_text_to_clipboard(text: &str) -> Result<(), String> {
    win_impl::write_text_to_clipboard(text)
}

#[cfg(windows)]
pub fn read_image_from_clipboard() -> Result<RgbaImage, String> {
    win_impl::read_image_from_clipboard()
}

#[cfg(not(windows))]
pub fn write_image_to_clipboard(img: &RgbaImage) -> Result<(), String> {
    use arboard::{Clipboard, ImageData};
    use std::borrow::Cow;
    let mut clipboard = Clipboard::new().map_err(|e| format!("打开系统剪贴板失败: {e}"))?;
    let data = ImageData {
        width: img.width() as usize,
        height: img.height() as usize,
        bytes: Cow::Borrowed(img.as_raw()),
    };
    clipboard
        .set_image(data)
        .map_err(|e| format!("写入剪贴板失败（可能被其他程序占用）: {e}"))?;
    remember_copied_image(img);
    Ok(())
}

#[cfg(not(windows))]
pub fn write_text_to_clipboard(text: &str) -> Result<(), String> {
    use arboard::Clipboard;
    let mut clipboard = Clipboard::new().map_err(|e| format!("打开系统剪贴板失败: {e}"))?;
    clipboard
        .set_text(text.to_owned())
        .map_err(|e| format!("写入剪贴板失败（可能被其他程序占用）: {e}"))
}

#[cfg(not(windows))]
pub fn read_image_from_clipboard() -> Result<RgbaImage, String> {
    use arboard::Clipboard;
    let mut clipboard = Clipboard::new().map_err(|e| format!("打开系统剪贴板失败: {e}"))?;
    let img_data = clipboard
        .get_image()
        .map_err(|e| format!("剪贴板中无有效图像或读取失败: {e}"))?;
    let w = img_data.width as u32;
    let h = img_data.height as u32;
    RgbaImage::from_raw(w, h, img_data.bytes.into_owned())
        .ok_or_else(|| "剪贴板图像缓冲区尺寸异常".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_image(w: u32, h: u32) -> RgbaImage {
        let mut img = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                img.put_pixel(
                    x,
                    y,
                    image::Rgba([
                        (x * 17 + y * 3) as u8,
                        (y * 29 + x * 5) as u8,
                        (x * y * 11) as u8,
                        255,
                    ]),
                );
            }
        }
        img
    }

    #[test]
    fn test_png_roundtrip() {
        let img = sample_image(7, 5);
        let png = encode_png(&img).unwrap();
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(decoded, img);
    }

    #[test]
    fn test_dib_roundtrip() {
        let img = sample_image(7, 5);
        let dib = encode_dib(&img);
        assert_eq!(dib.len(), 40 + 7 * 5 * 4);
        let decoded = decode_dib(&dib).unwrap();
        assert_eq!(decoded, img);
    }

    #[test]
    fn test_dibv5_roundtrip() {
        let img = sample_image(6, 4);
        let dib = encode_dibv5(&img);
        assert_eq!(dib.len(), 124 + 6 * 4 * 4);
        let decoded = decode_dib(&dib).unwrap();
        assert_eq!(decoded, img);
    }

    /// 真实剪贴板往返（需交互桌面会话）：默认忽略，用 `cargo test -- --ignored` 手动验证。
    #[test]
    #[ignore]
    fn live_clipboard_roundtrip() {
        let img = sample_image(8, 6);
        write_image_to_clipboard(&img).expect("写入系统剪贴板失败");
        let back = read_image_from_clipboard().expect("从系统剪贴板读取失败");
        assert_eq!(back.dimensions(), img.dimensions());
        assert_eq!(back, img);
    }

    #[test]
    fn test_decode_24bpp_top_down() {
        // 构造 2x2、24bpp、负高度（自上而下）的 BITMAPINFOHEADER DIB
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&40u32.to_le_bytes());
        bytes.extend_from_slice(&2i32.to_le_bytes());
        bytes.extend_from_slice(&(-2i32).to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&24u16.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
        // 行宽 2*3=6，按 4 字节对齐为 8 字节
        // 第一行：(R=10,G=20,B=30) (R=40,G=50,B=60)
        bytes.extend_from_slice(&[30, 20, 10, 60, 50, 40, 0, 0]);
        // 第二行：(R=70,G=80,B=90) (R=100,G=110,B=120)
        bytes.extend_from_slice(&[90, 80, 70, 120, 110, 100, 0, 0]);
        let img = decode_dib(&bytes).unwrap();
        assert_eq!(img.dimensions(), (2, 2));
        assert_eq!(img.get_pixel(0, 0).0, [10, 20, 30, 255]);
        assert_eq!(img.get_pixel(1, 0).0, [40, 50, 60, 255]);
        assert_eq!(img.get_pixel(0, 1).0, [70, 80, 90, 255]);
        assert_eq!(img.get_pixel(1, 1).0, [100, 110, 120, 255]);
    }

    #[test]
    fn test_decode_image_payload_png() {
        // 模拟 RDP 剪贴板 FileContents：单个临时 PNG 文件的字节
        let img = sample_image(7, 5);
        let png = encode_png(&img).unwrap();
        let decoded = decode_image_payload(&png).expect("PNG 字节应可被解码");
        assert_eq!(decoded, img);

        // GlobalSize 可能包含对齐/尾部填充：末尾附带零字节时仍应可解码
        let mut padded = png.clone();
        padded.extend_from_slice(&[0u8; 64]);
        assert_eq!(
            decode_image_payload(&padded).expect("带尾部填充的 PNG 应可解码"),
            img
        );
    }

    #[test]
    fn test_decode_image_payload_jpeg() {
        use image::ImageEncoder;
        let img = sample_image(9, 5);
        // JPEG 编码器只接受 RGB8，先去掉 alpha 再编码
        let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
        let mut buf = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 95);
        enc.write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .expect("JPEG 编码失败");
        let decoded = decode_image_payload(&buf).expect("JPEG 字节应可被解码");
        assert_eq!(decoded.dimensions(), img.dimensions());
        assert!(decoded.pixels().all(|p| p.0[3] == 255));
    }

    #[test]
    fn test_decode_image_payload_rejects_non_image() {
        assert!(decode_image_payload(&[]).is_none());
        assert!(decode_image_payload(b"hello, world").is_none());

        let img = sample_image(3, 3);
        let png = encode_png(&img).unwrap();

        // 多文件拼接且首个文件不是图片：解码失败，交由 CF_HDROP 等其他兜底继续尝试
        let mut concatenated = b"readme.txt".to_vec();
        concatenated.extend_from_slice(&png);
        assert!(decode_image_payload(&concatenated).is_none());

        // 截断的 PNG（只有签名和部分 IHDR）：解码失败而非 panic
        assert!(decode_image_payload(&png[..12]).is_none());
    }

    #[test]
    fn test_load_first_image_file() {
        let dir = test_temp_dir("hdrop");
        let img = sample_image(5, 4);
        let png = encode_png(&img).unwrap();

        let note = dir.join("note.txt");
        std::fs::write(&note, b"not an image").unwrap();
        let broken = dir.join("broken.png");
        std::fs::write(&broken, b"not a png").unwrap();
        // 扩展名不在允许列表内，即便内容是 PNG 也跳过
        let unknown_ext = dir.join("cover.dat");
        std::fs::write(&unknown_ext, &png).unwrap();
        let good = dir.join("good.png");
        std::fs::write(&good, &png).unwrap();

        // 非图片 / 损坏图片 / 非图片扩展名都被跳过，最终读取 good.png
        let decoded = load_first_image_file(&[
            note.clone(),
            broken.clone(),
            unknown_ext.clone(),
            good.clone(),
        ])
        .expect("应读取到第一个可解码的图片文件");
        assert_eq!(decoded, img);

        // 缺省文件、目录、无候选时返回 None（目录不会被当作图片文件读取）
        assert!(load_first_image_file(&[note, broken, unknown_ext, dir.clone()]).is_none());
        assert!(load_first_image_file(&[]).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_copied_image_cache_helpers() {
        let slot = Mutex::new(None);
        assert!(load_cached_image(&slot).is_none());

        let small = sample_image(4, 3); // 12 像素
        store_cached_image_limited(&slot, &small, 12);
        assert_eq!(load_cached_image(&slot).unwrap(), small);

        // 返回的是克隆，调用方修改不会污染缓存
        let mut copy = load_cached_image(&slot).unwrap();
        copy.put_pixel(0, 0, image::Rgba([1, 2, 3, 4]));
        assert_eq!(load_cached_image(&slot).unwrap(), small);

        // 超过上限：不缓存新图并清空旧值，避免回退到过期图像
        let big = sample_image(5, 3); // 15 像素
        store_cached_image_limited(&slot, &big, 12);
        assert!(load_cached_image(&slot).is_none());

        // 默认上限下普通截图可正常缓存
        store_cached_image(&slot, &small);
        assert_eq!(load_cached_image(&slot).unwrap(), small);

        // 空图不缓存并清空旧值
        store_cached_image(&slot, &RgbaImage::new(0, 0));
        assert!(load_cached_image(&slot).is_none());
    }

    #[test]
    fn test_remember_copied_image_updates_last_copied_image() {
        let img = sample_image(3, 2);
        remember_copied_image(&img);
        assert_eq!(
            last_copied_image().expect("记录成功后应能取到最近复制图像"),
            img
        );

        // 空图（异常输入）会清空缓存，不返回过期图像
        remember_copied_image(&RgbaImage::new(0, 0));
        assert!(last_copied_image().is_none());
    }

    /// 真实剪贴板写入后应更新进程内缓存；默认忽略（会改动系统剪贴板）。
    #[test]
    #[ignore]
    fn live_write_sets_last_copied_image() {
        let img = sample_image(8, 6);
        write_image_to_clipboard(&img).expect("写入系统剪贴板失败");
        assert_eq!(last_copied_image().expect("写入成功后缓存应可用"), img);
    }

    fn test_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "flashcap_clipboard_test_{}_{}",
            std::process::id(),
            tag
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建测试临时目录失败");
        dir
    }
}
