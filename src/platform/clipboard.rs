use arboard::{Clipboard, ImageData};
use image::RgbaImage;
use std::borrow::Cow;

pub fn write_image_to_clipboard(img: &RgbaImage) -> Result<(), String> {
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

pub fn read_image_from_clipboard() -> Result<RgbaImage, String> {
    let mut clipboard = Clipboard::new().map_err(|e| format!("打开系统剪贴板失败: {e}"))?;
    let img_data = clipboard
        .get_image()
        .map_err(|e| format!("剪贴板中无有效图像或读取失败: {e}"))?;
    let w = img_data.width as u32;
    let h = img_data.height as u32;
    RgbaImage::from_raw(w, h, img_data.bytes.into_owned())
        .ok_or_else(|| "剪贴板图像缓冲区尺寸异常".to_string())
}
