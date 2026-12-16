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
            Self::Webp => "WebP (无损压缩)",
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
            region_capture: "F1".to_string(),
            fullscreen_capture: "F4".to_string(),
            window_capture: "F5".to_string(),
            pin_clipboard: "F3".to_string(),
            screen_record: "F2".to_string(),
        }
    }
}

impl HotkeyConfig {
    /// 逐槽位把「旧版默认快捷键」迁移为新的 F1–F5 默认值。
    ///
    /// 仅当当前值（去除首尾空白后）**恰好等于旧默认值**时才替换：
    /// - 用户自定义的组合键保持不变；
    /// - 空值（表示停用该快捷键）保持不变；
    /// - 已经是新默认值或迁移过之后再次调用不会产生任何改动（幂等）。
    ///
    /// 返回 `true` 表示至少有一个槽位被迁移。
    pub fn migrate_legacy_defaults(&mut self) -> bool {
        // (槽位, 旧默认值, 新默认值)
        let slots: [(&mut String, &str, &str); 5] = [
            (&mut self.region_capture, "Alt+A", "F1"),
            (&mut self.fullscreen_capture, "PrintScreen", "F4"),
            (&mut self.window_capture, "Alt+W", "F5"),
            (&mut self.pin_clipboard, "F3", "F3"),
            (&mut self.screen_record, "Alt+Shift+R", "F2"),
        ];
        let mut changed = false;
        for (slot, legacy, new_default) in slots {
            if slot.trim() == legacy && slot.as_str() != new_default {
                *slot = new_default.to_string();
                changed = true;
            }
        }
        changed
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordConfig {
    pub fps: u32,
    pub format: RecordFormat,
    pub max_duration_secs: u32,
    pub gif_max_duration_secs: u32,
    /// MP4 录制时采集默认播放设备的系统声音。
    pub capture_system_audio: bool,
    /// MP4 录制时采集默认麦克风输入。
    pub capture_microphone: bool,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            fps: 15,
            format: RecordFormat::Mp4,
            max_duration_secs: 300,
            gif_max_duration_secs: 30,
            capture_system_audio: true,
            capture_microphone: false,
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
    /// 应用界面主题。
    pub theme: ThemeMode,
    /// 设置中心侧边栏是否折叠（折叠后仅显示居中图标）。
    pub settings_sidebar_collapsed: bool,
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
            theme: ThemeMode::Light,
            settings_sidebar_collapsed: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Dark,
    #[default]
    Light,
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

    /// 录屏文件索引与回收站目录（原始录屏仍保存在「默认保存目录」中）。
    pub fn recordings_dir() -> PathBuf {
        if let Some(proj) = ProjectDirs::from("com", "flashcap", "FlashCap") {
            proj.data_local_dir().join("recordings")
        } else {
            PathBuf::from("flashcap_recordings")
        }
    }

    pub fn load() -> Self {
        let path = Self::config_file_path();
        match fs::read_to_string(&path) {
            Ok(content) => {
                let (cfg, migrated) = Self::parse_and_migrate(&content);
                if migrated {
                    match cfg.save() {
                        Ok(()) => tracing::info!("已把旧版默认快捷键迁移为 F1–F5 并写入配置"),
                        Err(e) => tracing::warn!("迁移旧版默认快捷键后保存配置失败: {e}"),
                    }
                }
                cfg
            }
            Err(_) => {
                let cfg = Self::default();
                let _ = cfg.save();
                cfg
            }
        }
    }

    /// 解析配置文本并迁移旧版默认快捷键；返回配置与是否发生迁移。
    /// 解析失败时回退到默认配置（与旧行为一致，不触发迁移）。
    fn parse_and_migrate(content: &str) -> (Self, bool) {
        let mut cfg = toml::from_str::<AppConfig>(content).unwrap_or_default();
        let migrated = cfg.hotkeys.migrate_legacy_defaults();
        (cfg, migrated)
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_file_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
        }
        let content = toml::to_string_pretty(self).map_err(|e| format!("序列化配置失败: {e}"))?;
        fs::write(&path, content).map_err(|e| format!("写入配置文件失败: {e}"))?;
        Ok(())
    }

    pub fn generate_save_path(&self, format: Option<ImageFormatConfig>) -> PathBuf {
        let fmt = format.unwrap_or(self.save.default_format);
        self.generate_output_path(fmt.extension())
    }

    /// 生成录制等非图片文件的输出路径，并按实际扩展名避开已有文件。
    pub fn generate_output_path(&self, extension: &str) -> PathBuf {
        let now = Local::now();
        let date_str = now.format("%Y%m%d").to_string();
        let time_str = now.format("%H%M%S").to_string();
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
        let extension = extension.trim_start_matches('.');
        let candidate = dir.join(format!("{safe_name}.{extension}"));
        if !candidate.exists() {
            return candidate;
        }

        // 多次保存落在同一秒时只对冲突项追加序号，避免让常规预览和文件名带毫秒噪声。
        for sequence in 2_u32.. {
            let candidate = dir.join(format!("{safe_name}_{sequence:02}.{extension}"));
            if !candidate.exists() {
                return candidate;
            }
        }

        unreachable!("u32 文件名冲突序号耗尽")
    }

    /// 设置页使用固定时刻生成命名示例，避免毫秒时间戳随界面刷新跳动。
    pub fn generate_save_preview_path(&self, format: Option<ImageFormatConfig>) -> PathBuf {
        let fmt = format.unwrap_or(self.save.default_format);
        let date_str = Local::now().format("%Y%m%d").to_string();
        self.render_save_path(fmt.extension(), &date_str, "120000")
    }

    fn render_save_path(&self, extension: &str, date: &str, time: &str) -> PathBuf {
        let raw_name = self
            .save
            .filename_template
            .replace("{date}", date)
            .replace("{time}", time);
        let safe_name = sanitize_filename(&raw_name);
        let dir = if self.save.default_dir.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            self.save.default_dir.clone()
        };
        dir.join(format!("{safe_name}.{}", extension.trim_start_matches('.')))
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

    fn legacy_hotkeys() -> HotkeyConfig {
        HotkeyConfig {
            region_capture: "Alt+A".to_string(),
            fullscreen_capture: "PrintScreen".to_string(),
            window_capture: "Alt+W".to_string(),
            pin_clipboard: "F3".to_string(),
            screen_record: "Alt+Shift+R".to_string(),
        }
    }

    #[test]
    fn hotkey_defaults_use_function_keys() {
        let cfg = HotkeyConfig::default();
        assert_eq!(cfg.region_capture, "F1");
        assert_eq!(cfg.screen_record, "F2");
        assert_eq!(cfg.pin_clipboard, "F3");
        assert_eq!(cfg.fullscreen_capture, "F4");
        assert_eq!(cfg.window_capture, "F5");
    }

    #[test]
    fn legacy_defaults_are_migrated_to_function_keys() {
        let mut cfg = legacy_hotkeys();
        assert!(cfg.migrate_legacy_defaults());
        assert_eq!(cfg, HotkeyConfig::default());
        assert_eq!(cfg.region_capture, "F1");
        assert_eq!(cfg.fullscreen_capture, "F4");
        assert_eq!(cfg.window_capture, "F5");
        assert_eq!(cfg.pin_clipboard, "F3");
        assert_eq!(cfg.screen_record, "F2");
    }

    #[test]
    fn migration_is_idempotent() {
        let mut cfg = legacy_hotkeys();
        assert!(cfg.migrate_legacy_defaults());
        assert!(!cfg.migrate_legacy_defaults());
        assert_eq!(cfg, HotkeyConfig::default());
    }

    #[test]
    fn new_defaults_are_not_changed_by_migration() {
        let original = HotkeyConfig::default();
        let mut cfg = original.clone();
        assert!(!cfg.migrate_legacy_defaults());
        assert_eq!(cfg, original);
    }

    #[test]
    fn custom_hotkeys_are_preserved() {
        let custom = HotkeyConfig {
            region_capture: "Ctrl+Alt+F9".to_string(),
            fullscreen_capture: "Ctrl+Shift+S".to_string(),
            window_capture: "Alt+Q".to_string(),
            pin_clipboard: "Ctrl+Shift+P".to_string(),
            screen_record: "Ctrl+Shift+R".to_string(),
        };
        let mut cfg = custom.clone();
        assert!(!cfg.migrate_legacy_defaults());
        assert_eq!(cfg, custom);
    }

    #[test]
    fn empty_hotkeys_are_preserved() {
        let empty = HotkeyConfig {
            region_capture: String::new(),
            fullscreen_capture: "  ".to_string(),
            window_capture: String::new(),
            pin_clipboard: "   ".to_string(),
            screen_record: String::new(),
        };
        let mut cfg = empty.clone();
        assert!(!cfg.migrate_legacy_defaults());
        assert_eq!(cfg, empty);
        assert!(cfg.region_capture.is_empty());
        assert_eq!(cfg.fullscreen_capture, "  ");
    }

    #[test]
    fn migration_matches_legacy_values_after_trim() {
        let mut cfg = HotkeyConfig {
            region_capture: "  Alt+A  ".to_string(),
            fullscreen_capture: " PrintScreen".to_string(),
            window_capture: "Alt+W\n".to_string(),
            pin_clipboard: " F3 ".to_string(),
            screen_record: "\tAlt+Shift+R ".to_string(),
        };
        assert!(cfg.migrate_legacy_defaults());
        assert_eq!(cfg, HotkeyConfig::default());
    }

    #[test]
    fn migration_only_touches_matching_slots() {
        let mut cfg = HotkeyConfig {
            region_capture: "Alt+A".to_string(),
            fullscreen_capture: "F6".to_string(),
            window_capture: "Alt+W".to_string(),
            pin_clipboard: "F7".to_string(),
            screen_record: String::new(),
        };
        assert!(cfg.migrate_legacy_defaults());
        assert_eq!(cfg.region_capture, "F1");
        assert_eq!(cfg.fullscreen_capture, "F6");
        assert_eq!(cfg.window_capture, "F5");
        assert_eq!(cfg.pin_clipboard, "F7");
        assert_eq!(cfg.screen_record, "");
        // 第二次调用不应再改动自定义/空槽位。
        assert!(!cfg.migrate_legacy_defaults());
        assert_eq!(cfg.fullscreen_capture, "F6");
        assert_eq!(cfg.screen_record, "");
    }

    #[test]
    fn parse_and_migrate_migrates_legacy_toml() {
        let content = r#"
[hotkeys]
region_capture = "Alt+A"
fullscreen_capture = "PrintScreen"
window_capture = "Alt+W"
pin_clipboard = "F3"
screen_record = "Alt+Shift+R"
"#;
        let (cfg, migrated) = AppConfig::parse_and_migrate(content);
        assert!(migrated);
        assert_eq!(cfg.hotkeys, HotkeyConfig::default());
        assert_eq!(cfg.hotkeys.region_capture, "F1");
        assert_eq!(cfg.hotkeys.screen_record, "F2");
    }

    #[test]
    fn parse_and_migrate_keeps_custom_toml() {
        let content = r#"
[hotkeys]
region_capture = "Ctrl+Shift+1"
fullscreen_capture = "Ctrl+Shift+2"
window_capture = "Ctrl+Shift+3"
pin_clipboard = "Ctrl+Shift+4"
screen_record = "Ctrl+Shift+5"
"#;
        let (cfg, migrated) = AppConfig::parse_and_migrate(content);
        assert!(!migrated);
        assert_eq!(cfg.hotkeys.region_capture, "Ctrl+Shift+1");
        assert_eq!(cfg.hotkeys.screen_record, "Ctrl+Shift+5");

        // 缺省字段使用新默认，不应被迁移逻辑再次改动。
        let (cfg, migrated) =
            AppConfig::parse_and_migrate("[hotkeys]\nregion_capture = \"Alt+A\"\n");
        assert!(migrated);
        assert_eq!(cfg.hotkeys.region_capture, "F1");
        assert_eq!(cfg.hotkeys.fullscreen_capture, "F4");
        assert_eq!(cfg.hotkeys.window_capture, "F5");
        assert_eq!(cfg.hotkeys.pin_clipboard, "F3");
        assert_eq!(cfg.hotkeys.screen_record, "F2");
    }

    #[test]
    fn legacy_record_config_uses_audio_defaults() {
        let (cfg, migrated) = AppConfig::parse_and_migrate(
            "[record]\nfps = 15\nformat = \"mp4\"\nmax_duration_secs = 300\ngif_max_duration_secs = 30\n",
        );
        assert!(!migrated);
        assert!(cfg.record.capture_system_audio);
        assert!(!cfg.record.capture_microphone);
    }

    #[test]
    fn parse_and_migrate_falls_back_to_defaults_on_invalid_toml() {
        let (cfg, migrated) = AppConfig::parse_and_migrate("not valid toml = [");
        assert!(!migrated);
        assert_eq!(cfg.hotkeys, HotkeyConfig::default());
    }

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
