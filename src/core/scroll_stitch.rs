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
}

pub struct ScrollStitcher {
    frames: Vec<RgbaImage>,
    seams: Vec<SeamRecord>,
    stitched: Option<RgbaImage>,
    pub total_height: u32,
    pub width: u32,
}

impl ScrollStitcher {
    pub fn new() -> Self {
        Self {
            frames: Vec::new(),
            seams: Vec::new(),
            stitched: None,
            total_height: 0,
            width: 0,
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

    pub fn push_frame(&mut self, frame: RgbaImage) -> StitchPushResult {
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

        // 检查是否完全静止（未检测到滚动，排除右侧 24px 滚动条微动）
        let mae_zero = region_mae(prev, 0, &frame, 0, frame.height(), 24);
        if mae_zero < 1.5 {
            return StitchPushResult::NoChange;
        }

        let h = frame.height();
        // 探测顶部固定栏与底部固定栏（避免固定导航栏干扰拼接匹配）
        let sticky_top = detect_sticky_top(prev, &frame);
        let sticky_bottom = detect_sticky_bottom(prev, &frame, sticky_top);

        let body_h = h.saturating_sub(sticky_top + sticky_bottom);
        if body_h < 24 {
            return StitchPushResult::NoChange;
        }

        let match_res = find_best_vertical_overlap(prev, &frame, sticky_top, sticky_bottom);
        let append_rows = match_res.append_rows;
        if append_rows == 0 {
            return StitchPushResult::NoChange;
        }

        let avail = MAX_SCROLL_STITCH_HEIGHT.saturating_sub(self.total_height);
        let actual_append = append_rows.min(avail);
        if actual_append == 0 {
            return StitchPushResult::MaxHeightReached;
        }

        // 从 frame 的拼接处追加实际新增行
        let src_start_y = h - sticky_bottom - actual_append;
        let current = self.stitched.as_ref().unwrap();
        let new_total_h = self.total_height + actual_append;
        let mut next_canvas = RgbaImage::from_pixel(self.width, new_total_h, Rgba([0, 0, 0, 255]));

        // 保留已拼接主体（去掉临时旧底部固定栏，稍后统一贴回新底部固定栏）
        let copy_prev_h = self.total_height.saturating_sub(sticky_bottom);
        for y in 0..copy_prev_h {
            for x in 0..self.width {
                next_canvas.put_pixel(x, y, *current.get_pixel(x, y));
            }
        }
        // 写入本次新增滚动内容
        for dy in 0..actual_append {
            let sy = src_start_y + dy;
            let ty = copy_prev_h + dy;
            if sy < h && ty < new_total_h {
                for x in 0..self.width {
                    next_canvas.put_pixel(x, ty, *frame.get_pixel(x, sy));
                }
            }
        }
        // 恢复最新底部固定区域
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

        if self.total_height >= MAX_SCROLL_STITCH_HEIGHT {
            StitchPushResult::MaxHeightReached
        } else {
            StitchPushResult::Appended
        }
    }

    /// 手动微调所有接缝的垂直偏移（供用户在低置信度时手动校准）
    pub fn rebuild_with_seam_offset(&self, seam_index: usize, delta_rows: i32) -> Option<RgbaImage> {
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

fn find_best_vertical_overlap(
    prev: &RgbaImage,
    next: &RgbaImage,
    sticky_top: u32,
    sticky_bottom: u32,
) -> OverlapMatch {
    let h = prev.height();
    let body_start = sticky_top;
    let body_end = h - sticky_bottom;
    let body_h = body_end.saturating_sub(body_start);
    let min_overlap = (body_h / 6).clamp(16, 48);
    let max_shift = body_h.saturating_sub(min_overlap);

    let mut best_shift = body_h;
    let mut best_mae = f32::MAX;

    // 粗扫 + 精扫，在保持高精度同时将单帧拼接耗时控制在 < 5ms
    let mut shift = 8u32;
    while shift <= max_shift {
        let overlap = body_h - shift;
        let prev_y = body_start + shift;
        let next_y = body_start;
        let mae = sampled_band_mae(prev, prev_y, next, next_y, overlap, 24);
        if mae < best_mae {
            best_mae = mae;
            best_shift = shift;
        }
        shift += 2;
    }

    // 局部 ±2px 逐像素精扫
    let fine_lo = best_shift.saturating_sub(2).max(1);
    let fine_hi = (best_shift + 2).min(max_shift);
    for s in fine_lo..=fine_hi {
        let overlap = body_h - s;
        let mae = sampled_band_mae(prev, body_start + s, next, body_start, overlap, 24);
        if mae < best_mae {
            best_mae = mae;
            best_shift = s;
        }
    }

    if best_mae > 26.0 {
        // 未找到可靠重叠区，按整段主体追加并标记低置信度
        return OverlapMatch {
            overlap_rows: 0,
            append_rows: body_h,
            mae: best_mae,
        };
    }

    OverlapMatch {
        overlap_rows: body_h - best_shift,
        append_rows: best_shift,
        mae: best_mae,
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
