//! 内置播放引擎（MP4 / GIF，无音频）
//!
//! 为设置页「文件管理」提供纯 Rust 的离线预览能力（不依赖 ffmpeg 等外部程序）：
//! - `.mp4`：`mp4` 解析容器 + `openh264` 软件解码 H.264/AVC 视频轨；样本中的 AVCC（长度前缀 NAL）
//!   会转换为 Annex-B，并在 IDR/首帧前补入 avcC 中的 SPS/PPS，解码结果输出为 RGBA8 帧。
//! - `.gif`：`gif` 解码为 RGBA，按帧 rect / transparency / disposal 合成到完整画布后输出 RGBA8 帧。
//!
//! 线程模型：
//! - `PlaybackHandle::start` 只校验扩展名、文件可访问性并启动后台线程；解析、解码、节拍等待都在
//!   后台线程完成，UI 线程仅通过 `poll()` 非阻塞取事件，绝不在 UI 线程做重活。
//! - 帧经容量为 2 的有界通道传递；UI 卡顿时丢弃新帧而不是阻塞后台线程或无限积压。
//! - `stop()` / `Drop` 只置原子停止标志；线程在 5ms 粒度的睡眠/检查点尽快退出，不 join 等待，
//!   避免 UI 卡顿。终态事件（`Finished`/`Error`）在通道满时最多等待 [`TERMINAL_SEND_WAIT`]，
//!   之后放弃投递，保证停止响应性。
//! - 本模块不调用 egui；后台线程用 `catch_unwind` 兜底，解码器内部 panic 会转成 `Error` 事件。

use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use mp4::{MediaType, Mp4Reader};
use openh264::decoder::{DecodedYUV, Decoder, DecoderConfig, Flush};
use openh264::formats::YUVSource;

/// 播放事件通道容量：只保留少量在途帧，避免 UI 卡顿时内存堆积。
const FRAME_CHANNEL_CAPACITY: usize = 2;
/// 终态事件（Finished/Error）在通道满时的最长重试时间；超时后放弃投递，避免后台线程长期滞留。
const TERMINAL_SEND_WAIT: Duration = Duration::from_millis(1000);
/// 节拍等待 / 停止检查的最小睡眠粒度，决定 `stop()` 的响应速度上限。
const SLEEP_SLICE: Duration = Duration::from_millis(5);
/// GIF 画布上限（RGBA 字节数）：防止畸形或超大 GIF 一次性申请巨量内存。
const MAX_GIF_CANVAS_BYTES: usize = 256 * 1024 * 1024;

/// 解码出的一帧 RGBA8 图像。
#[derive(Debug, Clone)]
pub struct VideoFrame {
    /// 长度恒为 `width * height * 4` 的 RGBA8 像素数据。
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// 从 0 开始的帧序号（因 UI 卡顿被丢弃的帧不会回退序号）。
    pub index: u32,
    /// 总帧数；未知时为 0（GIF 目前为 0）。
    pub total: u32,
}

/// 后台播放线程 → UI 线程的事件。
#[derive(Debug)]
pub enum PlaybackEvent {
    Frame(VideoFrame),
    Finished,
    Error(String),
}

/// UI 侧持有的播放句柄：启动、轮询事件、停止。
pub struct PlaybackHandle {
    stop: Arc<AtomicBool>,
    rx: Receiver<PlaybackEvent>,
    /// 线程句柄仅用于在已结束时顺手回收；绝不阻塞 join，未结束时 drop 即 detach。
    worker: Option<JoinHandle<()>>,
}

impl PlaybackHandle {
    /// 启动后台播放。仅做轻量校验：扩展名、文件存在性、能否打开。
    ///
    /// 不支持的扩展名、文件不存在、路径不是文件、无权打开等会直接返回可读中文 `Err`；
    /// 文件内容损坏等解析/解码问题在后台线程中转为 `PlaybackEvent::Error`。
    pub fn start(path: &Path) -> Result<Self, String> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if ext != "mp4" && ext != "gif" {
            let shown = if ext.is_empty() {
                "未知类型".to_string()
            } else {
                format!(".{ext}")
            };
            return Err(format!(
                "不支持的文件类型：{shown}（仅支持播放 .mp4 视频与 .gif 动图）"
            ));
        }

        let meta = std::fs::metadata(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("文件不存在：{}", path.display())
            } else {
                format!("无法访问文件：{}（{e}）", path.display())
            }
        })?;
        if !meta.is_file() {
            return Err(format!("路径不是文件：{}", path.display()));
        }
        let file = File::open(path)
            .map_err(|e| format!("无法打开文件：{}（{e}）", path.display()))?;

        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = sync_channel::<PlaybackEvent>(FRAME_CHANNEL_CAPACITY);
        let stop_w = Arc::clone(&stop);
        let size = meta.len();
        let job_path = path.to_path_buf();
        let thread_name = format!("flashcap-playback-{ext}");

        let worker = spawn_worker(&thread_name, stop_w, tx, move |stop, tx| {
            if ext == "mp4" {
                play_mp4(file, &job_path, size, stop, tx)
            } else {
                play_gif(file, &job_path, stop, tx)
            }
        })
        .map_err(|e| format!("启动播放线程失败：{e}"))?;

        Ok(Self {
            stop,
            rx,
            worker: Some(worker),
        })
    }

    /// 非阻塞取出一个播放事件；当前没有事件时返回 `None`。
    pub fn poll(&mut self) -> Option<PlaybackEvent> {
        self.rx.try_recv().ok()
    }

    /// 请求停止播放（幂等）。立即返回，不等待后台线程结束，不会卡 UI。
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // 线程在下一个停止检查点（睡眠切片/解码帧之间）自退。若此刻已结束则顺手 join 回收，
        // 否则丢弃 JoinHandle 让线程 detach，绝不在这里阻塞等待。
        if let Some(worker) = self.worker.take()
            && worker.is_finished()
        {
            let _ = worker.join();
        }
    }
}

impl Drop for PlaybackHandle {
    fn drop(&mut self) {
        // 置停止标志即可；不 join，避免 UI 线程被正在解码的大帧拖住。
        // `worker` 字段随结构体销毁自动 detach，后台线程很快自退。
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// 启动后台线程的公共封装。
fn spawn_worker<F>(
    name: &str,
    stop: Arc<AtomicBool>,
    tx: SyncSender<PlaybackEvent>,
    job: F,
) -> std::io::Result<JoinHandle<()>>
where
    F: FnOnce(&AtomicBool, &SyncSender<PlaybackEvent>) -> Result<(), String> + Send + 'static,
{
    thread::Builder::new()
        .name(name.to_string())
        .spawn(move || run_worker(stop, tx, job))
}

/// 后台线程入口：执行播放任务、兜底 panic，并投递终态事件。
fn run_worker<F>(stop: Arc<AtomicBool>, tx: SyncSender<PlaybackEvent>, job: F)
where
    F: FnOnce(&AtomicBool, &SyncSender<PlaybackEvent>) -> Result<(), String>,
{
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&stop, &tx)));
    let event = match result {
        Ok(Ok(())) => PlaybackEvent::Finished,
        Ok(Err(e)) => PlaybackEvent::Error(e),
        Err(_) => PlaybackEvent::Error("播放线程异常中止（解码器内部错误）".to_string()),
    };
    send_terminal(&tx, &stop, event);
}

/// 发送帧事件。通道满时丢弃新帧（不阻塞），接收端已销毁或已停止时返回 `false` 让线程退出。
fn send_frame(tx: &SyncSender<PlaybackEvent>, stop: &AtomicBool, event: PlaybackEvent) -> bool {
    if stop.load(Ordering::Relaxed) {
        return false;
    }
    match tx.try_send(event) {
        Ok(()) => true,
        // UI 卡顿：有界通道已满，丢弃这一帧；播放节拍继续推进，不积压、不阻塞停止。
        Err(TrySendError::Full(_)) => true,
        Err(TrySendError::Disconnected(_)) => false,
    }
}

/// 投递终态事件（Finished/Error）。帧可以丢，但终态要尽量送到：
/// 通道满时短暂重试，等待 UI 取走积压帧；期间响应 stop，最长等待 [`TERMINAL_SEND_WAIT`]。
fn send_terminal(tx: &SyncSender<PlaybackEvent>, stop: &AtomicBool, event: PlaybackEvent) {
    if stop.load(Ordering::Relaxed) {
        return;
    }
    let deadline = Instant::now() + TERMINAL_SEND_WAIT;
    let mut pending = Some(event);
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Some(ev) = pending.take() else { return };
        match tx.try_send(ev) {
            Ok(()) => return,
            Err(TrySendError::Full(ev)) => pending = Some(ev),
            Err(TrySendError::Disconnected(_)) => return,
        }
        if Instant::now() >= deadline {
            return;
        }
        thread::sleep(SLEEP_SLICE);
    }
}

/// 可被停止标志打断的节拍等待：到达 `deadline` 返回 `true`；期间 stop 置位则返回 `false`。
fn sleep_until(deadline: Instant, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        thread::sleep((deadline - now).min(SLEEP_SLICE));
    }
}

// ---------------------------------------------------------------------------
// MP4：H.264/AVC 视频轨解码
// ---------------------------------------------------------------------------

/// 播放一个 MP4 文件（仅视频轨、无音频）。所有错误都转成可读中文信息返回给 UI。
fn play_mp4(
    file: File,
    path: &Path,
    size: u64,
    stop: &AtomicBool,
    tx: &SyncSender<PlaybackEvent>,
) -> Result<(), String> {
    if size == 0 {
        return Err(format!("文件为空，无法播放：{}", path.display()));
    }
    let mut reader = Mp4Reader::read_header(file, size)
        .map_err(|e| format!("解析 MP4 文件失败（{}，文件损坏或格式不受支持）：{e}", path.display()))?;

    // 选出 track_id 最小的 H.264 视频轨，即「首条视频轨」（忽略音频轨）。
    let mut chosen: Option<u32> = None;
    for (&id, track) in reader.tracks() {
        if matches!(track.media_type(), Ok(MediaType::H264))
            && chosen.map_or(true, |cur| id < cur)
        {
            chosen = Some(id);
        }
    }
    let Some(track_id) = chosen else {
        return Err(
            "MP4 中没有可播放的 H.264 视频轨（暂不支持 HEVC/VP9/AV1 编码或仅有音频的文件）"
                .to_string(),
        );
    };

    let (sps, pps, total, interval, nal_len_size) = {
        let track = reader
            .tracks()
            .get(&track_id)
            .ok_or_else(|| "MP4 视频轨读取失败".to_string())?;
        let total = track.sample_count();
        if total == 0 {
            return Err("MP4 视频轨中没有可解码的帧".to_string());
        }
        let sps = track
            .sequence_parameter_set()
            .map_err(|e| format!("MP4 缺少 H.264 SPS 参数：{e}"))?
            .to_vec();
        let pps = track
            .picture_parameter_set()
            .map_err(|e| format!("MP4 缺少 H.264 PPS 参数：{e}"))?
            .to_vec();
        let fps = effective_fps(track);
        let interval = Duration::from_secs_f64(1.0 / fps);
        // avcC 通常声明 4 字节长度前缀；若声明为 1~2 字节也按声明解析，避免误读。
        let nal_len_size = track
            .trak
            .mdia
            .minf
            .stbl
            .stsd
            .avc1
            .as_ref()
            .map(|avc1| (avc1.avcc.length_size_minus_one as usize + 1).clamp(1, 4))
            .unwrap_or(4);
        (sps, pps, total, interval, nal_len_size)
    };
    if sps.is_empty() || pps.is_empty() {
        return Err("MP4 的 H.264 参数集（SPS/PPS）为空，无法解码".to_string());
    }

    // 关闭自动 flush，逐 sample 解码后再在末尾统一 flush，行为更可预测（与 openh264 官方 mp4 示例一致）。
    let decoder_config = DecoderConfig::new().flush_after_decode(Flush::NoFlush);
    let mut decoder = Decoder::with_api_config(openh264::OpenH264API::from_source(), decoder_config)
        .map_err(|e| format!("初始化 H.264 解码器失败：{e}"))?;

    let mut annexb: Vec<u8> = Vec::new();
    let mut params_sent = false;
    let mut next_due: Option<Instant> = None;
    let mut emitted: u32 = 0;

    // 将一帧解码结果转 RGBA 并按节拍投递；返回 false 表示应结束播放（停止 / 接收端消失）。
    let mut emit_yuv = |yuv: &DecodedYUV<'_>| -> bool {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        // 首帧立即输出；后续帧等到目标播放时间点。若解码本身慢于节拍，则立刻输出并重置节拍基准，
        // 不追帧、不突发补帧。
        if let Some(due) = next_due
            && !sleep_until(due, stop)
        {
            return false;
        }
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let (w, h) = yuv.dimensions();
        let Some(len) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
            return false;
        };
        if w == 0 || h == 0 {
            return true;
        }
        let mut rgba = vec![0u8; len];
        // openh264 输出 I420；write_rgba8 要求目标缓冲长度严格等于 w*h*4（按实际输出尺寸分配）。
        yuv.write_rgba8(&mut rgba);
        let now = Instant::now();
        next_due = Some(now + interval);
        let frame = VideoFrame {
            rgba,
            width: w as u32,
            height: h as u32,
            index: emitted,
            total,
        };
        emitted = emitted.saturating_add(1);
        send_frame(tx, stop, PlaybackEvent::Frame(frame))
    };

    for sample_id in 1..=total {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Some(sample) = reader
            .read_sample(track_id, sample_id)
            .map_err(|e| format!("读取 MP4 第 {sample_id} 帧失败：{e}"))?
        else {
            // 轨道声明了更多 sample 但已读不到：按数据提前结束处理，已解出的帧照常播放。
            break;
        };
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }

        // 首帧 / IDR 前附 SPS/PPS；AVCC 长度前缀 NAL 转 Annex-B。
        let prepend_params = sample.is_sync || !params_sent;
        avcc_to_annexb(
            &sample.bytes,
            &sps,
            &pps,
            prepend_params,
            nal_len_size,
            &mut annexb,
        )?;
        if annexb.is_empty() {
            continue;
        }
        if prepend_params {
            params_sent = true;
        }

        match decoder.decode(&annexb) {
            Ok(Some(yuv)) => {
                if !emit_yuv(&yuv) {
                    return Ok(());
                }
            }
            // 需要更多数据才有输出（正常 H.264 无 B 帧录制文件不会走到这里）。
            Ok(None) => {}
            Err(e) => {
                return Err(format!("H.264 解码失败（第 {sample_id} 帧）：{e}"));
            }
        }
    }

    // 收尾：刷出可能滞留在解码器中的延迟帧（无 B 帧的录制文件通常为空）。
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    match decoder.flush_remaining() {
        Ok(remaining) => {
            for yuv in &remaining {
                if !emit_yuv(yuv) {
                    return Ok(());
                }
            }
        }
        // 收尾 flush 失败不影响已经解码并投递的帧，仍按正常结束处理。
        Err(_) => {}
    }
    Ok(())
}

/// 计算播放帧率：优先用 `Mp4Track::frame_rate()`；极短视频它可能返回 0 或异常，
/// 此时用「sample 数 / 轨道时长」推导，再退回 30fps。
fn effective_fps(track: &mp4::Mp4Track) -> f64 {
    let raw = track.frame_rate();
    if raw.is_finite() && raw >= 1.0 {
        return raw.min(120.0);
    }
    let secs = track.duration().as_secs_f64();
    let count = track.sample_count() as f64;
    if secs > 0.0 && count > 0.0 {
        let derived = count / secs;
        if derived.is_finite() && derived > 0.0 {
            return derived.clamp(0.1, 120.0);
        }
    }
    30.0
}

/// 去掉 NAL 前可能存在的 Annex-B 起始码（`00 00 01` / `00 00 00 01`），返回裸 NAL。
fn strip_start_code(nal: &[u8]) -> &[u8] {
    if nal.len() >= 4 && nal[0] == 0 && nal[1] == 0 && nal[2] == 0 && nal[3] == 1 {
        &nal[4..]
    } else if nal.len() >= 3 && nal[0] == 0 && nal[1] == 0 && nal[2] == 1 {
        &nal[3..]
    } else {
        nal
    }
}

/// 把一个裸 NAL 以 4 字节 Annex-B 起始码追加到 `out`。
fn push_annexb_nal(out: &mut Vec<u8>, nal: &[u8]) {
    let raw = strip_start_code(nal);
    if raw.is_empty() {
        return;
    }
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend_from_slice(raw);
}

/// 将 MP4 sample 中的 AVCC 数据（`length_size` 字节大端长度前缀 + NAL）转换为 Annex-B；
/// `prepend_params` 为真时先写入 SPS/PPS。
fn avcc_to_annexb(
    sample: &[u8],
    sps: &[u8],
    pps: &[u8],
    prepend_params: bool,
    nal_len_size: usize,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    out.clear();
    let len_size = nal_len_size.clamp(1, 4);
    if prepend_params {
        push_annexb_nal(out, sps);
        push_annexb_nal(out, pps);
    }
    let mut pos = 0usize;
    while pos < sample.len() {
        if pos + len_size > sample.len() {
            return Err(format!(
                "MP4 视频样本损坏：NAL 长度前缀不完整（偏移 {pos}，总长 {}）",
                sample.len()
            ));
        }
        let mut len = 0usize;
        for &b in &sample[pos..pos + len_size] {
            len = (len << 8) | usize::from(b);
        }
        pos += len_size;
        if len == 0 {
            continue;
        }
        if pos + len > sample.len() {
            return Err(format!(
                "MP4 视频样本损坏：NAL 单元长度越界（声明 {len} 字节，剩余 {}）",
                sample.len() - pos
            ));
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&sample[pos..pos + len]);
        pos += len;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// GIF：逐帧解码 + 画布合成
// ---------------------------------------------------------------------------

/// GIF 上一帧的 disposal 信息：在绘制下一帧之前应用到画布。
struct PendingDisposal {
    method: gif::DisposalMethod,
    /// 上一帧实际绘制到画布上的裁剪后区域 `(x, y, w, h)`；越界时为 `None`。
    rect: Option<(usize, usize, usize, usize)>,
    /// 仅 `Previous` 使用：绘制上一帧之前该区域的画布快照。
    backup: Option<Vec<u8>>,
}

/// 播放一个 GIF：按 `delay * 10ms` 节拍逐帧输出完整画布 RGBA。
/// 只播放一遍；`total` 固定为 0（GIF 帧数在流式解码结束前未知）。
fn play_gif(
    file: File,
    path: &Path,
    stop: &AtomicBool,
    tx: &SyncSender<PlaybackEvent>,
) -> Result<(), String> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options
        .read_info(file)
        .map_err(|e| format!("解析 GIF 文件失败（{}，文件损坏或不是 GIF）：{e}", path.display()))?;

    let canvas_w = decoder.width() as usize;
    let canvas_h = decoder.height() as usize;
    if canvas_w == 0 || canvas_h == 0 {
        return Err("GIF 画布尺寸无效（宽或高为 0）".to_string());
    }
    let canvas_bytes = canvas_w
        .checked_mul(canvas_h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "GIF 画布尺寸过大，无法播放".to_string())?;
    if canvas_bytes > MAX_GIF_CANVAS_BYTES {
        return Err(format!(
            "GIF 尺寸过大（{canvas_w}×{canvas_h}），暂不支持播放"
        ));
    }
    // 画布初始为全透明；本应用录制的 GIF 为全幅不透明帧，不依赖背景色。
    let mut canvas = vec![0u8; canvas_bytes];
    let mut pending: Option<PendingDisposal> = None;
    let mut next_due: Option<Instant> = None;
    let mut index: u32 = 0;

    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let frame = match decoder.read_next_frame() {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(e) => {
                return Err(format!(
                    "GIF 解码失败（第 {} 帧）：{e}",
                    index.saturating_add(1)
                ));
            }
        };
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }

        // 1) 应用上一帧的 disposal（Background 清空 / Previous 恢复快照）。
        if let Some(disposal) = pending.take() {
            apply_disposal(&mut canvas, canvas_w, disposal);
        }

        // 2) 当前帧相对画布的裁剪区域（帧 rect 可能越界，按画布裁剪）。
        let fw = frame.width as usize;
        let fh = frame.height as usize;
        let frame_bytes = fw
            .checked_mul(fh)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| "GIF 帧尺寸异常".to_string())?;
        let buf: &[u8] = &frame.buffer[..];
        if buf.len() < frame_bytes {
            return Err(format!(
                "GIF 第 {} 帧数据长度异常（期望 {frame_bytes}，实际 {}）",
                index.saturating_add(1),
                buf.len()
            ));
        }
        let left = frame.left as usize;
        let top = frame.top as usize;
        let x_start = left.min(canvas_w);
        let y_start = top.min(canvas_h);
        let x_end = left.saturating_add(fw).min(canvas_w);
        let y_end = top.saturating_add(fh).min(canvas_h);
        let clipped = if x_start < x_end && y_start < y_end {
            Some((x_start, y_start, x_end - x_start, y_end - y_start))
        } else {
            None
        };

        // 3) Previous 帧需要提前备份将被覆盖的画布区域，供下一帧前恢复。
        let backup = if matches!(frame.dispose, gif::DisposalMethod::Previous) {
            clipped.map(|(x, y, w, h)| copy_rect(&canvas, canvas_w, x, y, w, h))
        } else {
            None
        };

        // 4) 把帧局部 RGBA 合成到画布：透明像素（alpha=0）保留画布原内容。
        if let Some((x0, y0, w, h)) = clipped {
            for dy in 0..h {
                let sy = y_start + dy - top;
                let src_row = sy * fw;
                let dst_row = (y0 + dy) * canvas_w;
                for dx in 0..w {
                    let sx = x_start + dx - left;
                    let src = (src_row + sx) * 4;
                    if buf[src + 3] == 0 {
                        continue;
                    }
                    let dst = (dst_row + x0 + dx) * 4;
                    canvas[dst..dst + 4].copy_from_slice(&buf[src..src + 4]);
                }
            }
        }

        // 5) 记录本帧 disposal，并计算本帧应显示的时长。
        let delay_ms = u64::from(frame.delay) * 10;
        let dispose = frame.dispose;
        pending = Some(PendingDisposal {
            method: dispose,
            rect: clipped,
            backup,
        });

        // 6) 首帧立即输出；后续帧等到上一帧的显示时长结束。解码慢于节拍时立即输出并重置基准，不追帧。
        if let Some(due) = next_due
            && !sleep_until(due, stop)
        {
            return Ok(());
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let now = Instant::now();
        next_due = Some(now + Duration::from_millis(delay_ms));
        let rgba = canvas.clone();
        let event = PlaybackEvent::Frame(VideoFrame {
            rgba,
            width: canvas_w as u32,
            height: canvas_h as u32,
            index,
            total: 0,
        });
        index = index.saturating_add(1);
        if !send_frame(tx, stop, event) {
            return Ok(());
        }
    }

    Ok(())
}

/// 应用上一帧的 disposal 到画布。
fn apply_disposal(canvas: &mut [u8], canvas_w: usize, disposal: PendingDisposal) {
    let Some((x0, y0, w, h)) = disposal.rect else {
        return;
    };
    match disposal.method {
        // Background：恢复为背景色；这里无背景色信息，按透明处理（本应用 GIF 不依赖背景色）。
        gif::DisposalMethod::Background => {
            for row in 0..h {
                let start = ((y0 + row) * canvas_w + x0) * 4;
                canvas[start..start + w * 4].fill(0);
            }
        }
        // Previous：恢复绘制该帧之前的画布快照。
        gif::DisposalMethod::Previous => {
            if let Some(backup) = disposal.backup
                && backup.len() == w * h * 4
            {
                for row in 0..h {
                    let dst = ((y0 + row) * canvas_w + x0) * 4;
                    let src = row * w * 4;
                    canvas[dst..dst + w * 4].copy_from_slice(&backup[src..src + w * 4]);
                }
            }
        }
        // Any / Keep：保留当前画布内容。
        _ => {}
    }
}

/// 复制画布上 `(x0, y0, w, h)` 区域到紧凑的 RGBA 缓冲（用于 Previous disposal 恢复）。
fn copy_rect(canvas: &[u8], canvas_w: usize, x0: usize, y0: usize, w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        let start = ((y0 + row) * canvas_w + x0) * 4;
        out.extend_from_slice(&canvas[start..start + w * 4]);
    }
    out
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::thread;
    use std::time::{Duration, Instant};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    /// 测试临时目录，Drop 时自动清理。
    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(tag: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "flashcap-playback-{tag}-{}-{seq}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("创建测试临时目录失败");
            Self { path }
        }

        fn join(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    struct Collected {
        frames: Vec<VideoFrame>,
        times: Vec<Instant>,
        finished: bool,
        errors: Vec<String>,
    }

    /// 轮询事件直到 Finished / Error / 超时。
    fn collect_events(handle: &mut PlaybackHandle, timeout: Duration) -> Collected {
        let deadline = Instant::now() + timeout;
        let mut out = Collected {
            frames: Vec::new(),
            times: Vec::new(),
            finished: false,
            errors: Vec::new(),
        };
        while Instant::now() < deadline {
            match handle.poll() {
                Some(PlaybackEvent::Frame(frame)) => {
                    out.times.push(Instant::now());
                    out.frames.push(frame);
                }
                Some(PlaybackEvent::Finished) => {
                    out.finished = true;
                    break;
                }
                Some(PlaybackEvent::Error(err)) => {
                    out.errors.push(err);
                    break;
                }
                None => thread::sleep(Duration::from_millis(2)),
            }
        }
        out
    }

    fn test_fourcc(s: &str) -> mp4::FourCC {
        s.parse::<mp4::FourCC>().expect("非法 fourcc")
    }

    /// 自包含的测试用 MP4 生成器：openH264 编码 → MP4 封装（AVCC + avcC）。
    /// 与 `core::recorder` 的 `Mp4Muxer` 保持相同封装方式（4 字节大端 NAL 长度前缀）。
    fn write_test_mp4(
        path: &std::path::Path,
        width: usize,
        height: usize,
        fps: u32,
        count: u32,
    ) -> Result<(), String> {
        use openh264::encoder::{
            BitRate, Encoder, EncoderConfig, FrameRate, FrameType, RateControlMode, UsageType,
        };
        use openh264::formats::{RgbaSliceU8, YUVBuffer};

        let bitrate = ((width * height * fps as usize * 8) / 100).clamp(600_000, 12_000_000) as u32;
        let config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .usage_type(UsageType::ScreenContentRealTime)
            .adaptive_quantization(false)
            .background_detection(false)
            .rate_control_mode(RateControlMode::Bufferbased)
            .skip_frames(false);
        let mut encoder =
            Encoder::with_api_config(openh264::OpenH264API::from_source(), config)
                .map_err(|e| format!("初始化测试编码器失败：{e}"))?;

        let mp4_cfg = mp4::Mp4Config {
            major_brand: test_fourcc("isom"),
            minor_version: 512,
            compatible_brands: vec![
                test_fourcc("isom"),
                test_fourcc("iso2"),
                test_fourcc("avc1"),
                test_fourcc("mp41"),
            ],
            timescale: 1000,
        };
        let file = File::create(path).map_err(|e| format!("创建测试 MP4 失败：{e}"))?;
        let mut writer = mp4::Mp4Writer::write_start(std::io::BufWriter::new(file), &mp4_cfg)
            .map_err(|e| format!("初始化测试 MP4 封装失败：{e}"))?;

        let frame_dur = (1000u64 / fps.max(1) as u64).max(1) as u32;
        let mut sps: Option<Vec<u8>> = None;
        let mut pps: Option<Vec<u8>> = None;
        let mut track_added = false;
        let mut written = 0u64;

        for i in 0..count {
            let mut rgba = vec![0u8; width * height * 4];
            // 首帧纯红（用于校验解码像素确实来自码流），后续帧交替蓝/绿。
            let (r, g, b) = if i == 0 {
                (230u8, 30u8, 30u8)
            } else if i % 2 == 0 {
                (30u8, 30u8, 230u8)
            } else {
                (30u8, 200u8, 60u8)
            };
            for px in rgba.chunks_exact_mut(4) {
                px.copy_from_slice(&[r, g, b, 255]);
            }

            let src = RgbaSliceU8::new(&rgba, (width, height));
            let yuv = YUVBuffer::from_rgba8_source(src);
            let encoded = encoder
                .encode(&yuv)
                .map_err(|e| format!("测试 H.264 编码失败：{e}"))?;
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
                    let raw = strip_start_code(nal);
                    if raw.is_empty() {
                        continue;
                    }
                    match raw[0] & 0x1F {
                        7 => sps = Some(raw.to_vec()),
                        8 => pps = Some(raw.to_vec()),
                        _ => {}
                    }
                    avcc.extend_from_slice(&(raw.len() as u32).to_be_bytes());
                    avcc.extend_from_slice(raw);
                }
            }
            if avcc.is_empty() {
                continue;
            }

            if !track_added {
                let (Some(s), Some(p)) = (sps.as_ref(), pps.as_ref()) else {
                    return Err("测试编码未生成 SPS/PPS".to_string());
                };
                let avc = mp4::AvcConfig {
                    width: width as u16,
                    height: height as u16,
                    seq_param_set: s.clone(),
                    pic_param_set: p.clone(),
                };
                let track = mp4::TrackConfig {
                    track_type: mp4::TrackType::Video,
                    timescale: 1000,
                    language: "und".to_string(),
                    media_conf: mp4::MediaConfig::AvcConfig(avc),
                };
                writer
                    .add_track(&track)
                    .map_err(|e| format!("测试添加 MP4 视频轨失败：{e}"))?;
                track_added = true;
            }

            let sample = mp4::Mp4Sample {
                start_time: written * frame_dur as u64,
                duration: frame_dur,
                rendering_offset: 0,
                is_sync,
                bytes: mp4::Bytes::from(avcc),
            };
            writer
                .write_sample(1, &sample)
                .map_err(|e| format!("测试写入 MP4 帧失败：{e}"))?;
            written += 1;
        }

        writer
            .write_end()
            .map_err(|e| format!("测试收尾 MP4 失败：{e}"))?;
        if written == 0 {
            return Err("测试 MP4 未写入任何帧".to_string());
        }
        Ok(())
    }

    /// 自包含的测试用 GIF 生成器：每帧一种纯色（全幅帧）。
    fn write_test_gif(
        path: &std::path::Path,
        width: u16,
        height: u16,
        colors: &[(u8, u8, u8)],
        delay_centis: u16,
    ) -> Result<(), String> {
        let file = File::create(path).map_err(|e| format!("创建测试 GIF 失败：{e}"))?;
        let mut encoder =
            gif::Encoder::new(std::io::BufWriter::new(file), width, height, &[])
                .map_err(|e| format!("初始化测试 GIF 编码器失败：{e}"))?;
        encoder
            .set_repeat(gif::Repeat::Infinite)
            .map_err(|e| format!("设置测试 GIF 循环失败：{e}"))?;
        for &(r, g, b) in colors {
            let mut rgba = vec![0u8; width as usize * height as usize * 4];
            for px in rgba.chunks_exact_mut(4) {
                px.copy_from_slice(&[r, g, b, 255]);
            }
            let mut frame = gif::Frame::from_rgba_speed(width, height, &mut rgba, 10);
            frame.delay = delay_centis;
            encoder
                .write_frame(&frame)
                .map_err(|e| format!("写入测试 GIF 帧失败：{e}"))?;
        }
        Ok(())
    }

    /// 内部辅助：AVCC → Annex-B 转换（含残缺/越界保护）。
    #[test]
    fn avcc_to_annexb_converts_and_prepends_params() {
        let sps = [0x67u8, 0x42, 0x00, 0x1f];
        let pps = [0x68u8, 0xce, 0x3c, 0x80];
        let idr = [0x65u8, 0x88, 0x84, 0x00];
        let mut sample = Vec::new();
        sample.extend_from_slice(&(idr.len() as u32).to_be_bytes());
        sample.extend_from_slice(&idr);

        let mut out = Vec::new();
        avcc_to_annexb(&sample, &sps, &pps, true, 4, &mut out).expect("转换应成功");
        let mut expected = Vec::new();
        expected.extend_from_slice(&[0, 0, 0, 1]);
        expected.extend_from_slice(&sps);
        expected.extend_from_slice(&[0, 0, 0, 1]);
        expected.extend_from_slice(&pps);
        expected.extend_from_slice(&[0, 0, 0, 1]);
        expected.extend_from_slice(&idr);
        assert_eq!(out, expected);

        // 不附参数集：只含 NAL 本身
        avcc_to_annexb(&sample, &sps, &pps, false, 4, &mut out).expect("转换应成功");
        assert_eq!(out, [0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00]);

        // 长度前缀残缺 / NAL 越界应返回 Err 而不是 panic
        assert!(avcc_to_annexb(&[0, 0, 0], &sps, &pps, false, 4, &mut out).is_err());
        assert!(
            avcc_to_annexb(&[0, 0, 0, 9, 0x65], &sps, &pps, false, 4, &mut out).is_err()
        );
    }

    #[test]
    fn mp4_playback_emits_frames_and_finished() {
        let dir = TestDir::new("mp4");
        let path = dir.join("sample.mp4");
        let (w, h, fps, count) = (64usize, 48usize, 20u32, 6u32);
        write_test_mp4(&path, w, h, fps, count).expect("生成测试 MP4 失败");

        let mut handle = PlaybackHandle::start(&path).expect("启动 MP4 播放失败");
        let collected = collect_events(&mut handle, Duration::from_secs(15));

        assert!(
            collected.errors.is_empty(),
            "MP4 播放不应产生 Error：{:?}",
            collected.errors
        );
        assert!(collected.finished, "MP4 播放结束应收到 Finished");
        assert!(
            !collected.frames.is_empty(),
            "MP4 播放应至少解出一帧（实际 0 帧）"
        );
        assert_eq!(
            collected.frames.len() as u32,
            count,
            "应解出与写入数量一致的帧"
        );

        for (i, frame) in collected.frames.iter().enumerate() {
            assert_eq!(frame.index, i as u32, "帧序号应从 0 递增");
            assert_eq!(frame.total, count, "total 应为视频轨 sample 总数");
            assert_eq!(
                (frame.width, frame.height),
                (w as u32, h as u32),
                "解码帧尺寸应与编码尺寸一致"
            );
            assert_eq!(
                frame.rgba.len(),
                w * h * 4,
                "RGBA 缓冲长度应为 width*height*4"
            );
            assert_eq!(frame.rgba[3], 255, "解码帧 alpha 应为不透明");
        }

        // 首帧编码为纯红，解码结果应确实接近红色（不是黑帧/错位数据）。
        let first = &collected.frames[0];
        assert!(
            first.rgba[0] > 150 && first.rgba[1] < 100 && first.rgba[2] < 100,
            "首帧应解码为接近纯红，实际首像素 = {:?}",
            &first.rgba[..4]
        );

        // fps 节拍：20fps => 帧间隔约 50ms（允许调度抖动，只做宽松下限断言）。
        let gap = collected.times[1].duration_since(collected.times[0]);
        assert!(
            gap >= Duration::from_millis(25),
            "帧间应按 fps 节拍播放，实际间隔 {gap:?}"
        );
    }

    #[test]
    fn gif_playback_emits_frames_and_finished() {
        let dir = TestDir::new("gif");
        let path = dir.join("sample.gif");
        let (w, h) = (16u16, 12u16);
        write_test_gif(&path, w, h, &[(230, 30, 30), (30, 30, 230)], 5)
            .expect("生成测试 GIF 失败");

        let mut handle = PlaybackHandle::start(&path).expect("启动 GIF 播放失败");
        let collected = collect_events(&mut handle, Duration::from_secs(10));

        assert!(
            collected.errors.is_empty(),
            "GIF 播放不应产生 Error：{:?}",
            collected.errors
        );
        assert!(collected.finished, "GIF 播放结束应收到 Finished");
        assert_eq!(collected.frames.len(), 2, "2 帧 GIF 应输出 2 帧");

        for (i, frame) in collected.frames.iter().enumerate() {
            assert_eq!(frame.index, i as u32, "帧序号应从 0 递增");
            assert_eq!(frame.total, 0, "GIF 总帧数未知，total 应为 0");
            assert_eq!((frame.width, frame.height), (w as u32, h as u32));
            assert_eq!(frame.rgba.len(), w as usize * h as usize * 4);
        }

        let f0 = &collected.frames[0];
        assert!(
            f0.rgba[0] > 180 && f0.rgba[1] < 80 && f0.rgba[2] < 80,
            "GIF 首帧应为红色，实际首像素 = {:?}",
            &f0.rgba[..4]
        );
        let f1 = &collected.frames[1];
        assert!(
            f1.rgba[2] > 180 && f1.rgba[0] < 80 && f1.rgba[1] < 80,
            "GIF 第二帧应为蓝色，实际首像素 = {:?}",
            &f1.rgba[..4]
        );

        // delay=5（10ms 单位）=> 50ms 帧间隔。
        let gap = collected.times[1].duration_since(collected.times[0]);
        assert!(
            gap >= Duration::from_millis(30),
            "GIF 帧间隔应遵循 delay*10ms，实际 {gap:?}"
        );
    }

    /// 验证 GIF 合成：帧 rect 偏移、透明像素保留画布、Background 清空、Previous 恢复快照。
    #[test]
    fn gif_rect_transparency_and_disposal_are_composited() {
        use std::borrow::Cow;

        let dir = TestDir::new("gif-compose");
        let path = dir.join("compose.gif");
        let (w, h) = (4u16, 4u16);
        // 全局调色板：0 黑（作透明索引）、1 红、2 绿、3 蓝。
        let palette: &[u8] = &[
            0, 0, 0, // 0
            255, 0, 0, // 1 红
            0, 255, 0, // 2 绿
            0, 0, 255, // 3 蓝
        ];
        {
            let file = File::create(&path).expect("创建合成测试 GIF 失败");
            let mut enc = gif::Encoder::new(std::io::BufWriter::new(file), w, h, palette)
                .expect("初始化合成测试 GIF 编码器失败");
            enc.set_repeat(gif::Repeat::Infinite)
                .expect("设置合成测试 GIF 循环失败");

            // 帧 0：整幅红；dispose=Background（下一帧前应整幅清空）。
            let mut f0 = gif::Frame::default();
            f0.width = w;
            f0.height = h;
            f0.buffer = Cow::Borrowed(&[1u8; 16]);
            f0.delay = 2;
            f0.dispose = gif::DisposalMethod::Background;
            enc.write_frame(&f0).expect("写 GIF 帧 0 失败");

            // 帧 1：偏移到 (1,1) 的 2x2 帧，局部 (0,0) 透明、其余绿；dispose=Keep。
            let mut f1 = gif::Frame::default();
            f1.width = 2;
            f1.height = 2;
            f1.left = 1;
            f1.top = 1;
            f1.buffer = Cow::Borrowed(&[0u8, 2, 2, 2]);
            f1.transparent = Some(0);
            f1.delay = 2;
            f1.dispose = gif::DisposalMethod::Keep;
            enc.write_frame(&f1).expect("写 GIF 帧 1 失败");

            // 帧 2：整幅蓝；dispose=Previous（下一帧前恢复到帧 1 结束时的画布）。
            let mut f2 = gif::Frame::default();
            f2.width = w;
            f2.height = h;
            f2.buffer = Cow::Borrowed(&[3u8; 16]);
            f2.delay = 2;
            f2.dispose = gif::DisposalMethod::Previous;
            enc.write_frame(&f2).expect("写 GIF 帧 2 失败");

            // 帧 3：(0,0) 处 1x1 红点；dispose=Keep。
            let mut f3 = gif::Frame::default();
            f3.width = 1;
            f3.height = 1;
            f3.buffer = Cow::Borrowed(&[1u8]);
            f3.delay = 2;
            f3.dispose = gif::DisposalMethod::Keep;
            enc.write_frame(&f3).expect("写 GIF 帧 3 失败");
        }

        let mut handle = PlaybackHandle::start(&path).expect("启动合成测试 GIF 播放失败");
        let collected = collect_events(&mut handle, Duration::from_secs(10));

        assert!(
            collected.errors.is_empty(),
            "GIF 合成播放不应产生 Error：{:?}",
            collected.errors
        );
        assert!(collected.finished, "应收到 Finished");
        assert_eq!(collected.frames.len(), 4, "4 帧 GIF 应输出 4 帧");

        let pw = w as usize;
        let px = |frame: &VideoFrame, x: usize, y: usize| -> [u8; 4] {
            let i = (y * pw + x) * 4;
            [
                frame.rgba[i],
                frame.rgba[i + 1],
                frame.rgba[i + 2],
                frame.rgba[i + 3],
            ]
        };
        let red = [255u8, 0, 0, 255];
        let green = [0u8, 255, 0, 255];
        let blue = [0u8, 0, 255, 255];

        // 帧 0：整幅红。
        assert_eq!(px(&collected.frames[0], 0, 0), red);
        assert_eq!(px(&collected.frames[0], 3, 3), red);

        // 帧 1：帧 0 的 Background 已清空整幅画布；2x2 只画在 (1,1) 起，透明像素保留透明。
        let f1 = &collected.frames[1];
        assert_eq!(px(f1, 0, 0)[3], 0, "Background 清空后其余区域应透明");
        assert_eq!(px(f1, 1, 1)[3], 0, "帧内透明像素应保留画布（透明）");
        assert_eq!(px(f1, 2, 1), green, "帧 rect 偏移应正确合成 (2,1)");
        assert_eq!(px(f1, 1, 2), green, "帧 rect 偏移应正确合成 (1,2)");
        assert_eq!(px(f1, 2, 2), green, "帧 rect 偏移应正确合成 (2,2)");
        assert_eq!(px(f1, 3, 3)[3], 0, "帧 rect 之外应保持透明");

        // 帧 2：整幅蓝。
        assert_eq!(px(&collected.frames[2], 0, 0), blue);
        assert_eq!(px(&collected.frames[2], 3, 3), blue);

        // 帧 3：Previous 恢复帧 1 结束时的画布，再叠加 (0,0) 红点。
        let f3 = &collected.frames[3];
        assert_eq!(px(f3, 0, 0), red, "帧 3 应在 (0,0) 画红点");
        assert_eq!(px(f3, 2, 1), green, "Previous 应恢复帧 1 的绿色像素 (2,1)");
        assert_eq!(px(f3, 1, 2), green, "Previous 应恢复帧 1 的绿色像素 (1,2)");
        assert_eq!(px(f3, 2, 2), green, "Previous 应恢复帧 1 的绿色像素 (2,2)");
        assert_eq!(px(f3, 1, 1)[3], 0, "帧 1 的透明像素恢复后仍应透明");
        assert_eq!(px(f3, 3, 3)[3], 0, "帧 2 的蓝色应被 Previous 撤销");
    }

    #[test]
    fn unsupported_extension_and_missing_file_return_err() {
        let dir = TestDir::new("err");
        let txt = dir.join("notes.txt");
        std::fs::write(&txt, b"not playable").expect("写临时文件失败");
        let err = PlaybackHandle::start(&txt)
            .err()
            .expect("不支持的扩展名应返回 Err");
        assert!(
            err.contains("不支持") || err.contains("仅支持"),
            "错误信息应可读，实际：{err}"
        );

        let missing = dir.join("missing.mp4");
        let err = PlaybackHandle::start(&missing)
            .err()
            .expect("不存在的文件应返回 Err");
        assert!(err.contains("不存在"), "错误信息应可读，实际：{err}");

        let dir_path = dir.join("folder.mp4");
        std::fs::create_dir_all(&dir_path).expect("创建临时子目录失败");
        let err = PlaybackHandle::start(&dir_path)
            .err()
            .expect("目录路径应返回 Err");
        assert!(err.contains("不是文件"), "错误信息应可读，实际：{err}");
    }

    #[test]
    fn corrupt_mp4_reports_error_event_without_panic() {
        let dir = TestDir::new("bad");
        let path = dir.join("broken.mp4");
        std::fs::write(&path, b"this is definitely not an mp4 file")
            .expect("写损坏 MP4 失败");

        let mut handle = PlaybackHandle::start(&path).expect("扩展名合法时应先成功启动");
        let collected = collect_events(&mut handle, Duration::from_secs(5));

        assert!(collected.frames.is_empty(), "损坏文件不应输出帧");
        assert!(!collected.finished, "损坏文件不应收到 Finished");
        assert_eq!(
            collected.errors.len(),
            1,
            "损坏的 MP4 应产生一条 Error 事件，实际：{:?}",
            collected.errors
        );
        assert!(!collected.errors[0].is_empty(), "Error 信息不应为空");
    }

    #[test]
    fn stop_is_fast_idempotent_and_silences_worker() {
        let dir = TestDir::new("stop");
        let path = dir.join("long.mp4");
        // 10fps × 12 帧 ≈ 1.2s，确保 stop 时播放尚未自然结束。
        write_test_mp4(&path, 48, 32, 10, 12).expect("生成测试 MP4 失败");

        let mut handle = PlaybackHandle::start(&path).expect("启动 MP4 播放失败");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut got_first = false;
        while Instant::now() < deadline {
            match handle.poll() {
                Some(PlaybackEvent::Frame(_)) => {
                    got_first = true;
                    break;
                }
                Some(PlaybackEvent::Error(e)) => panic!("播放出现错误：{e}"),
                Some(PlaybackEvent::Finished) => panic!("长视频不应在首帧前结束"),
                None => thread::sleep(Duration::from_millis(2)),
            }
        }
        assert!(got_first, "应能收到首帧");

        let t0 = Instant::now();
        handle.stop();
        handle.stop(); // 幂等：重复调用不 panic、不阻塞
        let stop_cost = t0.elapsed();
        assert!(
            stop_cost < Duration::from_millis(50),
            "stop() 应快速返回，不阻塞 UI（实际 {stop_cost:?}）"
        );

        // 给可能已在途的帧一点时间落地并清空，再确认后台线程彻底安静（不再有 Frame/Finished）。
        thread::sleep(Duration::from_millis(80));
        while handle.poll().is_some() {}
        thread::sleep(Duration::from_millis(150));
        assert!(
            handle.poll().is_none(),
            "stop() 后后台线程不应再产生任何事件"
        );
    }

    #[test]
    fn drop_without_stop_stops_worker() {
        let dir = TestDir::new("drop");
        let path = dir.join("long.mp4");
        write_test_mp4(&path, 48, 32, 10, 12).expect("生成测试 MP4 失败");

        let mut handle = PlaybackHandle::start(&path).expect("启动 MP4 播放失败");
        // 等到首帧出现（线程已进入播放节拍），再直接 drop 句柄。
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if matches!(handle.poll(), Some(PlaybackEvent::Frame(_))) {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        drop(handle);
        // 无 panic、无阻塞即可；后台线程在停止标志/接收端断开后自行退出。
        thread::sleep(Duration::from_millis(100));
    }
}
