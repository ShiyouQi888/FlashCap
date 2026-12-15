#![allow(dead_code)]
//! 后续版本（v1.1 / v1.2）扩展能力接口预留，与 PRD 架构分层对齐。

use crate::core::annotation::PixelRect;
use image::RgbaImage;

/// v1.1 滚动长截图引擎接口（CAP 模块扩展）
pub trait ScrollingCapture {
    fn start_scroll_session(&mut self, region: PixelRect) -> Result<(), String>;
    fn step_and_capture(&mut self) -> Result<bool, String>;
    fn finish_stitch(&mut self) -> Result<RgbaImage, String>;
}

/// v1.1 本地 OCR 识别接口（RCG 模块）
#[derive(Debug, Clone)]
pub struct OcrLine {
    pub text: String,
    pub confidence: f32,
    pub bounds: PixelRect,
}

pub trait OcrEngine {
    fn recognize(&self, image: &RgbaImage, language: &str) -> Result<Vec<OcrLine>, String>;
}

/// v1.2 屏幕录制接口（REC 模块）
#[derive(Debug, Clone)]
pub struct RecordOptions {
    pub region: PixelRect,
    pub fps: u32,
    pub capture_system_audio: bool,
    pub capture_microphone: bool,
    pub show_cursor: bool,
}

pub trait ScreenRecorder {
    fn start(&mut self, options: RecordOptions) -> Result<(), String>;
    fn pause(&mut self) -> Result<(), String>;
    fn resume(&mut self) -> Result<(), String>;
    fn stop_and_export(&mut self, output_path: &std::path::Path) -> Result<(), String>;
}
