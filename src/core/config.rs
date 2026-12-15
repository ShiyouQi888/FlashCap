use chrono::Local;
use directories::{ProjectDirs, UserDirs};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormatConfig {
    Png,
    Jpg,
    Webp,
}

impl ImageFormatConfig {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpg => "jpg",
            Self::Webp => "webp",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Png => "PNG (无损透明)",
            Self::Jpg => "JPG (体积小)",
            Self::Webp => "WebP (现代高压缩)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordFormat {
    Mp4,
    Gif,
}

impl RecordFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Gif => "gif",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4 视频 (H.264)",
            Self::Gif => "GIF 动图",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub region_capture: String,
    pub fullscreen_capture: String,
    pub window_capture: String,
    pub pin_clipboard: String,
    pub screen_record: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            region_capture: "Alt+A".to_string(),
            fullscreen_capture: "PrintScreen".to_string(),
            window_capture: "Alt+W".to_string(),
            pin_clipboard: "F3".to_string(),
            screen_record: "Alt+Shift+R".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordConfig {
    pub fps: u32,
    pub format: RecordFormat,
    pub max_duration_secs: u32,
    pub gif_max_duration_secs: u32,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            fps: 15,
            format: RecordFormat::Mp4,
            max_duration_secs: 300,
            gif_max_duration_secs: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureConfig {
    pub include_window_shadow: bool,
    pub hide_dock_before_capture: bool,
    pub hide_pins_before_capture: bool,
    pub fullscreen_all_monitors: bool,
    pub copy_on_enter: bool,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            include_window_shadow: false,
            hide_dock_before_capture: true,
            hide_pins_before_capture: false,
            fullscreen_all_monitors: false,
            copy_on_enter: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveConfig {
    pub default_dir: PathBuf,
    pub filename_template: String,
    pub default_format: ImageFormatConfig,
    pub jpg_quality: u8,
}

impl Default for SaveConfig {
    fn default() -> Self {
        let default_dir = UserDirs::new()
            .and_then(|u| u.picture_dir().map(|p| p.join("FlashCap")))
            .unwrap_or_else(|| PathBuf::from("FlashCapCaptures"));
        Self {
            default_dir,
            filename_template: "FlashCap_{date}_{time}".to_string(),
            default_format: ImageFormatConfig::Png,
            jpg_quality: 92,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub show_dock_on_startup: bool,
    pub dock_collapsed: bool,
    pub dock_pos: Option<[f32; 2]>,
    pub dock_opacity: f32,
    pub dock_always_on_top: bool,
    pub language: String,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            show_dock_on_startup: true,
            dock_collapsed: false,
            dock_pos: None,
            dock_opacity: 0.95,
            dock_always_on_top: true,
            language: "zh-CN".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatermarkPosition {
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
    Tiled,
}

impl WatermarkPosition {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::BottomRight => "右下角",
            Self::BottomLeft => "左下角",
            Self::TopRight => "右上角",
            Self::TopLeft => "左上角",
            Self::Tiled => "全图平铺",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WatermarkConfig {
    pub enabled: bool,
    pub text: String,
    pub image_path: Option<PathBuf>,
    pub use_image: bool,
    pub position: WatermarkPosition,
    pub opacity: f32,
    pub font_size: f32,
    pub angle_deg: f32,
    pub tile_spacing: f32,
    pub color: [u8; 3],
}

impl Default for WatermarkConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            text: "FlashCap · {date}".to_string(),
            image_path: None,
            use_image: false,
            position: WatermarkPosition::BottomRight,
            opacity: 0.30,
            font_size: 20.0,
            angle_deg: -24.0,
            tile_spacing: 170.0,
            color: [255, 255, 255],
        }
    }
}

impl WatermarkConfig {
    pub fn resolved_text(&self) -> String {
        let now = Local::now();
        self.text
            .replace("{date}", &now.format("%Y-%m-%d").to_string())
            .replace("{time}", &now.format("%H:%M").to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryConfig {
    pub enabled: bool,
    pub max_items: usize,
    pub retention_days: u32,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_items: 100,
            retention_days: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OcrConfig {
    pub preferred_language: String,
}

impl Default for OcrConfig {
    fn default() -> Self {
        Self {
            preferred_language: "auto".to_string(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub hotkeys: HotkeyConfig,
    pub capture: CaptureConfig,
    pub save: SaveConfig,
    pub ui: UiConfig,
    pub watermark: WatermarkConfig,
    pub history: HistoryConfig,
    pub ocr: OcrConfig,
    pub record: RecordConfig,
}

impl AppConfig {
    pub fn config_file_path() -> PathBuf {
        if let Some(proj) = ProjectDirs::from("com", "flashcap", "FlashCap") {
            proj.config_dir().join("config.toml")
        } else {
            PathBuf::from("flashcap_config.toml")
        }
    }

    pub fn crash_recovery_dir() -> PathBuf {
        if let Some(proj) = ProjectDirs::from("com", "flashcap", "FlashCap") {
            proj.data_local_dir().join("recovery")
        } else {
            PathBuf::from("flashcap_recovery")
        }
    }

    pub fn history_dir() -> PathBuf {
        if let Some(proj) = ProjectDirs::from("com", "flashcap", "FlashCap") {
            proj.data_local_dir().join("history")
        } else {
            PathBuf::from("flashcap_history")
        }
    }

    pub fn load() -> Self {
        let path = Self::config_file_path();
        match fs::read_to_string(&path) {
            Ok(content) => toml::from_str::<AppConfig>(&content).unwrap_or_default(),
            Err(_) => {
                let cfg = Self::default();
                let _ = cfg.save();
                cfg
            }
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_file_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
        }
        let content =
            toml::to_string_pretty(self).map_err(|e| format!("序列化配置失败: {e}"))?;
        fs::write(&path, content).map_err(|e| format!("写入配置文件失败: {e}"))?;
        Ok(())
    }

    pub fn generate_save_path(&self, format: Option<ImageFormatConfig>) -> PathBuf {
        let fmt = format.unwrap_or(self.save.default_format);
        let now = Local::now();
        let date_str = now.format("%Y%m%d").to_string();
        let time_str = now.format("%H%M%S_%3f").to_string();
        let raw_name = self
            .save
            .filename_template
            .replace("{date}", &date_str)
            .replace("{time}", &time_str);
        let safe_name = sanitize_filename(&raw_name);
        let mut dir = self.save.default_dir.clone();
        if dir.as_os_str().is_empty() {
            dir = PathBuf::from(".");
        }
        dir.join(format!("{safe_name}.{}", fmt.extension()))
    }
}

fn sanitize_filename(name: &str) -> String {
    let sanitized: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect();
    if sanitized.trim().is_empty() {
        "FlashCap".to_string()
    } else {
        sanitized
    }
}

pub fn ensure_parent_dir(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("创建保存目录失败: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_generate_save_path_replaces_placeholders() {
        let mut cfg = AppConfig::default();
        cfg.save.default_dir = PathBuf::from("E:/Shots");
        cfg.save.filename_template = "Shot_{date}_{time}".to_string();
        let p = cfg.generate_save_path(Some(ImageFormatConfig::Webp));
        let name = p.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("Shot_"));
        assert!(name.ends_with(".webp"));
    }
}
