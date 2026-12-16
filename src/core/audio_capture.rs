//! Windows audio input capture for MP4 recordings.
//!
//! System sound uses WASAPI loopback on the default playback device. Microphone audio uses
//! the default capture device. Both are converted to 48 kHz stereo and mixed by the recorder.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const OUTPUT_RATE: u32 = 48_000;
const MAX_BUFFER_FRAMES: usize = OUTPUT_RATE as usize * 3;

#[derive(Debug, Clone, Copy, Default)]
pub struct AudioCaptureOptions {
    pub system_audio: bool,
    pub microphone: bool,
}

#[derive(Default)]
struct AudioQueues {
    system: VecDeque<[f32; 2]>,
    microphone: VecDeque<[f32; 2]>,
}

#[derive(Default)]
struct SharedCapture {
    queues: Mutex<AudioQueues>,
    warning: Mutex<Option<String>>,
}

impl SharedCapture {
    fn set_warning(&self, warning: String) {
        if let Ok(mut current) = self.warning.lock()
            && current.is_none()
        {
            *current = Some(warning);
        }
    }

    fn take_warning(&self) -> Option<String> {
        self.warning.lock().ok()?.take()
    }
}

/// Owns the audio streams so they remain active for the lifetime of a recording.
pub struct AudioCapture {
    shared: Arc<SharedCapture>,
    options: AudioCaptureOptions,
    #[cfg(windows)]
    streams: Vec<cpal::Stream>,
}

impl AudioCapture {
    pub fn start(options: AudioCaptureOptions, paused: Arc<AtomicBool>) -> Self {
        let shared = Arc::new(SharedCapture::default());

        #[cfg(windows)]
        let (streams, active_options) = start_windows_streams(options, paused, Arc::clone(&shared));

        #[cfg(not(windows))]
        let active_options = {
            let _ = paused;
            if options.system_audio || options.microphone {
                shared.set_warning("系统音频和麦克风录制目前仅支持 Windows".to_string());
            }
            AudioCaptureOptions::default()
        };

        Self {
            shared,
            options: active_options,
            #[cfg(windows)]
            streams,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.options.system_audio || self.options.microphone
    }

    /// Pulls available source frames and mixes both sources without blocking the audio callback.
    pub fn take_frames(&self, max_frames: usize) -> Vec<[f32; 2]> {
        if !self.is_enabled() || max_frames == 0 {
            return Vec::new();
        }
        let Ok(mut queues) = self.shared.queues.lock() else {
            return Vec::new();
        };

        let available = match (self.options.system_audio, self.options.microphone) {
            (true, true) => queues.system.len().max(queues.microphone.len()),
            (true, false) => queues.system.len(),
            (false, true) => queues.microphone.len(),
            (false, false) => 0,
        }
        .min(max_frames);
        let mut mixed = Vec::with_capacity(available);
        for _ in 0..available {
            let system = if self.options.system_audio {
                queues.system.pop_front().unwrap_or([0.0, 0.0])
            } else {
                [0.0, 0.0]
            };
            let microphone = if self.options.microphone {
                queues.microphone.pop_front().unwrap_or([0.0, 0.0])
            } else {
                [0.0, 0.0]
            };

            let (left, right) = match (self.options.system_audio, self.options.microphone) {
                (true, true) => (
                    (system[0] + microphone[0]) * 0.5,
                    (system[1] + microphone[1]) * 0.5,
                ),
                (true, false) => (system[0], system[1]),
                (false, true) => (microphone[0], microphone[1]),
                (false, false) => (0.0, 0.0),
            };
            mixed.push([left.clamp(-1.0, 1.0), right.clamp(-1.0, 1.0)]);
        }
        mixed
    }

    /// Paused audio is discarded so its duration does not create a gap in the saved video.
    pub fn clear_buffered_audio(&self) {
        if let Ok(mut queues) = self.shared.queues.lock() {
            queues.system.clear();
            queues.microphone.clear();
        }
    }

    pub fn take_warning(&self) -> Option<String> {
        self.shared.take_warning()
    }

    /// Stops device callbacks before the final buffered frames are muxed.
    pub fn stop(&mut self) {
        #[cfg(windows)]
        self.streams.clear();
    }
}

#[cfg(windows)]
fn start_windows_streams(
    options: AudioCaptureOptions,
    paused: Arc<AtomicBool>,
    shared: Arc<SharedCapture>,
) -> (Vec<cpal::Stream>, AudioCaptureOptions) {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    let host = cpal::default_host();
    let mut streams = Vec::new();
    let mut active_options = AudioCaptureOptions::default();

    if options.system_audio {
        let result = (|| {
            let device = host
                .default_output_device()
                .ok_or_else(|| "找不到默认播放设备".to_string())?;
            let device_config = device
                .default_output_config()
                .map_err(|e| format!("读取默认播放设备格式失败: {e}"))?;
            let stream = build_input_stream(
                &device,
                device_config,
                AudioSource::System,
                Arc::clone(&paused),
                Arc::clone(&shared),
            )
            .map_err(|e| format!("创建采集流失败: {e}"))?;
            stream.play().map_err(|e| format!("启动采集流失败: {e}"))?;
            Ok::<_, String>(stream)
        })();
        match result {
            Ok(stream) => {
                streams.push(stream);
                active_options.system_audio = true;
            }
            Err(error) => {
                shared.set_warning(format!("系统声音采集不可用，仍将继续录制画面: {error}"))
            }
        }
    }

    if options.microphone {
        let result = (|| {
            let device = host
                .default_input_device()
                .ok_or_else(|| "找不到默认麦克风".to_string())?;
            let device_config = device
                .default_input_config()
                .map_err(|e| format!("读取默认麦克风格式失败: {e}"))?;
            let stream = build_input_stream(
                &device,
                device_config,
                AudioSource::Microphone,
                paused,
                Arc::clone(&shared),
            )
            .map_err(|e| format!("创建采集流失败: {e}"))?;
            stream.play().map_err(|e| format!("启动采集流失败: {e}"))?;
            Ok::<_, String>(stream)
        })();
        match result {
            Ok(stream) => {
                streams.push(stream);
                active_options.microphone = true;
            }
            Err(error) => shared.set_warning(format!(
                "麦克风采集不可用，请检查设备和 Windows 隐私权限，仍将继续录制画面: {error}"
            )),
        }
    }

    (streams, active_options)
}

#[cfg(windows)]
#[derive(Clone, Copy)]
enum AudioSource {
    System,
    Microphone,
}

#[cfg(windows)]
fn build_input_stream(
    device: &cpal::Device,
    supported: cpal::SupportedStreamConfig,
    source: AudioSource,
    paused: Arc<AtomicBool>,
    shared: Arc<SharedCapture>,
) -> Result<cpal::Stream, String> {
    use cpal::SampleFormat;

    let channels = supported.channels() as usize;
    let input_rate = supported.sample_rate();
    let stream_config = supported.config();
    macro_rules! create_stream {
        ($sample:ty) => {
            build_typed_stream::<$sample>(
                device,
                stream_config,
                source,
                input_rate,
                channels,
                paused,
                shared,
            )
        };
    }

    match supported.sample_format() {
        SampleFormat::I8 => create_stream!(i8),
        SampleFormat::I16 => create_stream!(i16),
        SampleFormat::I24 => create_stream!(cpal::I24),
        SampleFormat::I32 => create_stream!(i32),
        SampleFormat::I64 => create_stream!(i64),
        SampleFormat::U8 => create_stream!(u8),
        SampleFormat::U16 => create_stream!(u16),
        SampleFormat::U24 => create_stream!(cpal::U24),
        SampleFormat::U32 => create_stream!(u32),
        SampleFormat::U64 => create_stream!(u64),
        SampleFormat::F32 => create_stream!(f32),
        SampleFormat::F64 => create_stream!(f64),
        format => Err(format!("不支持音频采样格式 {format:?}")),
    }
}

#[cfg(windows)]
fn build_typed_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    source: AudioSource,
    input_rate: u32,
    channels: usize,
    paused: Arc<AtomicBool>,
    shared: Arc<SharedCapture>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    use cpal::traits::DeviceTrait;

    if channels == 0 || input_rate == 0 {
        return Err("音频设备提供了无效的采样率或声道数".to_string());
    }
    let callback_shared = Arc::clone(&shared);
    let error_shared = Arc::clone(&shared);
    let mut resample_phase = 0u64;

    device
        .build_input_stream::<T, _, _>(
            config,
            move |data, _info| {
                if paused.load(Ordering::Relaxed) {
                    return;
                }
                let mut converted = Vec::with_capacity(data.len() / channels + 1);
                for frame in data.chunks_exact(channels) {
                    let left: f32 = frame[0].to_sample();
                    let right: f32 = if channels > 1 {
                        frame[1].to_sample()
                    } else {
                        left
                    };
                    resample_phase += OUTPUT_RATE as u64;
                    while resample_phase >= input_rate as u64 {
                        converted.push([left, right]);
                        resample_phase -= input_rate as u64;
                    }
                }
                if converted.is_empty() {
                    return;
                }
                let Ok(mut queues) = callback_shared.queues.lock() else {
                    return;
                };
                let queue = match source {
                    AudioSource::System => &mut queues.system,
                    AudioSource::Microphone => &mut queues.microphone,
                };
                for frame in converted {
                    queue.push_back(frame);
                }
                if queue.len() > MAX_BUFFER_FRAMES {
                    let overflow = queue.len() - MAX_BUFFER_FRAMES;
                    queue.drain(..overflow);
                    callback_shared.set_warning(
                        "音频采集落后，已丢弃少量缓冲音频；录屏画面仍会继续".to_string(),
                    );
                }
            },
            move |error| {
                let source_name = match source {
                    AudioSource::System => "系统声音",
                    AudioSource::Microphone => "麦克风",
                };
                error_shared.set_warning(format!("{source_name}采集设备发生错误: {error}"));
            },
            None,
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_enabled_sources_and_clamps_peaks() {
        let capture = AudioCapture {
            shared: Arc::new(SharedCapture::default()),
            options: AudioCaptureOptions {
                system_audio: true,
                microphone: true,
            },
            #[cfg(windows)]
            streams: Vec::new(),
        };
        {
            let mut queues = capture.shared.queues.lock().unwrap();
            queues.system.extend([[1.0, -1.0], [0.6, 0.2]]);
            queues.microphone.extend([[1.0, -1.0], [0.4, -0.2]]);
        }

        assert_eq!(capture.take_frames(2), vec![[1.0, -1.0], [0.5, 0.0]]);
    }

    #[test]
    fn disabled_source_does_not_affect_mix() {
        let capture = AudioCapture {
            shared: Arc::new(SharedCapture::default()),
            options: AudioCaptureOptions {
                system_audio: false,
                microphone: true,
            },
            #[cfg(windows)]
            streams: Vec::new(),
        };
        capture
            .shared
            .queues
            .lock()
            .unwrap()
            .microphone
            .extend([[0.4, -0.6]]);

        assert_eq!(capture.take_frames(1), vec![[0.4, -0.6]]);
    }
}
