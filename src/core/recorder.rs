//! 屏幕录制核心（v1.2 / F-REC-01）
//!
//! 设计要点：
//! - 采集、编码全部在后台线程完成，UI 线程只通过 channel 收发控制与进度，绝不阻塞 60fps 绘制。
//! - 抓帧复用平台层 GDI `capture_screen_region_rgba`（物理像素、<4ms），按目标帧率节流。
//! - MP4 走 openh264（H.264/AVC）+ mp4 crate（AVC avc1 封装）；GIF 走 gif crate 调色板量化。
//! - 全程纯 Rust，无 ffmpeg 等外部可执行依赖，符合单文件绿色分发定位。
//! - 暂停通过原子标志跳过本帧采集；停止时正常收尾容器（write_end / finish）确保文件可播放。

use crate::core::config::RecordFormat;
use crate::platform::windows_util::capture_screen_region_rgba;
use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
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
    pause: &AtomicBool,
    stop: &AtomicBool,
    tx: &Sender<RecordEvent>,
) -> Result<(), String> {
    let _ = tx.send(RecordEvent::Started);
    let start = Instant::now();
    let frame_interval = Duration::from_nanos(1_000_000_000u64 / opts.fps.max(1) as u64);
    let mut next_frame = start;
    let mut frames: u64 = 0;

    match opts.format {
        RecordFormat::Mp4 => encode_mp4_loop(
            opts,
            pause,
            stop,
            tx,
            frame_interval,
            &mut next_frame,
            &mut frames,
            start,
        ),
        RecordFormat::Gif => encode_gif_loop(
            opts,
            pause,
            stop,
            tx,
            frame_interval,
            &mut next_frame,
            &mut frames,
            start,
        ),
    }
}

/// H.264 编码器 + MP4 封装器组合，逐帧喂入 RGBA 数据，结束时生成可播放的 MP4。
/// 抽成独立结构便于对「编码→封装→读回」做真实回归测试。
struct Mp4Muxer<W: std::io::Write + std::io::Seek> {
    encoder: openh264::encoder::Encoder,
    writer: mp4::Mp4Writer<W>,
    width: usize,
    height: usize,
    frame_dur: u32,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    track_added: bool,
    frames: u64,
}

impl<W: std::io::Write + std::io::Seek> Mp4Muxer<W> {
    fn new(writer: W, width: usize, height: usize, fps: u32) -> Result<Self, String> {
        use openh264::encoder::{Encoder, EncoderConfig};
        let bitrate = suggest_bitrate(width, height, fps) as u32;
        let config = EncoderConfig::new()
            .bitrate(openh264::encoder::BitRate::from_bps(bitrate))
            .max_frame_rate(openh264::encoder::FrameRate::from_hz(fps as f32))
            .usage_type(openh264::encoder::UsageType::ScreenContentRealTime)
            // 屏幕内容模式不支持自适应量化与背景检测，显式关闭以消除编码器告警
            .adaptive_quantization(false)
            .background_detection(false)
            // Bufferbased 在关闭跳帧时仍可调节质量，避免 quality 模式「无法控制码率」告警
            .rate_control_mode(openh264::encoder::RateControlMode::Bufferbased)
            .skip_frames(false);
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
            timescale: 1000,
        };
        let writer = mp4::Mp4Writer::write_start(writer, &mp4_cfg)
            .map_err(|e| format!("初始化 MP4 封装失败: {e}"))?;

        Ok(Self {
            encoder,
            writer,
            width,
            height,
            frame_dur: (1000u64 / fps.max(1) as u64).max(1) as u32,
            sps: None,
            pps: None,
            track_added: false,
            frames: 0,
        })
    }

    /// 编码并写入一帧 RGBA（长度须为 width*height*4）。返回是否成功写入了 sample。
    fn push_rgba(&mut self, rgba: &[u8]) -> Result<bool, String> {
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
                timescale: 1000,
                language: "und".to_string(),
                media_conf: mp4::MediaConfig::AvcConfig(avc),
            };
            self.writer
                .add_track(&track)
                .map_err(|e| format!("添加 MP4 视频轨失败: {e}"))?;
            self.track_added = true;
        }

        let sample = mp4::Mp4Sample {
            start_time: self.frames * self.frame_dur as u64,
            duration: self.frame_dur,
            rendering_offset: 0,
            is_sync,
            bytes: mp4::Bytes::from(avcc),
        };
        self.writer
            .write_sample(1, &sample)
            .map_err(|e| format!("写入 MP4 帧失败: {e}"))?;
        self.frames += 1;
        Ok(true)
    }

    fn finish(mut self) -> Result<(), String> {
        self.writer
            .write_end()
            .map_err(|e| format!("收尾 MP4 文件失败: {e}"))
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_mp4_loop(
    opts: &RecordOptions,
    pause: &AtomicBool,
    stop: &AtomicBool,
    tx: &Sender<RecordEvent>,
    frame_interval: Duration,
    next_frame: &mut Instant,
    frames: &mut u64,
    started: Instant,
) -> Result<(), String> {
    let (w, h) = (opts.region.width as usize, opts.region.height as usize);
    // openh264 的 RGBA→YUV 转换要求宽高均为偶数；奇数尺寸录制区域先补 1 像素再编码，
    // 否则编码线程会直接 panic（此前导致任意奇数宽高选区/窗口都无法录制）。
    let (enc_w, enc_h) = (w.next_multiple_of(2), h.next_multiple_of(2));
    let file = File::create(&opts.output_path).map_err(|e| format!("创建 MP4 文件失败: {e}"))?;
    let mut muxer = Mp4Muxer::new(BufWriter::new(file), enc_w, enc_h, opts.fps)?;
    let frame_dur = muxer.frame_dur;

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
            // 暂停期间保持节拍基准跟随当前时间，恢复后不会突发补帧
            *next_frame = Instant::now() + frame_interval;
            thread::sleep(Duration::from_millis(30));
            continue;
        }

        let now = Instant::now();
        if now < *next_frame {
            thread::sleep((*next_frame - now).min(Duration::from_millis(50)));
            continue;
        }
        *next_frame = now + frame_interval;

        let region = opts.region;
        let rgba = capture_screen_region_rgba(region.x, region.y, region.width, region.height)?;
        let (_, _, padded) = pad_rgba_to_even(rgba.as_raw(), w, h);
        if !muxer.push_rgba(&padded)? {
            continue;
        }
        *frames += 1;

        if *frames % 5 == 0 {
            let _ = tx.send(RecordEvent::Progress {
                frames: *frames,
                elapsed_secs: started.elapsed().as_secs_f32(),
            });
        }
    }

    let _ = frame_dur;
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

#[allow(clippy::too_many_arguments)]
fn encode_gif_loop(
    opts: &RecordOptions,
    pause: &AtomicBool,
    stop: &AtomicBool,
    tx: &Sender<RecordEvent>,
    frame_interval: Duration,
    next_frame: &mut Instant,
    frames: &mut u64,
    started: Instant,
) -> Result<(), String> {
    let (w, h) = (opts.region.width as usize, opts.region.height as usize);
    let file = File::create(&opts.output_path).map_err(|e| format!("创建 GIF 文件失败: {e}"))?;
    let mut gif_enc = gif::Encoder::new(BufWriter::new(file), w as u16, h as u16, &[])
        .map_err(|e| format!("初始化 GIF 编码器失败: {e}"))?;
    gif_enc
        .set_repeat(gif::Repeat::Infinite)
        .map_err(|e| format!("设置 GIF 循环失败: {e}"))?;

    let delay_centis = (100u32 / opts.fps.max(1)).max(1) as u16;
    // 速度档 1..=30，数值越大越快、画质略降；屏幕录制取 10 平衡体积与速度
    let quality = 10;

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
            *next_frame = Instant::now() + frame_interval;
            thread::sleep(Duration::from_millis(30));
            continue;
        }

        let now = Instant::now();
        if now < *next_frame {
            thread::sleep((*next_frame - now).min(Duration::from_millis(50)));
            continue;
        }
        *next_frame = now + frame_interval;

        let region = opts.region;
        let mut rgba =
            capture_screen_region_rgba(region.x, region.y, region.width, region.height)?.into_raw();
        let mut frame = gif::Frame::from_rgba_speed(w as u16, h as u16, &mut rgba, quality);
        frame.delay = delay_centis;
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

fn suggest_bitrate(w: usize, h: usize, fps: u32) -> u64 {
    // 屏幕内容码率经验值：每像素每帧约 0.08 bit，限制在 0.6–12 Mbps
    let raw = (w as u64 * h as u64 * fps as u64 * 8) / 100;
    raw.clamp(600_000, 12_000_000)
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
        assert!(b >= 600_000 && b <= 12_000_000);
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
        let mut muxer = Mp4Muxer::new(&mut cursor, w, h, fps).expect("创建 Mp4Muxer 失败");

        for i in 0..count {
            let mut rgba = vec![0u8; w * h * 4];
            for (p, px) in rgba.chunks_exact_mut(4).enumerate() {
                px[0] = (i as u8).wrapping_mul(9);
                px[1] = ((p / w) as u8).wrapping_mul(5);
                px[2] = 100;
                px[3] = 255;
            }
            let _ = muxer.push_rgba(&rgba).expect("编码帧失败");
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
        assert!(
            reader.read_sample(ids[0], 1).unwrap().is_some(),
            "应能读回首帧 sample"
        );
    }
}
