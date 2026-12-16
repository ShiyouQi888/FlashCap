use crate::core::annotation::PixelRect;
use crate::core::state::CaptureMode;
use crate::platform::windows_util::{
    get_cursor_screen_pos, get_dwm_extended_frame_bounds, is_current_process_elevated,
    is_pid_elevated,
};
use image::{Rgba, RgbaImage, imageops};
use std::sync::Arc;
use xcap::{Monitor, Window};

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub id: u32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
    pub is_primary: bool,
}

#[derive(Debug, Clone)]
pub struct WindowRectInfo {
    pub title: String,
    pub app_name: String,
    pub rect: PixelRect,
    #[allow(dead_code)]
    pub pid: u32,
    pub is_elevated: bool,
}

pub struct CaptureSnapshot {
    pub virtual_rect: PixelRect,
    pub monitors: Vec<MonitorInfo>,
    pub windows: Vec<WindowRectInfo>,
    pub image: Arc<RgbaImage>,
    pub has_elevated_window_warning: bool,
}

pub fn capture_desktop_snapshot(
    mode: CaptureMode,
    fullscreen_all_monitors: bool,
    include_window_shadow: bool,
) -> Result<CaptureSnapshot, String> {
    let all_monitors = Monitor::all().map_err(|e| format!("枚举显示器失败: {e}"))?;
    if all_monitors.is_empty() {
        return Err("未检测到可用显示器".to_string());
    }

    let cursor_pos = get_cursor_screen_pos();
    let target_monitors: Vec<&Monitor> =
        if mode == CaptureMode::FullScreen && !fullscreen_all_monitors {
            if let Some((cx, cy)) = cursor_pos {
                let matched: Vec<&Monitor> = all_monitors
                    .iter()
                    .filter(|m| {
                        let mx = m.x().unwrap_or(0);
                        let my = m.y().unwrap_or(0);
                        let mw = m.width().unwrap_or(0) as i32;
                        let mh = m.height().unwrap_or(0) as i32;
                        cx >= mx && cx < mx + mw && cy >= my && cy < my + mh
                    })
                    .collect();
                if matched.is_empty() {
                    all_monitors.iter().take(1).collect()
                } else {
                    matched
                }
            } else {
                all_monitors.iter().take(1).collect()
            }
        } else {
            all_monitors.iter().collect()
        };

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    let mut monitor_infos = Vec::with_capacity(target_monitors.len());
    let mut captured_parts = Vec::with_capacity(target_monitors.len());

    for m in &target_monitors {
        let mx = m.x().unwrap_or(0);
        let my = m.y().unwrap_or(0);
        let mw = m.width().unwrap_or(1);
        let mh = m.height().unwrap_or(1);
        let scale = m.scale_factor().unwrap_or(1.0);
        let is_primary = m.is_primary().unwrap_or(false);
        let name = m.name().unwrap_or_else(|_| "Monitor".to_string());
        let id = m.id().unwrap_or(0);

        min_x = min_x.min(mx);
        min_y = min_y.min(my);
        max_x = max_x.max(mx + mw as i32);
        max_y = max_y.max(my + mh as i32);

        let img = m
            .capture_image()
            .map_err(|e| format!("捕获显示器「{name}」失败: {e}"))?;

        monitor_infos.push(MonitorInfo {
            id,
            name,
            x: mx,
            y: my,
            width: mw,
            height: mh,
            scale_factor: scale,
            is_primary,
        });
        captured_parts.push((mx, my, img));
    }

    let total_w = (max_x - min_x).max(1) as u32;
    let total_h = (max_y - min_y).max(1) as u32;

    let canvas = if captured_parts.len() == 1 {
        captured_parts.into_iter().next().unwrap().2
    } else {
        let mut combined = RgbaImage::from_pixel(total_w, total_h, Rgba([0, 0, 0, 255]));
        for (mx, my, part) in captured_parts {
            let ox = (mx - min_x).max(0) as i64;
            let oy = (my - min_y).max(0) as i64;
            imageops::overlay(&mut combined, &part, ox, oy);
        }
        combined
    };

    // 检测疑似黑屏/受保护内容（采样判断全黑或几乎全透明）
    if is_image_completely_black(&canvas) {
        return Err("捕获画面为纯黑（可能为 DRM 受保护内容或安全桌面），无法截取".to_string());
    }

    let virtual_rect = PixelRect::new(min_x as f32, min_y as f32, total_w as f32, total_h as f32);

    // 枚举窗口用于悬停高亮（排除自身进程、最小化窗口与不可见小窗口）
    let current_pid = std::process::id();
    let self_elevated = is_current_process_elevated();
    let mut has_elevated_warning = false;
    let mut windows = Vec::new();

    if let Ok(all_wins) = Window::all() {
        for w in all_wins {
            if w.is_minimized().unwrap_or(false) {
                continue;
            }
            let pid = w.pid().unwrap_or(0);
            if pid == current_pid {
                continue;
            }
            let title = w.title().unwrap_or_default();
            let app_name = w.app_name().unwrap_or_default();
            if title.trim().is_empty() && app_name.trim().is_empty() {
                continue;
            }

            let raw_x = w.x().unwrap_or(0);
            let raw_y = w.y().unwrap_or(0);
            let raw_w = w.width().unwrap_or(0);
            let raw_h = w.height().unwrap_or(0);

            let (wx, wy, ww, wh) = if !include_window_shadow {
                let hwnd_raw = w.id().unwrap_or(0) as usize;
                get_dwm_extended_frame_bounds(hwnd_raw).unwrap_or((raw_x, raw_y, raw_w, raw_h))
            } else {
                (raw_x, raw_y, raw_w, raw_h)
            };

            if ww < 16 || wh < 16 {
                continue;
            }

            let local_rect = PixelRect::new(
                (wx - min_x) as f32,
                (wy - min_y) as f32,
                ww as f32,
                wh as f32,
            )
            .clamp_to(PixelRect::new(0.0, 0.0, total_w as f32, total_h as f32));

            if local_rect.w < 16.0 || local_rect.h < 16.0 {
                continue;
            }

            let elevated = if !self_elevated {
                let e = is_pid_elevated(pid);
                if e {
                    has_elevated_warning = true;
                }
                e
            } else {
                false
            };

            windows.push(WindowRectInfo {
                title,
                app_name,
                rect: local_rect,
                pid,
                is_elevated: elevated,
            });
        }
    }

    Ok(CaptureSnapshot {
        virtual_rect,
        monitors: monitor_infos,
        windows,
        image: Arc::new(canvas),
        has_elevated_window_warning: has_elevated_warning,
    })
}

/// 获取光标所在显示器的物理矩形（用于「录制当前屏幕」）。
/// 若无法定位光标，退化为捕获到的第一台显示器。
pub fn monitor_region_at_cursor(
    all_monitors: bool,
) -> Result<crate::core::recorder::RecordRegion, String> {
    let monitors = Monitor::all().map_err(|e| format!("枚举显示器失败: {e}"))?;
    if monitors.is_empty() {
        return Err("未检测到可用显示器".to_string());
    }
    if all_monitors {
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for m in &monitors {
            let (x, y) = (m.x().unwrap_or(0), m.y().unwrap_or(0));
            let (w, h) = (
                m.width().unwrap_or(0) as i32,
                m.height().unwrap_or(0) as i32,
            );
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x + w);
            max_y = max_y.max(y + h);
        }
        return Ok(crate::core::recorder::RecordRegion::new(
            min_x,
            min_y,
            (max_x - min_x).max(1) as u32,
            (max_y - min_y).max(1) as u32,
        ));
    }

    let cursor = get_cursor_screen_pos();
    let target = cursor
        .and_then(|(cx, cy)| {
            monitors.iter().find(|m| {
                let (mx, my) = (m.x().unwrap_or(0), m.y().unwrap_or(0));
                let (mw, mh) = (
                    m.width().unwrap_or(0) as i32,
                    m.height().unwrap_or(0) as i32,
                );
                cx >= mx && cx < mx + mw && cy >= my && cy < my + mh
            })
        })
        .or_else(|| monitors.iter().find(|m| m.is_primary().unwrap_or(false)))
        .or_else(|| monitors.first());

    match target {
        Some(m) => Ok(crate::core::recorder::RecordRegion::new(
            m.x().unwrap_or(0),
            m.y().unwrap_or(0),
            m.width().unwrap_or(1),
            m.height().unwrap_or(1),
        )),
        None => Err("无法定位录制显示器".to_string()),
    }
}

fn is_image_completely_black(img: &RgbaImage) -> bool {
    let w = img.width();
    let h = img.height();
    if w == 0 || h == 0 {
        return true;
    }
    let step_x = (w / 20).max(1);
    let step_y = (h / 20).max(1);
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            let p = img.get_pixel(x, y).0;
            if p[0] > 3 || p[1] > 3 || p[2] > 3 {
                return false;
            }
            x += step_x;
        }
        y += step_y;
    }
    true
}
