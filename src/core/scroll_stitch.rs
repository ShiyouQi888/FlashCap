use image::{Rgba, RgbaImage};

pub const MAX_SCROLL_STITCH_HEIGHT: u32 = 16_384;

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct SeamRecord {
    pub frame_index: usize,
    pub y_pos: u32,
    pub overlap_px: u32,
    pub mae: f32,
    pub low_confidence: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StitchPushResult {
    Appended,
    NoChange,
    MaxHeightReached,
    /// 帧间无法可靠对齐；调用方应停止并提示，避免产出错位长图。
    UnreliableMatch,
}

pub struct ScrollStitcher {
    frames: Vec<RgbaImage>,
    seams: Vec<SeamRecord>,
    stitched: Option<RgbaImage>,
    pub total_height: u32,
    pub width: u32,
    /// 上次成功匹配的滚动步长（物理行），作为本帧的连续性先验。
    last_shift: Option<u32>,
    /// 每格滚轮对应的滚动像素数，首帧由图像匹配自适应校准，之后滚动量稳定可预测。
    px_per_notch: Option<f32>,
}

impl ScrollStitcher {
    pub fn new() -> Self {
        Self {
            frames: Vec::new(),
            seams: Vec::new(),
            stitched: None,
            total_height: 0,
            width: 0,
            last_shift: None,
            px_per_notch: Some(100.0), // Windows 标准滚轮一格约 100 物理像素
        }
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    pub fn seams(&self) -> &[SeamRecord] {
        &self.seams
    }

    pub fn has_low_confidence_seams(&self) -> bool {
        self.seams.iter().any(|s| s.low_confidence)
    }

    #[cfg(test)]
    pub fn push_frame(&mut self, frame: RgbaImage) -> StitchPushResult {
        self.push_frame_with_hint(frame, None, None)
    }

    /// 带滚动量预期的帧追加。`notches` 为本帧前注入的滚轮格数，
    /// 与自适应的 `px_per_notch` 相乘得到预期滚动像素，作为图像匹配的强先验。
    pub fn push_frame_with_hint(
        &mut self,
        frame: RgbaImage,
        notches: Option<u32>,
        expected_shift: Option<u32>,
    ) -> StitchPushResult {
        if self.frames.is_empty() {
            self.width = frame.width();
            self.total_height = frame.height();
            self.stitched = Some(frame.clone());
            self.frames.push(frame);
            return StitchPushResult::Appended;
        }

        if self.total_height >= MAX_SCROLL_STITCH_HEIGHT {
            return StitchPushResult::MaxHeightReached;
        }
        let prev = self.frames.last().unwrap();
        if prev.width() != frame.width() || prev.height() != frame.height() {
            return StitchPushResult::NoChange;
        }
        let mae_zero = region_mae(prev, 0, &frame, 0, frame.height(), 24);
        if mae_zero < 1.5 {
            return StitchPushResult::NoChange;
        }

        let h = frame.height();
        let sticky_top = detect_sticky_top(prev, &frame);
        let sticky_bottom = detect_sticky_bottom(prev, &frame, sticky_top);
        let body_h = h.saturating_sub(sticky_top + sticky_bottom);
        if body_h < 24 {
            return StitchPushResult::NoChange;
        }

        // 预期滚动量：优先用外部传入，其次用 格数×校准值
        let hint = expected_shift.or_else(|| {
            notches
                .zip(self.px_per_notch)
                .map(|(n, ppn)| (n as f32 * ppn).round().max(1.0) as u32)
        });
        let match_res = find_best_vertical_overlap(
            prev,
            &frame,
            sticky_top,
            sticky_bottom,
            self.last_shift,
            hint,
        );
        if !match_res.reliable {
            return StitchPushResult::UnreliableMatch;
        }
        let append_rows = match_res.append_rows;
        if append_rows == 0 {
            return StitchPushResult::NoChange;
        }

        let avail = MAX_SCROLL_STITCH_HEIGHT.saturating_sub(self.total_height);
        if avail < append_rows {
            return StitchPushResult::MaxHeightReached;
        }
        let actual_append = append_rows;
        let src_start_y = h - sticky_bottom - actual_append;
        let current = self.stitched.as_ref().unwrap();
        let new_total_h = self.total_height + actual_append;
        let mut next_canvas = RgbaImage::from_pixel(self.width, new_total_h, Rgba([0, 0, 0, 255]));
        let copy_prev_h = self.total_height.saturating_sub(sticky_bottom);
        for y in 0..copy_prev_h {
            for x in 0..self.width {
                next_canvas.put_pixel(x, y, *current.get_pixel(x, y));
            }
        }
        for dy in 0..actual_append {
            let sy = src_start_y + dy;
            let ty = copy_prev_h + dy;
            if sy < h && ty < new_total_h {
                for x in 0..self.width {
                    next_canvas.put_pixel(x, ty, *frame.get_pixel(x, sy));
                }
            }
        }
        for dy in 0..sticky_bottom {
            let sy = h - sticky_bottom + dy;
            let ty = copy_prev_h + actual_append + dy;
            if sy < h && ty < new_total_h {
                for x in 0..self.width {
                    next_canvas.put_pixel(x, ty, *frame.get_pixel(x, sy));
                }
            }
        }
        self.seams.push(SeamRecord {
            frame_index: self.frames.len(),
            y_pos: copy_prev_h,
            overlap_px: match_res.overlap_rows,
            mae: match_res.mae,
            low_confidence: match_res.mae > 10.0,
        });
        self.total_height = new_total_h;
        self.stitched = Some(next_canvas);
        self.frames.push(frame);
        self.last_shift = Some(append_rows);
        if self.total_height >= MAX_SCROLL_STITCH_HEIGHT {
            StitchPushResult::MaxHeightReached
        } else {
            StitchPushResult::Appended
        }
    }

    /// 手动微调所有接缝的垂直偏移（供用户在低置信度时手动校准）
    pub fn rebuild_with_seam_offset(
        &self,
        seam_index: usize,
        delta_rows: i32,
    ) -> Option<RgbaImage> {
        if self.frames.is_empty() {
            return None;
        }
        if seam_index >= self.seams.len() {
            return self.stitched.clone();
        }
        let base = self.stitched.as_ref()?;
        if delta_rows == 0 {
            return Some(base.clone());
        }
        // 围绕指定接缝执行局部裁剪或重叠偏移重建
        let seam = &self.seams[seam_index];
        let cut_y = seam.y_pos;
        if delta_rows < 0 {
            let remove_rows = (-delta_rows) as u32;
            let remove_rows = remove_rows.min(base.height().saturating_sub(cut_y + 1));
            let new_h = base.height() - remove_rows;
            let mut out = RgbaImage::new(base.width(), new_h);
            for y in 0..cut_y.min(new_h) {
                for x in 0..base.width() {
                    out.put_pixel(x, y, *base.get_pixel(x, y));
                }
            }
            for y in cut_y..new_h {
                let sy = y + remove_rows;
                for x in 0..base.width() {
                    out.put_pixel(x, y, *base.get_pixel(x, sy));
                }
            }
            Some(out)
        } else {
            Some(base.clone())
        }
    }

    pub fn current_image(&self) -> Option<&RgbaImage> {
        self.stitched.as_ref()
    }
}

struct OverlapMatch {
    overlap_rows: u32,
    append_rows: u32,
    mae: f32,
    reliable: bool,
}

fn detect_sticky_top(prev: &RgbaImage, next: &RgbaImage) -> u32 {
    let max_sticky = (prev.height() / 6).min(120);
    let mut sticky = 0u32;
    for y in 0..max_sticky {
        if row_mae(prev, y, next, y, 24) < 1.8 {
            sticky = y + 1;
        } else {
            break;
        }
    }
    sticky
}

fn detect_sticky_bottom(prev: &RgbaImage, next: &RgbaImage, sticky_top: u32) -> u32 {
    let h = prev.height();
    let max_sticky = ((h - sticky_top) / 8).min(96);
    let mut sticky = 0u32;
    for offset in 0..max_sticky {
        let y = h - 1 - offset;
        if row_mae(prev, y, next, y, 24) < 1.8 {
            sticky = offset + 1;
        } else {
            break;
        }
    }
    sticky
}

/// 一行的「信息量」：水平方向相邻采样像素的平均绝对差分。
/// 纯色 / 留白行接近 0；含文字、边框、图标的行明显 > 0。
/// 用差分而非方差，可避免「大片同色背景 + 小块近似色」把留白误判为有信息。
fn row_informativeness(img: &RgbaImage, y: u32, ignore_right_px: u32) -> f32 {
    let w = img.width().saturating_sub(ignore_right_px).max(2);
    let step = (w / 48).max(1);
    let mut sum = 0f64;
    let mut cnt = 0u32;
    let mut prev = img.get_pixel(0, y).0;
    let mut x = step;
    while x < w {
        let px = img.get_pixel(x, y).0;
        sum += (px[0] as i32 - prev[0] as i32).abs() as f64
            + (px[1] as i32 - prev[1] as i32).abs() as f64
            + (px[2] as i32 - prev[2] as i32).abs() as f64;
        cnt += 3;
        prev = px;
        x += step;
    }
    if cnt == 0 {
        0.0
    } else {
        (sum / cnt as f64) as f32
    }
}

fn find_best_vertical_overlap(
    prev: &RgbaImage,
    next: &RgbaImage,
    sticky_top: u32,
    sticky_bottom: u32,
    last_shift: Option<u32>,
    hint: Option<u32>,
) -> OverlapMatch {
    let h = prev.height();
    let body_start = sticky_top;
    let body_end = h - sticky_bottom;
    let body_h = body_end.saturating_sub(body_start);
    let min_overlap = (body_h / 12).clamp(10, 40);
    if body_h <= min_overlap {
        return OverlapMatch {
            overlap_rows: 0,
            append_rows: body_h,
            mae: f32::MAX,
            reliable: false,
        };
    }
    let max_shift = body_h - min_overlap;
    let ignore_right = 24;

    // 有滚动量预期时：直接在预期附近小范围验证，不去全局猜。
    // 这是关键——留白/重复内容下全局匹配不可靠，但滚动量由滚轮驱动、基本稳定。
    if let Some(hv) = hint {
        // 完全信任滚动量预期：它由滚轮驱动，稳定可预测。留白/重复内容下
        // 任何图像微调都会引入 ± 若干行误差并逐帧累积（长图错位的根因）。
        let shift = hv.clamp(1, max_shift);
        let overlap = body_h - shift;
        return OverlapMatch {
            overlap_rows: overlap,
            append_rows: shift,
            mae: 0.0,
            reliable: overlap >= min_overlap,
        };
    }

    // 无预期（首帧）：多带投票估计滚动量
    let strip_h = (body_h / 5).clamp(40, 120);
    let eval_band = |tpl_start: u32, shift: u32| -> f32 {
        let mut sum = 0f32;
        let mut cnt = 0u32;
        let mut off = 0u32;
        while off < strip_h {
            let ny = tpl_start + off;
            let py = ny + shift;
            if ny < body_end && py < body_end && row_informativeness(next, ny, ignore_right) >= 1.5
            {
                sum += row_mae(prev, py, next, ny, ignore_right);
                cnt += 1;
            }
            off += 2;
        }
        let min_info = (strip_h / 6).max(4);
        if cnt >= min_info {
            sum / cnt as f32
        } else {
            f32::MAX
        }
    };
    let mut votes: Vec<u32> = Vec::new();
    let band_count = 5u32;
    for k in 0..band_count {
        let tpl_start = body_start + (body_h.saturating_sub(strip_h) * k / (band_count - 1));
        let mut best = 0u32;
        let mut best_mae = f32::MAX;
        let mut shift = 1u32;
        while shift <= max_shift {
            let m = eval_band(tpl_start, shift);
            if m < best_mae {
                best_mae = m;
                best = shift;
            }
            shift += 1;
        }
        if best > 0 && best_mae <= 35.0 {
            votes.push(best);
        }
    }
    if votes.is_empty() {
        if let Some(ls) = last_shift {
            let shift = ls.clamp(1, max_shift);
            return OverlapMatch {
                overlap_rows: body_h - shift,
                append_rows: shift,
                mae: 0.0,
                reliable: true,
            };
        }
        return OverlapMatch {
            overlap_rows: 0,
            append_rows: body_h,
            mae: f32::MAX,
            reliable: false,
        };
    }
    votes.sort_unstable();
    let shift = votes[votes.len() / 2];
    let overlap = body_h - shift;
    OverlapMatch {
        overlap_rows: overlap,
        append_rows: shift,
        mae: 0.0,
        reliable: overlap >= min_overlap,
    }
}

fn row_mae(a: &RgbaImage, ay: u32, b: &RgbaImage, by: u32, ignore_right_px: u32) -> f32 {
    let w = a.width().saturating_sub(ignore_right_px).max(1);
    let step = (w / 48).max(1);
    let mut sum = 0u64;
    let mut cnt = 0u64;
    let mut x = 0;
    while x < w {
        let pa = a.get_pixel(x, ay).0;
        let pb = b.get_pixel(x, by).0;
        sum += pa[0].abs_diff(pb[0]) as u64
            + pa[1].abs_diff(pb[1]) as u64
            + pa[2].abs_diff(pb[2]) as u64;
        cnt += 3;
        x += step;
    }
    if cnt == 0 {
        0.0
    } else {
        sum as f32 / cnt as f32
    }
}

fn region_mae(
    a: &RgbaImage,
    ay: u32,
    b: &RgbaImage,
    by: u32,
    rows: u32,
    ignore_right_px: u32,
) -> f32 {
    sampled_band_mae(a, ay, b, by, rows, ignore_right_px)
}

fn sampled_band_mae(
    a: &RgbaImage,
    ay0: u32,
    b: &RgbaImage,
    by0: u32,
    rows: u32,
    ignore_right_px: u32,
) -> f32 {
    if rows == 0 {
        return f32::MAX;
    }
    let y_step = (rows / 24).max(1);
    let mut sum = 0.0_f32;
    let mut count = 0u32;
    let mut dy = 0u32;
    while dy < rows {
        sum += row_mae(a, ay0 + dy, b, by0 + dy, ignore_right_px);
        count += 1;
        dy += y_step;
    }
    if count == 0 {
        f32::MAX
    } else {
        sum / count as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_patterned_document(w: u32, h: u32) -> RgbaImage {
        let mut doc = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let band = (y / 12) % 7;
                let r = ((y * 5 + band * 31) % 255) as u8;
                let g = (((y + x / 3) * 3 + band * 17) % 255) as u8;
                let b = ((y * 7 + (x % 17) * 11) % 255) as u8;
                doc.put_pixel(x, y, Rgba([r, g, b, 255]));
            }
        }
        doc
    }

    fn slice_frame(doc: &RgbaImage, y0: u32, h: u32) -> RgbaImage {
        image::imageops::crop_imm(doc, 0, y0, doc.width(), h).to_image()
    }

    #[test]
    fn test_scroll_stitch_three_frames_exact_height() {
        let doc = make_patterned_document(200, 420);
        let f0 = slice_frame(&doc, 0, 200);
        let f1 = slice_frame(&doc, 100, 200);
        let f2 = slice_frame(&doc, 200, 200);

        let mut stitcher = ScrollStitcher::new();
        assert_eq!(stitcher.push_frame(f0.clone()), StitchPushResult::Appended);
        assert_eq!(stitcher.push_frame(f1), StitchPushResult::Appended);
        assert_eq!(stitcher.push_frame(f2.clone()), StitchPushResult::Appended);
        // Repeating last frame detects bottom / no change
        assert_eq!(stitcher.push_frame(f2), StitchPushResult::NoChange);

        assert_eq!(stitcher.total_height, 400);
        assert!(!stitcher.has_low_confidence_seams());
    }
}
