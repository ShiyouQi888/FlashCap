//! 系统剪贴板图像读写（v1.2 优化）
//!
//! 写入（Windows）：同时写入三种格式，最大化跨应用粘贴兼容性：
//! - PNG（注册格式 "PNG"）：保留完整 alpha，现代应用优先读取
//! - CF_DIBV5（BITMAPV5HEADER）：32 位带 alpha，Windows / Office 系
//! - CF_DIB（BITMAPINFOHEADER）：32 位 BI_RGB，兼容只认旧位图格式的老程序
//!
//! 读取（Windows）：依次尝试 PNG → CF_DIBV5 → CF_DIB → CF_BITMAP，
//! 解决仅提供 CF_DIB / CF_BITMAP 的软件（部分截图/聊天/办公工具）无法被粘贴的问题。
//!
//! 非 Windows 平台保留 arboard 实现。

use image::RgbaImage;

// 剪贴板格式常量（与 Win32 定义一致）
const CF_BITMAP: u32 = 2;
const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;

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
    let max = if bits >= 32 { u32::MAX } else { (1u32 << bits) - 1 };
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
        let row = &bytes[pixel_offset + src_y * stride..pixel_offset + src_y * stride + w_usize * bytes_pp];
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

#[cfg(windows)]
mod win_impl {
    use super::*;
    use windows::Win32::Foundation::{HANDLE, HGLOBAL, GlobalFree};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
        GetDC, GetDIBits, HBITMAP, HGDIOBJ, ReleaseDC,
    };
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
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

    fn register_png_format() -> u32 {
        let wide: Vec<u16> = "PNG\0".encode_utf16().collect();
        unsafe { RegisterClipboardFormatW(PCWSTR::from_raw(wide.as_ptr())) }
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

    fn get_bytes(format: u32) -> Option<Vec<u8>> {
        unsafe {
            if IsClipboardFormatAvailable(format).is_err() {
                return None;
            }
            let handle = GetClipboardData(format).ok()?;
            let hglobal = HGLOBAL(handle.0);
            let size = GlobalSize(hglobal);
            if size == 0 {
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
        Ok(())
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
        read_cf_bitmap()
    }
}

#[cfg(windows)]
pub fn write_image_to_clipboard(img: &RgbaImage) -> Result<(), String> {
    win_impl::write_image_to_clipboard(img)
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
    Ok(())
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
}
