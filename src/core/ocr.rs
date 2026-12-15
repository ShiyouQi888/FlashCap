use crate::core::annotation::PixelRect;
use image::{RgbaImage, imageops::FilterType};

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct OcrWordBox {
    pub text: String,
    pub bounds: PixelRect,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct OcrLineResult {
    pub text: String,
    pub bounds: PixelRect,
    pub words: Vec<OcrWordBox>,
}

#[derive(Debug, Clone)]
pub struct OcrOutput {
    pub full_text: String,
    pub lines: Vec<OcrLineResult>,
    pub language_tag: String,
}

#[cfg(windows)]
pub fn available_ocr_languages() -> Vec<(String, String)> {
    use windows::Media::Ocr::OcrEngine;
    let mut out = vec![("auto".to_string(), "自动（系统语言）".to_string())];
    if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages()
        && let Ok(size) = langs.Size()
    {
        for i in 0..size {
            if let Ok(lang) = langs.GetAt(i) {
                let tag = lang
                    .LanguageTag()
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_default();
                let name = lang
                    .DisplayName()
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_else(|_| tag.clone());
                if !tag.is_empty() {
                    out.push((tag, name));
                }
            }
        }
    }
    out
}

#[cfg(not(windows))]
pub fn available_ocr_languages() -> Vec<(String, String)> {
    vec![("auto".to_string(), "自动".to_string())]
}

#[cfg(windows)]
pub fn recognize_image_local(img: &RgbaImage, language_pref: &str) -> Result<OcrOutput, String> {
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    use windows::core::HSTRING;

    if img.width() == 0 || img.height() == 0 {
        return Err("待识别图像为空".to_string());
    }

    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600).max(512);

    // 对过小图像适度放大、对超限图像等比缩放，并在返回坐标时还原比例
    let mut scale_to_orig = 1.0_f32;
    let prepared: std::borrow::Cow<'_, RgbaImage> =
        if img.width() > max_dim || img.height() > max_dim {
            let ratio = (max_dim as f32 / img.width() as f32)
                .min(max_dim as f32 / img.height() as f32);
            let nw = ((img.width() as f32 * ratio).round() as u32).max(1);
            let nh = ((img.height() as f32 * ratio).round() as u32).max(1);
            scale_to_orig = img.width() as f32 / nw as f32;
            std::borrow::Cow::Owned(image::imageops::resize(img, nw, nh, FilterType::Triangle))
        } else if img.width() < 40 || img.height() < 40 {
            let factor = 2u32;
            scale_to_orig = 1.0 / factor as f32;
            std::borrow::Cow::Owned(image::imageops::resize(
                img,
                img.width() * factor,
                img.height() * factor,
                FilterType::CatmullRom,
            ))
        } else {
            std::borrow::Cow::Borrowed(img)
        };

    let engine = if language_pref.is_empty() || language_pref == "auto" {
        OcrEngine::TryCreateFromUserProfileLanguages().map_err(|e| {
            format!("初始化本地 OCR 引擎失败（请确认 Windows 已安装语言包）: {e}")
        })?
    } else {
        let h_tag = HSTRING::from(language_pref);
        let lang = Language::CreateLanguage(&h_tag)
            .map_err(|e| format!("无效语言标识「{language_pref}」: {e}"))?;
        if !OcrEngine::IsLanguageSupported(&lang).unwrap_or(false) {
            return Err(format!(
                "当前系统未安装「{language_pref}」离线 OCR 语言包，请在 Windows 设置中安装或切换为自动"
            ));
        }
        OcrEngine::TryCreateFromLanguage(&lang)
            .map_err(|e| format!("按语言初始化 OCR 失败: {e}"))?
    };

    let lang_tag = engine
        .RecognizerLanguage()
        .and_then(|l| l.LanguageTag())
        .map(|s| s.to_string_lossy())
        .unwrap_or_else(|_| language_pref.to_string());

    let writer = DataWriter::new().map_err(|e| format!("创建 WinRT 缓冲区失败: {e}"))?;
    writer
        .WriteBytes(prepared.as_raw())
        .map_err(|e| format!("写入图像字节失败: {e}"))?;
    let ibuf = writer
        .DetachBuffer()
        .map_err(|e| format!("分离图像缓冲失败: {e}"))?;

    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &ibuf,
        BitmapPixelFormat::Rgba8,
        prepared.width() as i32,
        prepared.height() as i32,
        BitmapAlphaMode::Straight,
    )
    .map_err(|e| format!("构建 SoftwareBitmap 失败: {e}"))?;

    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("启动本地 OCR 失败: {e}"))?
        .join()
        .map_err(|e| format!("本地 OCR 推理失败: {e}"))?;

    let lines_view = result
        .Lines()
        .map_err(|e| format!("读取 OCR 结果行失败: {e}"))?;
    let line_count = lines_view.Size().unwrap_or(0);
    let mut lines = Vec::with_capacity(line_count as usize);
    let mut full_lines = Vec::with_capacity(line_count as usize);

    for i in 0..line_count {
        let Ok(line) = lines_view.GetAt(i) else {
            continue;
        };
        let line_text = line
            .Text()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        let mut words = Vec::new();
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;

        if let Ok(words_view) = line.Words() {
            let wc = words_view.Size().unwrap_or(0);
            for j in 0..wc {
                if let Ok(w) = words_view.GetAt(j) {
                    let wt = w.Text().map(|s| s.to_string_lossy()).unwrap_or_default();
                    if let Ok(r) = w.BoundingRect() {
                        let rect = PixelRect::new(
                            r.X * scale_to_orig,
                            r.Y * scale_to_orig,
                            r.Width * scale_to_orig,
                            r.Height * scale_to_orig,
                        );
                        min_x = min_x.min(rect.x);
                        min_y = min_y.min(rect.y);
                        max_x = max_x.max(rect.right());
                        max_y = max_y.max(rect.bottom());
                        words.push(OcrWordBox {
                            text: wt,
                            bounds: rect,
                        });
                    }
                }
            }
        }

        let line_bounds = if min_x < max_x && min_y < max_y {
            PixelRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
        } else {
            PixelRect::new(0.0, 0.0, 0.0, 0.0)
        };

        if !line_text.trim().is_empty() {
            full_lines.push(line_text.clone());
            lines.push(OcrLineResult {
                text: line_text,
                bounds: line_bounds,
                words,
            });
        }
    }

    Ok(OcrOutput {
        full_text: full_lines.join("\n"),
        lines,
        language_tag: lang_tag,
    })
}

#[cfg(not(windows))]
pub fn recognize_image_local(_img: &RgbaImage, _language_pref: &str) -> Result<OcrOutput, String> {
    Err("当前平台暂未启用离线 OCR 引擎".to_string())
}
