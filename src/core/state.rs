use crate::core::annotation::{AnnotationStore, AnnotationTool, PixelPoint, PixelRect, RgbaColor};
use crate::core::config::WatermarkConfig;
use crate::platform::capture::{MonitorInfo, WindowRectInfo};
use image::RgbaImage;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    RegionOrWindow,
    FullScreen,
    WindowOnly,
}

#[derive(Debug, Clone)]
pub struct ToolStyle {
    pub color: RgbaColor,
    pub stroke_width: f32,
    pub fill_enabled: bool,
    pub corner_radius: f32,
    pub font_size: f32,
    pub mosaic_block_size: u32,
    pub mosaic_rect_mode: bool,
}

impl Default for ToolStyle {
    fn default() -> Self {
        Self {
            color: RgbaColor::RED,
            stroke_width: 3.0,
            fill_enabled: false,
            corner_radius: 4.0,
            font_size: 20.0,
            mosaic_block_size: 12,
            mosaic_rect_mode: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextDraft {
    pub pos: PixelPoint,
    pub text: String,
    pub editing_existing_id: Option<u64>,
    pub request_focus: bool,
}

/// 固定尺寸录制预设的鼠标定位模式；鼠标可在所有显示器间移动。
#[derive(Debug, Clone, Copy)]
pub struct RecordPresetPlacement {
    pub width: u32,
    pub height: u32,
}

pub struct CaptureSession {
    pub mode: CaptureMode,
    /// 虚拟桌面物理坐标起点与总尺寸
    pub virtual_rect: PixelRect,
    #[allow(dead_code)]
    pub monitors: Vec<MonitorInfo>,
    /// 窗口矩形（已转换为图像局部物理像素坐标系，即减去 virtual_rect.x/y）
    pub windows: Vec<WindowRectInfo>,
    pub base_image: Arc<RgbaImage>,
    /// 选区（图像局部物理像素坐标）
    pub selection: Option<PixelRect>,
    pub selection_confirmed: bool,
    pub window_detect_enabled: bool,
    pub hovered_window: Option<usize>,
    pub active_tool: AnnotationTool,
    pub tool_style: ToolStyle,
    pub annotations: AnnotationStore,
    pub text_draft: Option<TextDraft>,
    pub watermark: WatermarkConfig,
    pub toast: Option<(String, Instant)>,
    pub has_elevated_window_warning: bool,
    /// v1.2 录制范围选择模式：覆盖层仅用于单击窗口 / 拖动框选录制区域，确认后直接开始录制，
    /// 不进入截图标注工具栏。
    pub record_select: bool,
    /// 固定尺寸录制预设：先显示跟随鼠标的选区预览，单击确认后开始倒计时。
    pub record_preset: Option<RecordPresetPlacement>,
}

impl CaptureSession {
    pub fn image_bounds(&self) -> PixelRect {
        PixelRect::new(
            0.0,
            0.0,
            self.base_image.width() as f32,
            self.base_image.height() as f32,
        )
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    pub fn active_toast(&self) -> Option<&str> {
        if let Some((msg, ts)) = &self.toast
            && ts.elapsed().as_secs_f32() < 2.8
        {
            return Some(msg.as_str());
        }
        None
    }
}

#[derive(Debug, Clone)]
pub enum AppCommand {
    TriggerCapture(CaptureMode),
    /// 打开屏幕录制选项，选择范围或尺寸后开始
    StartRecording,
    /// 打开录制范围与参数面板
    OpenRecordSetup,
    PinFromClipboard,
    /// 从剪贴板粘贴图像并进入标注编辑器
    PasteToEditor,
    ToggleDock,
    OpenSettings,
    /// 打开设置中心「文件管理」页
    OpenFiles,
    /// 以管理员身份重启本程序（UAC）；由设置中心「运行权限」触发
    RelaunchElevated,
    /// 文件管理中的图像操作：进入标注编辑 / 贴图 / OCR
    EditImage(RgbaImage),
    PinImage(RgbaImage),
    RunOcrOnImage(RgbaImage),
    ReloadHotkeys,
    DisablePinClickThrough,
    Quit,
}
