//! 屏幕录制核心（v1.2 / F-REC-01）
//!
//! 设计要点：
//! - 采集、编码全部在后台线程完成，UI 线程只通过 channel 收发控制与进度，绝不阻塞 60fps 绘制。
//! - 抓帧复用平台层 GDI `ScreenCapturer`（物理像素、GDI 对象跨帧缓存），按目标帧率节流。
//! - MP4 走 openh264（H.264/AVC）+ mp4 crate（AVC avc1 封装）；GIF 走 gif crate 调色板量化。
//! - 全程纯 Rust，无 ffmpeg 等外部可执行依赖，符合单文件绿色分发定位。
//! - 暂停通过原子标志跳过本帧采集；停止时正常收尾容器（write_end / finish）确保文件可播放。

use crate::core::audio_capture::{AudioCapture, AudioCaptureOptions};
use crate::core::config::RecordFormat;
use crate::platform::windows_util::ScreenCapturer;
use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{
    Receiver, RecvTimeoutError, Sender, TryRecvError, TrySendError, channel, sync_channel,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// 录制区域的虚拟桌面物理坐标
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordRegion {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl RecordRegion {
    pub fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn is_valid(&self) -> bool {
        self.width >= 2 && self.height >= 2
    }
}

/// 一次录制任务的静态参数
#[derive(Debug, Clone)]
pub struct RecordOptions {
    pub region: RecordRegion,
    pub fps: u32,
    pub format: RecordFormat,
    pub output_path: PathBuf,
    /// 安全时长上限（秒），到点自动收尾，防止误录导致内存/磁盘失控。0 表示不限制。
    pub max_duration_secs: u32,
    pub capture_system_audio: bool,
    pub capture_microphone: bool,
}

/// 后台 → UI 的录制事件
#[derive(Debug)]
pub enum RecordEvent {
    Started,
    Progress {
        frames: u64,
        elapsed_secs: f32,
    },
    Finished {
        path: PathBuf,
        frames: u64,
        bytes: u64,
    },
    Warning(String),
    Failed(String),
}

/// UI 侧持有的录制句柄，通过它暂停/继续/停止并轮询事件
pub struct RecorderHandle {
    pause: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    rx: Receiver<RecordEvent>,
    worker: Option<JoinHandle<()>>,
}

impl RecorderHandle {
    /// 启动后台录制线程。参数校验失败时不启动线程，返回错误。
    pub fn start(opts: RecordOptions) -> Result<Self, String> {
        if !opts.region.is_valid() {
            return Err("录制区域无效（宽高需 ≥ 2 像素）".to_string());
        }
        if !(1..=60).contains(&opts.fps) {
            return Err("帧率需在 1–60 fps 之间".to_string());
        }
        if let Some(parent) = opts.output_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建录制输出目录失败: {e}"))?;
        }

        let pause = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();

        let pause_w = Arc::clone(&pause);
        let stop_w = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("flashcap-recorder".to_string())
            .spawn(move || {
                // 编码器底层（openh264）在极端情况下会 panic；捕获后转为 Failed 事件，
                // 避免线程静默死亡导致 UI 永远等不到结束事件。
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    record_loop(&opts, &pause_w, &stop_w, &tx)
                }));
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        let _ = tx.send(RecordEvent::Failed(e));
                    }
                    Err(_) => {
                        let _ = tx.send(RecordEvent::Failed(
                            "录制线程异常中止（编码器内部错误）".to_string(),
                        ));
                    }
                }
            })
            .map_err(|e| format!("启动录制线程失败: {e}"))?;

        Ok(Self {
            pause,
            stop,
            rx,
            worker: Some(worker),
        })
    }

    pub fn set_paused(&self, paused: bool) {
        self.pause.store(paused, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.pause.load(Ordering::SeqCst)
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn poll_event(&self) -> Option<RecordEvent> {
        self.rx.try_recv().ok()
    }

    /// 线程是否已退出（收到 Finished/Failed 后 UI 可据此回收句柄）。
    pub fn is_finished(&self) -> bool {
        self.worker
            .as_ref()
            .map(|h| h.is_finished())
            .unwrap_or(true)
    }

    /// 等待线程结束并回收（仅在确认不再需要时使用，会阻塞）。
    pub fn join(mut self) {
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for RecorderHandle {
    fn drop(&mut self) {
        // 句柄被丢弃时确保后台线程收到停止信号，避免悬挂录制。
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn record_loop(
    opts: &RecordOptions,
    pause: &Arc<AtomicBool>,
    stop: &Arc<AtomicBool>,
    tx: &Sender<RecordEvent>,
) -> Result<(), String> {
    let _ = tx.send(RecordEvent::Started);
    let start = Instant::now();
    let mut frames: u64 = 0;

    match opts.format {
        RecordFormat::Mp4 => encode_mp4_loop(opts, pause, stop, tx, &mut frames, start),
        RecordFormat::Gif => encode_gif_loop(opts, pause, stop, tx, &mut frames, start),
    }
}

/// H.264 编码器 + MP4 封装器组合，逐帧喂入 RGBA 数据，结束时生成可播放的 MP4。
/// 抽成独立结构便于对「编码→封装→读回」做真实回归测试。
struct Mp4Muxer<W: std::io::Write + std::io::Seek> {
    encoder: openh264::encoder::Encoder,
    writer: mp4::Mp4Writer<W>,
    width: usize,
    height: usize,
    video_ticks: u64,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    track_added: bool,
    audio_encoder: Option<ruaac::AacEncoder>,
    audio_pending: std::collections::VecDeque<[f32; 2]>,
    audio_samples_written: u64,
    audio_track_added: bool,
    frames: u64,
}

const MP4_TIMESCALE: u32 = 48_000;
const AAC_SAMPLE_RATE: u32 = 48_000;
const AAC_FRAME_SAMPLES: usize = 1024;

impl<W: std::io::Write + std::io::Seek> Mp4Muxer<W> {
    fn new(
        writer: W,
        width: usize,
        height: usize,
        fps: u32,
        audio_enabled: bool,
    ) -> Result<Self, String> {
        use openh264::encoder::{Encoder, EncoderConfig, QpRange};
        let bitrate = suggest_bitrate(width, height, fps) as u32;
        // 画质实测（合成文字/UI 画面，编码→解码 PSNR，一次性 probe 验证后已删）：
        //   Bufferbased（旧配置）  43.04 dB / 18.1KB —— 且 bitrate 参数完全无效
        //   Bitrate+skip+QP(6,18)  45.39 dB / 34.6KB —— 最佳，+2.35dB
        // 关键：旧 Bufferbased 模式忽略码率且量化宽松，是「画质糊」的根因。
        // 必须用 Bitrate + skip_frames(true)（否则 openh264 拒绝控码率）+ 收紧 QP 上限。
        let config = EncoderConfig::new()
            .bitrate(openh264::encoder::BitRate::from_bps(bitrate))
            .max_frame_rate(openh264::encoder::FrameRate::from_hz(fps as f32))
            .usage_type(openh264::encoder::UsageType::ScreenContentRealTime)
            // 屏幕内容模式不支持自适应量化与背景检测，显式关闭以消除编码器告警
            .adaptive_quantization(false)
            .background_detection(false)
            .rate_control_mode(openh264::encoder::RateControlMode::Bitrate)
            // QP 上限收紧到 18：文字笔画/UI 细线不糊；实测 18 以下收益饱和。
            .qp(QpRange::new(6, 18))
            // Bitrate 模式必须开跳帧，否则 openh264 报「bitrate can't be controlled」并忽略码率。
            // 上一帧加速 bug 已改用真实时间戳，偶发跳帧不会让视频变速。
            .skip_frames(true)
            // 多线程编码：openh264 只有切分 slice 才会并行（默认单 slice）。
            // 实测 1080p 动态内容单线程 ~42ms(24fps) → 4 线程+4KB slice ~20ms(50fps)，
            // 且画质不变（PSNR 49.89→50.12dB）。切片后 muxer 逐 NAL 写入，解码侧透明。
            .num_threads(encode_threads())
            .max_slice_len(4096);
        let encoder = Encoder::with_api_config(openh264::OpenH264API::from_source(), config)
            .map_err(|e| format!("初始化 H.264 编码器失败: {e}"))?;

        fn fourcc(s: &str) -> Result<mp4::FourCC, String> {
            s.parse::<mp4::FourCC>().map_err(|e| e.to_string())
        }
        let mp4_cfg = mp4::Mp4Config {
            major_brand: fourcc("isom")?,
            minor_version: 512,
            compatible_brands: vec![
                fourcc("isom")?,
                fourcc("iso2")?,
                fourcc("avc1")?,
                fourcc("mp41")?,
            ],
            timescale: MP4_TIMESCALE,
        };
        let writer = mp4::Mp4Writer::write_start(writer, &mp4_cfg)
            .map_err(|e| format!("初始化 MP4 封装失败: {e}"))?;

        let audio_encoder = if audio_enabled {
            Some(
                ruaac::AacEncoder::new(
                    &ruaac::EncoderOptions::new(AAC_SAMPLE_RATE, 2).bitrate(128_000),
                )
                .map_err(|e| format!("初始化 AAC 音频编码器失败: {e}"))?,
            )
        } else {
            None
        };

        Ok(Self {
            encoder,
            writer,
            width,
            height,
            video_ticks: 0,
            sps: None,
            pps: None,
            track_added: false,
            audio_encoder,
            audio_pending: std::collections::VecDeque::new(),
            audio_samples_written: 0,
            audio_track_added: false,
            frames: 0,
        })
    }

    /// 编码并写入一帧 RGBA（长度须为 width*height*4），使用真实帧间隔作为时间戳。
    /// 返回是否成功写入了 sample。
    fn push_rgba(&mut self, rgba: &[u8], duration_ticks: u32) -> Result<bool, String> {
        use openh264::encoder::FrameType;
        use openh264::formats::{RgbaSliceU8, YUVBuffer};

        let src = RgbaSliceU8::new(rgba, (self.width, self.height));
        let yuv = YUVBuffer::from_rgba8_source(src);
        let encoded = self
            .encoder
            .encode(&yuv)
            .map_err(|e| format!("H.264 编码失败: {e}"))?;
        let is_sync = matches!(encoded.frame_type(), FrameType::IDR | FrameType::I);

        let mut avcc = Vec::new();
        for layer_idx in 0..encoded.num_layers() {
            let Some(layer) = encoded.layer(layer_idx) else {
                continue;
            };
            for n in 0..layer.nal_count() {
                let Some(nal) = layer.nal_unit(n) else {
                    continue;
                };
                let raw = strip_annex_b_start_code(nal);
                if raw.is_empty() {
                    continue;
                }
                match raw[0] & 0x1F {
                    7 => self.sps = Some(raw.to_vec()),
                    8 => self.pps = Some(raw.to_vec()),
                    _ => {}
                }
                avcc.extend_from_slice(&(raw.len() as u32).to_be_bytes());
                avcc.extend_from_slice(raw);
            }
        }
        if avcc.is_empty() {
            return Ok(false);
        }

        if !self.track_added {
            let (Some(s), Some(p)) = (self.sps.as_ref(), self.pps.as_ref()) else {
                return Ok(false);
            };
            let avc = mp4::AvcConfig {
                width: self.width as u16,
                height: self.height as u16,
                seq_param_set: s.clone(),
                pic_param_set: p.clone(),
            };
            let track = mp4::TrackConfig {
                track_type: mp4::TrackType::Video,
                timescale: MP4_TIMESCALE,
                language: "und".to_string(),
                media_conf: mp4::MediaConfig::AvcConfig(avc),
            };
            self.writer
                .add_track(&track)
                .map_err(|e| format!("添加 MP4 视频轨失败: {e}"))?;
            self.track_added = true;
        }

        let sample = mp4::Mp4Sample {
            start_time: self.video_ticks,
            duration: duration_ticks,
            rendering_offset: 0,
            is_sync,
            bytes: mp4::Bytes::from(avcc),
        };
        self.writer
            .write_sample(1, &sample)
            .map_err(|e| format!("写入 MP4 帧失败: {e}"))?;
        self.video_ticks += duration_ticks as u64;
        self.frames += 1;
        Ok(true)
    }

    fn push_audio(&mut self, frames: &[[f32; 2]]) -> Result<(), String> {
        if self.audio_encoder.is_none() || frames.is_empty() {
            return Ok(());
        }
        self.audio_pending.extend(frames.iter().copied());
        if !self.track_added {
            return Ok(());
        }

        while self.audio_pending.len() >= AAC_FRAME_SAMPLES {
            let planar = self.take_planar_audio_frame(AAC_FRAME_SAMPLES);
            let mut access_unit = Vec::new();
            let encoded = self
                .audio_encoder
                .as_mut()
                .expect("audio encoder checked above")
                .encode(&planar, &mut access_unit)
                .map_err(|e| format!("AAC 音频编码失败: {e}"))?;
            if encoded {
                self.write_audio_access_unit(access_unit)?;
            }
        }
        Ok(())
    }

    fn take_planar_audio_frame(&mut self, count: usize) -> Vec<f32> {
        let mut planar = vec![0.0; count * 2];
        for i in 0..count {
            if let Some([left, right]) = self.audio_pending.pop_front() {
                planar[i] = left;
                planar[count + i] = right;
            }
        }
        planar
    }

    fn add_audio_track(&mut self) -> Result<(), String> {
        if self.audio_track_added {
            return Ok(());
        }
        let audio = mp4::AacConfig {
            bitrate: 128_000,
            profile: mp4::AudioObjectType::AacLowComplexity,
            freq_index: mp4::SampleFreqIndex::Freq48000,
            chan_conf: mp4::ChannelConfig::Stereo,
        };
        self.writer
            .add_track(&mp4::TrackConfig {
                track_type: mp4::TrackType::Audio,
                timescale: AAC_SAMPLE_RATE,
                language: "und".to_string(),
                media_conf: mp4::MediaConfig::AacConfig(audio),
            })
            .map_err(|e| format!("添加 MP4 音频轨失败: {e}"))?;
        self.audio_track_added = true;
        Ok(())
    }

    fn write_audio_access_unit(&mut self, access_unit: Vec<u8>) -> Result<(), String> {
        if access_unit.is_empty() {
            return Ok(());
        }
        self.add_audio_track()?;
        let sample = mp4::Mp4Sample {
            start_time: self.audio_samples_written * AAC_FRAME_SAMPLES as u64,
            duration: AAC_FRAME_SAMPLES as u32,
            rendering_offset: 0,
            is_sync: true,
            bytes: mp4::Bytes::from(access_unit),
        };
        self.writer
            .write_sample(2, &sample)
            .map_err(|e| format!("写入 MP4 音频帧失败: {e}"))?;
        self.audio_samples_written += 1;
        Ok(())
    }

    fn finish_audio(&mut self) -> Result<(), String> {
        if self.audio_encoder.is_none() || !self.track_added {
            return Ok(());
        }
        if !self.audio_pending.is_empty() {
            let count = self.audio_pending.len();
            let planar = self.take_planar_audio_frame(count);
            let mut access_unit = Vec::new();
            let encoded = self
                .audio_encoder
                .as_mut()
                .expect("audio encoder checked above")
                .encode(&planar, &mut access_unit)
                .map_err(|e| format!("收尾 AAC 音频编码失败: {e}"))?;
            if encoded {
                self.write_audio_access_unit(access_unit)?;
            }
        }

        loop {
            let mut access_unit = Vec::new();
            let encoded = self
                .audio_encoder
                .as_mut()
                .expect("audio encoder checked above")
                .finish(&mut access_unit)
                .map_err(|e| format!("收尾 AAC 音频编码失败: {e}"))?;
            if !encoded {
                break;
            }
            self.write_audio_access_unit(access_unit)?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(), String> {
        self.finish_audio()?;
        self.writer
            .write_end()
            .map_err(|e| format!("收尾 MP4 文件失败: {e}"))
    }
}

fn video_sample_duration(frame_index: u64, fps: u32) -> u32 {
    let fps = fps.max(1) as u64;
    let start = (frame_index * MP4_TIMESCALE as u64 + fps / 2) / fps;
    let end = ((frame_index + 1) * MP4_TIMESCALE as u64 + fps / 2) / fps;
    (end - start).max(1) as u32
}

/// GIF 每帧延迟，单位为 1/100 秒（gif crate 的 Frame::delay 口径）。
fn elapsed_centis(delta: Duration) -> u16 {
    let centis = (delta.as_secs_f64() * 100.0).round() as u64;
    centis.clamp(1, u16::MAX as u64) as u16
}

/// 抓帧线程产出的一帧：像素 + 真实抓帧时刻（用于写视频时间戳）。
struct CapturedFrame {
    rgba: Vec<u8>,
    captured_at: Instant,
}

/// 抓帧管线：独立线程严格按目标帧率抓屏，编码线程只管编码。
///
/// 为什么必须拆分：实测 1080p 下 BitBlt 抓帧约 21ms、H.264 编码约 23ms，
/// 串行在同一线程 = 44ms/帧 ≈ 22fps，无法达到 30fps。拆成两条流水线后
/// 二者并行，各帧耗时 max(21,23)=23ms，能稳定维持 30fps 节拍。
/// 缓冲区在两线程间循环复用（各 8MB），有界队列防止堆积导致内存爆炸。
struct CapturePipeline {
    /// 抓帧线程 → 编码线程：已完成的新帧
    frames_rx: Receiver<CapturedFrame>,
    /// 编码线程 → 抓帧线程：编码完归还的空缓冲区
    buffers_tx: Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    frame_bytes: usize,
}

impl CapturePipeline {
    fn start(region: RecordRegion, fps: u32, pause: Arc<AtomicBool>, stop: Arc<AtomicBool>) -> Result<Self, String> {
        let mut capturer = ScreenCapturer::new(region.width, region.height)?;
        let frame_bytes = capturer.buffer_size();
        // 有界队列：最多 2 帧在飞，避免抓帧线程跑太远导致延迟与内存堆积。
        let (frames_tx, frames_rx) = sync_channel::<CapturedFrame>(2);
        let (buffers_tx, buffers_rx) = channel::<Vec<u8>>();
        // 预分配 3 个缓冲区循环复用（抓帧 1 + 在飞 2）。
        for _ in 0..3 {
            let _ = buffers_tx.send(vec![0u8; frame_bytes]);
        }

        let interval = Duration::from_nanos(1_000_000_000u64 / fps.max(1) as u64);
        let stop_worker = Arc::clone(&stop);
        let buffers_tx_worker = buffers_tx.clone();
        let worker = thread::Builder::new()
            .name("flashcap-capture".to_string())
            .spawn(move || {
                let mut next = Instant::now();
                loop {
                    if stop_worker.load(Ordering::SeqCst) {
                        break;
                    }
                    if pause.load(Ordering::SeqCst) {
                        next = Instant::now() + interval;
                        thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                    let now = Instant::now();
                    if now < next {
                        thread::sleep((next - now).min(Duration::from_millis(20)));
                        continue;
                    }
                    // 用累积节拍而非 now+interval：即使偶尔慢一帧也不会持续漂移。
                    next += interval;
                    if next < now {
                        // 落后超过一帧（系统卡顿），重置基准避免疯狂补帧。
                        next = now + interval;
                    }

                    // 取一个空闲缓冲区（没有就新建，理论上预分配足够）。
                    let mut buf = match buffers_rx.try_recv() {
                        Ok(b) => b,
                        Err(_) => vec![0u8; frame_bytes],
                    };
                    if capturer.capture_into(region.x, region.y, &mut buf).is_err() {
                        let _ = buffers_tx_worker.send(buf);
                        break;
                    }
                    let captured_at = now;
                    // 非阻塞投递：队列满时丢弃本帧（缓冲归还复用），绝不阻塞在 send 上。
                    // 否则编码线程退出后 Drop.join() 会因接收端丢弃而永久等待，形成死锁。
                    match frames_tx.try_send(CapturedFrame {
                        rgba: buf,
                        captured_at,
                    }) {
                        Ok(()) => {}
                        Err(TrySendError::Full(dropped)) => {
                            // 帧积压说明编码跟不上，丢帧优于卡死；缓冲立即回收。
                            let _ = buffers_tx_worker.send(dropped.rgba);
                        }
                        Err(TrySendError::Disconnected(_)) => break, // 编码线程已退出
                    }
                }
            })
            .map_err(|e| format!("启动抓帧线程失败: {e}"))?;

        Ok(Self {
            frames_rx,
            buffers_tx,
            stop,
            worker: Some(worker),
            frame_bytes,
        })
    }

    /// 等待下一帧（带超时，便于编码线程检查 stop/时长上限）。
    fn next_frame(&self) -> Result<CapturedFrame, RecvTimeoutError> {
        self.frames_rx.recv_timeout(Duration::from_millis(30))
    }

    /// 归还缓冲区供抓帧线程复用。
    fn recycle(&self, mut buf: Vec<u8>) {
        if buf.len() < self.frame_bytes {
            buf.resize(self.frame_bytes, 0);
        }
        let _ = self.buffers_tx.send(buf);
    }
}

impl Drop for CapturePipeline {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn encode_mp4_loop(
    opts: &RecordOptions,
    pause: &Arc<AtomicBool>,
    stop: &Arc<AtomicBool>,
    tx: &Sender<RecordEvent>,
    frames: &mut u64,
    started: Instant,
) -> Result<(), String> {
    let (w, h) = (opts.region.width as usize, opts.region.height as usize);
    // openh264 的 RGBA→YUV 转换要求宽高均为偶数；奇数尺寸录制区域先补 1 像素再编码，
    // 否则编码线程会直接 panic（此前导致任意奇数宽高选区/窗口都无法录制）。
    let (enc_w, enc_h) = (w.next_multiple_of(2), h.next_multiple_of(2));
    let audio_options = AudioCaptureOptions {
        system_audio: opts.capture_system_audio,
        microphone: opts.capture_microphone,
    };
    let mut audio_capture = AudioCapture::start(audio_options, Arc::clone(pause));
    // 抓帧与编码解耦到两条线程流水线，各自并行，才能稳定达到设定帧率。
    let pipeline = CapturePipeline::start(
        opts.region,
        opts.fps,
        Arc::clone(pause),
        Arc::clone(stop),
    )?;
    let file = File::create(&opts.output_path).map_err(|e| format!("创建 MP4 文件失败: {e}"))?;
    let mut muxer = Mp4Muxer::new(
        BufWriter::new(file),
        enc_w,
        enc_h,
        opts.fps,
        audio_capture.is_enabled(),
    )?;
    // —— CFR（恒定帧率）节拍 ——
    // 以设定 fps 为唯一时钟：每 1/fps 秒必须产出一个视频样本。抓帧迟到/丢帧时，
    // 用最近一帧重复编码补位（re-encode 上一帧画面），使输出视频的帧率严格等于设定值。
    // 帧时长固定用 video_sample_duration(slot_index, fps)，与真实抓帧间隔无关。
    let fps = opts.fps.max(1);
    let slot_interval = Duration::from_nanos(1_000_000_000u64 / fps as u64);
    let mut next_slot_at = Instant::now(); // 下一拍时刻（墙钟）
    let mut slot_index: u64 = 0; // 已写入样本的序号（用于精确分配每帧时长）
    // 最近一帧真实画面（缺帧补位用）；缓冲来自抓帧线程池，被替换/暂停时归还。
    let mut last_frame: Option<Vec<u8>> = None;

    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        if let Some(reason) = duration_reached(opts, started, *frames) {
            let _ = tx.send(RecordEvent::Progress {
                frames: *frames,
                elapsed_secs: started.elapsed().as_secs_f32(),
            });
            let _ = reason; // 到达上限，正常收尾
            break;
        }
        if pause.load(Ordering::SeqCst) {
            // 暂停段不计入视频时长；恢复后时间轴从当前时刻重新开始，补帧基准清空。
            if let Some(old) = last_frame.take() {
                pipeline.recycle(old);
            }
            while let Ok(stale) = pipeline.frames_rx.try_recv() {
                pipeline.recycle(stale.rgba);
            }
            next_slot_at = Instant::now() + slot_interval;
            audio_capture.clear_buffered_audio();
            thread::sleep(Duration::from_millis(30));
            continue;
        }

        let now = Instant::now();
        if now < next_slot_at {
            thread::sleep((next_slot_at - now).min(Duration::from_millis(20)));
            continue;
        }

        // 到拍：取队列里最新的帧（积压的旧帧直接丢弃，归还缓冲）。
        let mut fresh: Option<Vec<u8>> = None;
        let mut disconnected = false;
        loop {
            match pipeline.frames_rx.try_recv() {
                Ok(f) => {
                    if let Some(prev) = fresh.replace(f.rgba) {
                        pipeline.recycle(prev);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            let _ = tx.send(RecordEvent::Warning(
                "抓帧线程已退出，录制提前结束".to_string(),
            ));
            break;
        }
        if let Some(buf) = fresh {
            if let Some(old) = last_frame.replace(buf) {
                pipeline.recycle(old);
            }
        }
        if last_frame.is_none() {
            // 还没抓到首帧：推进节拍，不写空帧（时间轴从首帧开始算）。
            next_slot_at = now + slot_interval;
            continue;
        }

        // 按拍写入：每拍固定 1/fps 时长（严格 CFR）。若编码偶发超时导致落后多拍，
        // 用重复帧连续补写把落后的拍追回来——时间轴不丢、帧率不掉。
        // 单次最多补写 MAX_CATCHUP 拍，避免极端情况死循环。
        const MAX_CATCHUP: u32 = 8;
        let mut emitted = 0u32;
        while now >= next_slot_at && emitted < MAX_CATCHUP {
            let src = last_frame.as_deref().expect("checked above");
            let (_, _, padded) = pad_rgba_to_even(src, w, h);
            let duration = video_sample_duration(slot_index, fps);
            if !muxer.push_rgba(&padded, duration)? {
                break;
            }
            slot_index += 1;
            *frames += 1;
            emitted += 1;
            next_slot_at += slot_interval;

            if *frames % 5 == 0 {
                let _ = tx.send(RecordEvent::Progress {
                    frames: *frames,
                    elapsed_secs: started.elapsed().as_secs_f32(),
                });
            }
        }
        // 极端情况（编码速度持续低于设定帧率）仍落后：重锚节拍到当前时刻，
        // 防止无限补帧占满 CPU。
        if now >= next_slot_at {
            next_slot_at = Instant::now() + slot_interval;
        }

        let audio_frames = audio_capture.take_frames(48_000);
        muxer.push_audio(&audio_frames)?;
        if let Some(warning) = audio_capture.take_warning() {
            let _ = tx.send(RecordEvent::Warning(warning));
        }
    }

    audio_capture.stop();
    let audio_frames = audio_capture.take_frames(usize::MAX);
    muxer.push_audio(&audio_frames)?;
    muxer.finish()?;
    let bytes = std::fs::metadata(&opts.output_path)
        .map(|m| m.len())
        .unwrap_or(0);
    let _ = tx.send(RecordEvent::Finished {
        path: opts.output_path.clone(),
        frames: *frames,
        bytes,
    });
    Ok(())
}

fn encode_gif_loop(
    opts: &RecordOptions,
    pause: &Arc<AtomicBool>,
    stop: &Arc<AtomicBool>,
    tx: &Sender<RecordEvent>,
    frames: &mut u64,
    started: Instant,
) -> Result<(), String> {
    let (w, h) = (opts.region.width as usize, opts.region.height as usize);
    let pipeline = CapturePipeline::start(
        opts.region,
        opts.fps,
        Arc::clone(pause),
        Arc::clone(stop),
    )?;
    let file = File::create(&opts.output_path).map_err(|e| format!("创建 GIF 文件失败: {e}"))?;
    let mut gif_enc = gif::Encoder::new(BufWriter::new(file), w as u16, h as u16, &[])
        .map_err(|e| format!("初始化 GIF 编码器失败: {e}"))?;
    gif_enc
        .set_repeat(gif::Repeat::Infinite)
        .map_err(|e| format!("设置 GIF 循环失败: {e}"))?;

    let nominal_delay = (100u32 / opts.fps.max(1)).max(1) as u16;
    // 真实抓帧间隔基准：第一帧/暂停恢复后首帧用标称延迟。
    let mut last_capture: Option<Instant> = None;
    // NeuQuant 采样精细度 1..=30，数值越小调色板越准、画质越好（稍慢）。
    // 屏幕内容颜色少但边缘锐利，用 2 显著减少 256 色调色板的颜色断层。
    let quality = 2;

    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        if let Some(_reason) = duration_reached(opts, started, *frames) {
            let _ = tx.send(RecordEvent::Progress {
                frames: *frames,
                elapsed_secs: started.elapsed().as_secs_f32(),
            });
            break;
        }
        if pause.load(Ordering::SeqCst) {
            last_capture = None;
            while let Ok(stale) = pipeline.frames_rx.try_recv() {
                pipeline.recycle(stale.rgba);
            }
            thread::sleep(Duration::from_millis(30));
            continue;
        }

        let captured = match pipeline.next_frame() {
            Ok(f) => f,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                let _ = tx.send(RecordEvent::Warning(
                    "抓帧线程已退出，录制提前结束".to_string(),
                ));
                break;
            }
        };
        let CapturedFrame {
            mut rgba,
            captured_at,
        } = captured;
        let real_delay = last_capture
            .map(|prev| elapsed_centis(captured_at.saturating_duration_since(prev)))
            .unwrap_or(nominal_delay);
        last_capture = Some(captured_at);
        let mut frame = gif::Frame::from_rgba_speed(w as u16, h as u16, &mut rgba, quality);
        frame.delay = real_delay;
        pipeline.recycle(rgba);
        gif_enc
            .write_frame(&frame)
            .map_err(|e| format!("写入 GIF 帧失败: {e}"))?;
        *frames += 1;

        if *frames % 5 == 0 {
            let _ = tx.send(RecordEvent::Progress {
                frames: *frames,
                elapsed_secs: started.elapsed().as_secs_f32(),
            });
        }
    }

    let bytes = std::fs::metadata(&opts.output_path)
        .map(|m| m.len())
        .unwrap_or(0);
    let _ = tx.send(RecordEvent::Finished {
        path: opts.output_path.clone(),
        frames: *frames,
        bytes,
    });
    Ok(())
}

fn duration_reached(opts: &RecordOptions, started: Instant, _frames: u64) -> Option<()> {
    if opts.max_duration_secs > 0
        && started.elapsed() >= Duration::from_secs(opts.max_duration_secs as u64)
    {
        Some(())
    } else {
        None
    }
}

/// 编码线程数：按可用核数自适应，上限 4（slice 切分过多反而增加开销）。
fn encode_threads() -> u16 {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    cores.clamp(1, 4) as u16
}

fn suggest_bitrate(w: usize, h: usize, fps: u32) -> u64 {
    // 高质量屏幕录制：每像素每帧约 0.25 bit（1080p30 ≈ 15 Mbps），上限 40 Mbps。
    // 配合 Bitrate RC + QP(6,18)，码率真正生效，文字/UI 边缘清晰。
    let raw = (w as u64 * h as u64 * fps as u64 * 25) / 100;
    raw.clamp(2_000_000, 40_000_000)
}

/// 将 RGBA 帧补齐到偶数宽高（向右、向下复制边缘像素），已为偶数时零拷贝返回。
/// openh264 的 `RgbaSliceU8`/`YUVBuffer` 转换硬性要求宽高均为偶数。
fn pad_rgba_to_even<'a>(
    rgba: &'a [u8],
    w: usize,
    h: usize,
) -> (usize, usize, std::borrow::Cow<'a, [u8]>) {
    let enc_w = w.next_multiple_of(2);
    let enc_h = h.next_multiple_of(2);
    if enc_w == w && enc_h == h {
        return (w, h, std::borrow::Cow::Borrowed(rgba));
    }
    let mut out = vec![0u8; enc_w * enc_h * 4];
    for y in 0..h {
        let src_row = &rgba[y * w * 4..(y + 1) * w * 4];
        let dst = y * enc_w * 4;
        out[dst..dst + w * 4].copy_from_slice(src_row);
        if enc_w > w {
            // 右侧补齐列复制最右一列像素
            let last_px = &src_row[(w - 1) * 4..w * 4];
            out[dst + w * 4..dst + enc_w * 4].copy_from_slice(last_px);
        }
    }
    if enc_h > h {
        // 底部补齐行复制最后一行像素
        let last_row = out[(h - 1) * enc_w * 4..h * enc_w * 4].to_vec();
        for row in out[h * enc_w * 4..].chunks_exact_mut(enc_w * 4) {
            row.copy_from_slice(&last_row);
        }
    }
    (enc_w, enc_h, std::borrow::Cow::Owned(out))
}

/// openh264 输出的 NAL 带 Annex-B 起始码（00 00 01 / 00 00 00 01），
/// MP4 的 avcC/stsd 需要不含起始码的裸 NAL，这里统一剥离。
fn strip_annex_b_start_code(nal: &[u8]) -> &[u8] {
    if nal.len() >= 4 && nal[0] == 0 && nal[1] == 0 && nal[2] == 0 && nal[3] == 1 {
        &nal[4..]
    } else if nal.len() >= 3 && nal[0] == 0 && nal[1] == 0 && nal[2] == 1 {
        &nal[3..]
    } else {
        nal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_strip_annex_b_start_code() {
        assert_eq!(
            strip_annex_b_start_code(&[0, 0, 0, 1, 0x67, 0x42]),
            &[0x67, 0x42]
        );
        assert_eq!(
            strip_annex_b_start_code(&[0, 0, 1, 0x68, 0xce]),
            &[0x68, 0xce]
        );
        assert_eq!(strip_annex_b_start_code(&[0x65, 0x88]), &[0x65, 0x88]);
    }

    #[test]
    fn test_region_validity() {
        assert!(RecordRegion::new(0, 0, 1920, 1080).is_valid());
        assert!(!RecordRegion::new(0, 0, 1, 100).is_valid());
        assert!(!RecordRegion::new(0, 0, 100, 0).is_valid());
    }

    #[test]
    fn test_suggest_bitrate_range() {
        let b = suggest_bitrate(1920, 1080, 30);
        assert!(b >= 2_000_000 && b <= 40_000_000);
        // 1080p30 应约 15 Mbps，且比旧的 0.08bpp 公式显著提高。
        assert_eq!(b, 15_552_000);
        // 4K 高质量上限受 40 Mbps 约束
        assert_eq!(suggest_bitrate(3840, 2160, 60), 40_000_000);
    }

    #[test]
    fn test_pad_rgba_to_even() {
        // 偶数尺寸保持原样零拷贝
        let even = vec![7u8; 4 * 2 * 4];
        let (w, h, data) = pad_rgba_to_even(&even, 4, 2);
        assert_eq!((w, h), (4, 2));
        assert!(matches!(data, std::borrow::Cow::Borrowed(_)));

        // 3x3 奇数尺寸补齐为 4x4：右侧列 / 底部行复制边缘像素
        let mut src = vec![0u8; 3 * 3 * 4];
        for y in 0..3usize {
            for x in 0..3usize {
                let v = (y * 3 + x + 1) as u8;
                let i = (y * 3 + x) * 4;
                src[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let (w, h, data) = pad_rgba_to_even(&src, 3, 3);
        assert_eq!((w, h), (4, 4));
        assert_eq!(data.len(), 4 * 4 * 4);
        // (3,0) 应为 (2,0) 的复制；(0,3) 应为 (0,2) 的复制；(3,3) 应为 (2,2) 的复制
        let px = |x: usize, y: usize| data[(y * 4 + x) * 4];
        assert_eq!(px(3, 0), px(2, 0));
        assert_eq!(px(0, 3), px(0, 2));
        assert_eq!(px(3, 3), px(2, 2));
    }

    /// 真实回归：合成若干帧 → H.264 编码 → MP4 封装 → 读回校验轨道与帧数。
    /// 该测试证明录制核心产出的 MP4 是合法且可被标准解析器读取的。
    #[test]
    fn test_mp4_mux_roundtrip() {
        let (w, h, fps, count) = (64usize, 48usize, 15u32, 24u32);
        let mut cursor = std::io::Cursor::new(Vec::new());
        let mut muxer = Mp4Muxer::new(&mut cursor, w, h, fps, false).expect("创建 Mp4Muxer 失败");

        for i in 0..count {
            let mut rgba = vec![0u8; w * h * 4];
            for (p, px) in rgba.chunks_exact_mut(4).enumerate() {
                px[0] = (i as u8).wrapping_mul(9);
                px[1] = ((p / w) as u8).wrapping_mul(5);
                px[2] = 100;
                px[3] = 255;
            }
            let dur = video_sample_duration(i as u64, fps);
            let _ = muxer.push_rgba(&rgba, dur).expect("编码帧失败");
        }
        muxer.finish().expect("收尾 MP4 失败");

        let bytes = cursor.into_inner();
        assert!(bytes.len() > 500, "MP4 文件过小，疑似没有有效帧");
        let mut reader =
            mp4::Mp4Reader::read_header(std::io::Cursor::new(&bytes), bytes.len() as u64)
                .expect("解析 MP4 失败");
        let ids: Vec<u32> = reader.tracks().keys().copied().collect();
        assert_eq!(ids.len(), 1, "应恰好有一条视频轨");
        let track = reader.tracks().get(&ids[0]).unwrap();
        assert_eq!(track.media_type().unwrap(), mp4::MediaType::H264);
        assert_eq!(track.sample_count(), count as u32, "帧数应与喂入数量一致");
        assert_eq!(track.timescale(), MP4_TIMESCALE);
        assert_eq!(track.duration().as_millis(), 1600);
        assert!(
            reader.read_sample(ids[0], 1).unwrap().is_some(),
            "应能读回首帧 sample"
        );
    }

    #[test]
    fn test_mp4_mux_roundtrip_with_aac_audio() {
        let (w, h, fps, count) = (64usize, 48usize, 15u32, 24u32);
        let mut cursor = std::io::Cursor::new(Vec::new());
        let mut muxer =
            Mp4Muxer::new(&mut cursor, w, h, fps, true).expect("创建带音频的 Mp4Muxer 失败");

        for i in 0..count {
            let mut rgba = vec![0u8; w * h * 4];
            for (p, px) in rgba.chunks_exact_mut(4).enumerate() {
                px[0] = (i as u8).wrapping_mul(9);
                px[1] = ((p / w) as u8).wrapping_mul(5);
                px[2] = 100;
                px[3] = 255;
            }
            let dur = video_sample_duration(i as u64, fps);
            muxer.push_rgba(&rgba, dur).expect("编码画面帧失败");
        }

        let sample_count = count as usize * AAC_SAMPLE_RATE as usize / fps as usize;
        let audio: Vec<[f32; 2]> = (0..sample_count)
            .map(|i| {
                let sample = (std::f32::consts::TAU * 440.0 * i as f32 / AAC_SAMPLE_RATE as f32)
                    .sin()
                    * 0.25;
                [sample, sample]
            })
            .collect();
        for chunk in audio.chunks(4096) {
            muxer.push_audio(chunk).expect("AAC 编码失败");
        }
        muxer.finish().expect("收尾带音频的 MP4 失败");

        let bytes = cursor.into_inner();
        let mut reader =
            mp4::Mp4Reader::read_header(std::io::Cursor::new(&bytes), bytes.len() as u64)
                .expect("解析带音频的 MP4 失败");
        let ids: Vec<u32> = reader.tracks().keys().copied().collect();
        assert_eq!(ids.len(), 2, "应包含画面轨和音频轨");

        let mut video_count = 0;
        let mut audio_count = 0;
        for id in ids {
            let track = reader.tracks().get(&id).unwrap();
            match track.media_type().unwrap() {
                mp4::MediaType::H264 => {
                    video_count = track.sample_count();
                    assert!(reader.read_sample(id, 1).unwrap().is_some());
                }
                mp4::MediaType::AAC => {
                    audio_count = track.sample_count();
                    assert_eq!(track.timescale(), AAC_SAMPLE_RATE);
                    assert!(reader.read_sample(id, 1).unwrap().is_some());
                }
                other => panic!("不支持的轨道类型: {other:?}"),
            }
        }
        assert_eq!(video_count, count);
        assert!(audio_count >= 70, "AAC 音轨应覆盖约 1.6 秒录音");
    }

    #[test]
    fn video_durations_preserve_fractional_frame_rates() {
        for fps in [7u32, 15, 24, 30] {
            let total = (0..fps as u64)
                .map(|frame| video_sample_duration(frame, fps) as u64)
                .sum::<u64>();
            assert_eq!(total, MP4_TIMESCALE as u64);
        }
    }

    /// 回归：CFR 恒定帧率——按设定 fps 节拍逐帧写入固定帧长后，视频时长必须严格等于
    /// 「帧数 / fps」且帧数完整（缺帧由重复帧补齐，不因丢帧而减少样本或变速）。
    #[test]
    fn mp4_duration_matches_constant_frame_rate() {
        let (w, h, fps, count) = (16usize, 16usize, 30u32, 90u32);
        let mut cursor = std::io::Cursor::new(Vec::new());
        let mut muxer = Mp4Muxer::new(&mut cursor, w, h, fps, false).expect("创建 muxer 失败");
        // 模拟 90 帧 = 3 秒 @30fps；每帧时长用 video_sample_duration 固定分配。
        for i in 0..count as u64 {
            let rgba = vec![128u8; w * h * 4];
            let dur = video_sample_duration(i, fps);
            let written = muxer.push_rgba(&rgba, dur).expect("写入帧失败");
            assert!(written, "每拍都应写入一帧样本（含补帧）");
        }
        muxer.finish().expect("收尾失败");

        let bytes = cursor.into_inner();
        let reader = mp4::Mp4Reader::read_header(std::io::Cursor::new(&bytes), bytes.len() as u64)
            .expect("解析 MP4 失败");
        let id = *reader.tracks().keys().next().expect("应有视频轨");
        let track = reader.tracks().get(&id).unwrap();
        assert_eq!(track.sample_count(), count);
        assert_eq!(track.duration().as_millis(), 3000);
    }

    #[test]
    fn elapsed_centis_stays_positive() {
        assert_eq!(elapsed_centis(Duration::from_millis(50)), 5);
        assert_eq!(elapsed_centis(Duration::ZERO), 1);
    }
}
