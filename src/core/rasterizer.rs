use crate::core::annotation::{AnnotationItem, AnnotationKind, PixelPoint, PixelRect, RgbaColor};
use crate::core::config::{
    ImageFormatConfig, WatermarkConfig, WatermarkPosition, ensure_parent_dir,
};
use crate::platform::windows_util::find_system_cjk_font_bytes;
use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use image::{DynamicImage, GenericImageView, ImageEncoder, Rgba, RgbaImage};
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::OnceLock;
use tiny_skia::{
    Color, FillRule, FilterQuality, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint,
    Rect, Stroke, Transform,
};

static CJK_FONT: OnceLock<Option<FontArc>> = OnceLock::new();

fn get_font() -> Option<&'static FontArc> {
    CJK_FONT
        .get_or_init(|| {
            find_system_cjk_font_bytes().and_then(|bytes| FontArc::try_from_vec(bytes).ok())
        })
        .as_ref()
}

/// 将基础截图按 `crop_rect` 物理像素裁剪，并合成所有矢量标注与马赛克效果
#[cfg(test)]
pub fn rasterize_capture(
    base_image: &RgbaImage,
    crop_rect: PixelRect,
    annotations: &[AnnotationItem],
) -> RgbaImage {
    rasterize_capture_with_watermark(base_image, crop_rect, annotations, None)
}

/// 在裁剪和标注合成基础上，按需叠加水印（不修改原始底图）
pub fn rasterize_capture_with_watermark(
    base_image: &RgbaImage,
    crop_rect: PixelRect,
    annotations: &[AnnotationItem],
    watermark: Option<&WatermarkConfig>,
) -> RgbaImage {
    let img_w = base_image.width() as f32;
    let img_h = base_image.height() as f32;
    let clamped = crop_rect.clamp_to(PixelRect::new(0.0, 0.0, img_w, img_h));

    let x0 = clamped.x.floor().max(0.0) as u32;
    let y0 = clamped.y.floor().max(0.0) as u32;
    let cw = clamped.w.round().max(1.0) as u32;
    let ch = clamped.h.round().max(1.0) as u32;
    let cw = cw.min(base_image.width().saturating_sub(x0)).max(1);
    let ch = ch.min(base_image.height().saturating_sub(y0)).max(1);

    let mut result: RgbaImage = base_image.view(x0, y0, cw, ch).to_image();
    let ox = x0 as f32;
    let oy = y0 as f32;

    // 1. 先处理马赛克层（直接作用于底图像素，保证后续文字/框线可叠在马赛克之上）
    for item in annotations {
        if let AnnotationKind::Mosaic {
            points,
            is_rect,
            brush_radius,
            block_size,
        } = &item.kind
        {
            apply_mosaic_to_image(
                &mut result,
                ox,
                oy,
                points,
                *is_rect,
                *brush_radius,
                *block_size,
            );
        }
    }

    // 2. 使用 tiny-skia 在透明覆盖层渲染矢量标注，再合成回 RGBA 图像
    if let Some(mut overlay) = Pixmap::new(cw, ch) {
        for item in annotations {
            match &item.kind {
                AnnotationKind::Rect {
                    start,
                    end,
                    stroke_color,
                    stroke_width,
                    fill_color,
                    corner_radius,
                } => {
                    let r =
                        PixelRect::from_two_points(start.offset(-ox, -oy), end.offset(-ox, -oy));
                    draw_rect(
                        &mut overlay,
                        r,
                        *stroke_color,
                        *stroke_width,
                        *fill_color,
                        *corner_radius,
                    );
                }
                AnnotationKind::Ellipse {
                    start,
                    end,
                    stroke_color,
                    stroke_width,
                    fill_color,
                } => {
                    let r =
                        PixelRect::from_two_points(start.offset(-ox, -oy), end.offset(-ox, -oy));
                    draw_ellipse(&mut overlay, r, *stroke_color, *stroke_width, *fill_color);
                }
                AnnotationKind::Arrow {
                    start,
                    end,
                    color,
                    stroke_width,
                    head_size,
                } => {
                    draw_arrow(
                        &mut overlay,
                        start.offset(-ox, -oy),
                        end.offset(-ox, -oy),
                        *color,
                        *stroke_width,
                        *head_size,
                    );
                }
                AnnotationKind::Brush {
                    points,
                    color,
                    stroke_width,
                    is_highlighter,
                } => {
                    draw_brush(
                        &mut overlay,
                        points,
                        ox,
                        oy,
                        *color,
                        *stroke_width,
                        *is_highlighter,
                    );
                }
                AnnotationKind::Text {
                    pos,
                    text,
                    font_size,
                    color,
                    bg_color,
                } => {
                    draw_text(
                        &mut overlay,
                        pos.offset(-ox, -oy),
                        text,
                        *font_size,
                        *color,
                        *bg_color,
                    );
                }
                AnnotationKind::Mosaic { .. } => {}
            }
        }

        if let Some(wm) = watermark
            && wm.enabled
        {
            draw_watermark(&mut overlay, wm);
        }

        composite_premultiplied_overlay(&mut result, &overlay);
    }

    result
}

pub fn apply_mosaic_to_image(
    img: &mut RgbaImage,
    offset_x: f32,
    offset_y: f32,
    points: &[PixelPoint],
    is_rect: bool,
    brush_radius: f32,
    block_size: u32,
) {
    let block = block_size.clamp(4, 48);
    let w = img.width();
    let h = img.height();
    if w == 0 || h == 0 || points.is_empty() {
        return;
    }

    let local_pts: Vec<PixelPoint> = points
        .iter()
        .map(|p| p.offset(-offset_x, -offset_y))
        .collect();

    let (min_x, min_y, max_x, max_y) = if is_rect && local_pts.len() >= 2 {
        let r = PixelRect::from_two_points(local_pts[0], local_pts[1]);
        (r.x, r.y, r.right(), r.bottom())
    } else {
        let mut x0 = f32::MAX;
        let mut y0 = f32::MAX;
        let mut x1 = f32::MIN;
        let mut y1 = f32::MIN;
        for p in &local_pts {
            x0 = x0.min(p.x - brush_radius);
            y0 = y0.min(p.y - brush_radius);
            x1 = x1.max(p.x + brush_radius);
            y1 = y1.max(p.y + brush_radius);
        }
        (x0, y0, x1, y1)
    };

    let bx_start = (min_x.floor().max(0.0) as u32) / block * block;
    let by_start = (min_y.floor().max(0.0) as u32) / block * block;
    let bx_end = (max_x.ceil().clamp(0.0, w as f32) as u32).min(w);
    let by_end = (max_y.ceil().clamp(0.0, h as f32) as u32).min(h);

    let rect_bounds = if is_rect && local_pts.len() >= 2 {
        Some(PixelRect::from_two_points(local_pts[0], local_pts[1]))
    } else {
        None
    };

    let mut by = by_start;
    while by < by_end {
        let mut bx = bx_start;
        while bx < bx_end {
            let cx = bx as f32 + block as f32 * 0.5;
            let cy = by as f32 + block as f32 * 0.5;
            let center = PixelPoint::new(cx, cy);
            let hit = if let Some(r) = rect_bounds {
                r.contains(center)
            } else {
                local_pts
                    .iter()
                    .any(|p| p.distance_to(center) <= brush_radius)
            };

            if hit {
                let x_limit = (bx + block).min(w);
                let y_limit = (by + block).min(h);
                let mut sum_r: u64 = 0;
                let mut sum_g: u64 = 0;
                let mut sum_b: u64 = 0;
                let mut sum_a: u64 = 0;
                let mut count: u64 = 0;
                for y in by..y_limit {
                    for x in bx..x_limit {
                        let px = img.get_pixel(x, y).0;
                        sum_r += px[0] as u64;
                        sum_g += px[1] as u64;
                        sum_b += px[2] as u64;
                        sum_a += px[3] as u64;
                        count += 1;
                    }
                }
                if count > 0 {
                    let avg = Rgba([
                        (sum_r / count) as u8,
                        (sum_g / count) as u8,
                        (sum_b / count) as u8,
                        (sum_a / count) as u8,
                    ]);
                    for y in by..y_limit {
                        for x in bx..x_limit {
                            img.put_pixel(x, y, avg);
                        }
                    }
                }
            }
            bx += block;
        }
        by += block;
    }
}

fn to_skia_paint(c: RgbaColor) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(c.0[0], c.0[1], c.0[2], c.0[3]));
    paint.anti_alias = true;
    paint
}

fn draw_rect(
    pixmap: &mut Pixmap,
    rect: PixelRect,
    stroke_color: RgbaColor,
    stroke_width: f32,
    fill_color: Option<RgbaColor>,
    corner_radius: f32,
) {
    if rect.w < 0.5 || rect.h < 0.5 {
        return;
    }
    let path = build_rounded_rect_path(rect, corner_radius);
    if let Some(path) = path {
        if let Some(fill) = fill_color {
            let paint = to_skia_paint(fill);
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if stroke_width > 0.0 {
            let paint = to_skia_paint(stroke_color);
            let stroke = Stroke {
                width: stroke_width,
                line_join: LineJoin::Round,
                line_cap: LineCap::Round,
                ..Default::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }
}

fn build_rounded_rect_path(rect: PixelRect, radius: f32) -> Option<tiny_skia::Path> {
    let r = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
    if r <= 0.1 {
        let sk_rect = Rect::from_xywh(rect.x, rect.y, rect.w, rect.h)?;
        let mut pb = PathBuilder::new();
        pb.push_rect(sk_rect);
        return pb.finish();
    }
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.right();
    let y1 = rect.bottom();
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    pb.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x0 + r, y1);
    pb.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);
    pb.line_to(x0, y0 + r);
    pb.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
    pb.close();
    pb.finish()
}

fn draw_ellipse(
    pixmap: &mut Pixmap,
    rect: PixelRect,
    stroke_color: RgbaColor,
    stroke_width: f32,
    fill_color: Option<RgbaColor>,
) {
    if rect.w < 0.5 || rect.h < 0.5 {
        return;
    }
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let rx = rect.w * 0.5;
    let ry = rect.h * 0.5;
    let kx = rx * 0.552_284_8;
    let ky = ry * 0.552_284_8;

    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - ry);
    pb.cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy);
    pb.cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry);
    pb.cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy);
    pb.cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry);
    pb.close();

    if let Some(path) = pb.finish() {
        if let Some(fill) = fill_color {
            let paint = to_skia_paint(fill);
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if stroke_width > 0.0 {
            let paint = to_skia_paint(stroke_color);
            let stroke = Stroke {
                width: stroke_width,
                ..Default::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }
}

fn draw_arrow(
    pixmap: &mut Pixmap,
    start: PixelPoint,
    end: PixelPoint,
    color: RgbaColor,
    stroke_width: f32,
    head_size: f32,
) {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let nx = -uy;
    let ny = ux;

    let effective_head = head_size.min(len * 0.65).max(8.0);
    let base_x = end.x - ux * effective_head;
    let base_y = end.y - uy * effective_head;
    let half_w = effective_head * 0.42;

    let paint = to_skia_paint(color);

    // Shaft
    let mut shaft = PathBuilder::new();
    shaft.move_to(start.x, start.y);
    shaft.line_to(base_x + ux * 2.0, base_y + uy * 2.0);
    if let Some(path) = shaft.finish() {
        let stroke = Stroke {
            width: stroke_width,
            line_cap: LineCap::Round,
            ..Default::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    // Head triangle
    let mut head = PathBuilder::new();
    head.move_to(end.x, end.y);
    head.line_to(base_x + nx * half_w, base_y + ny * half_w);
    head.line_to(base_x - nx * half_w, base_y - ny * half_w);
    head.close();
    if let Some(path) = head.finish() {
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn draw_brush(
    pixmap: &mut Pixmap,
    points: &[PixelPoint],
    offset_x: f32,
    offset_y: f32,
    color: RgbaColor,
    stroke_width: f32,
    is_highlighter: bool,
) {
    if points.is_empty() {
        return;
    }
    let effective_color = if is_highlighter {
        color.with_alpha(96)
    } else {
        color
    };
    let effective_width = if is_highlighter {
        (stroke_width * 3.2).max(12.0)
    } else {
        stroke_width.max(1.5)
    };
    let paint = to_skia_paint(effective_color);

    let mut pb = PathBuilder::new();
    let p0 = points[0].offset(-offset_x, -offset_y);
    pb.move_to(p0.x, p0.y);
    if points.len() == 1 {
        pb.line_to(p0.x + 0.5, p0.y + 0.5);
    } else if points.len() == 2 {
        let p1 = points[1].offset(-offset_x, -offset_y);
        pb.line_to(p1.x, p1.y);
    } else {
        for i in 1..points.len() - 1 {
            let curr = points[i].offset(-offset_x, -offset_y);
            let next = points[i + 1].offset(-offset_x, -offset_y);
            let mid_x = (curr.x + next.x) * 0.5;
            let mid_y = (curr.y + next.y) * 0.5;
            pb.quad_to(curr.x, curr.y, mid_x, mid_y);
        }
        let last = points[points.len() - 1].offset(-offset_x, -offset_y);
        pb.line_to(last.x, last.y);
    }

    if let Some(path) = pb.finish() {
        let stroke = Stroke {
            width: effective_width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_watermark(overlay: &mut Pixmap, wm: &WatermarkConfig) {
    let stamp = if wm.use_image
        && let Some(path) = &wm.image_path
        && let Ok(img) = image::open(path)
    {
        let rgba = img.to_rgba8();
        let max_dim = 220u32;
        let resized = if rgba.width() > max_dim || rgba.height() > max_dim {
            image::imageops::resize(
                &rgba,
                ((rgba.width() as f32 / rgba.height().max(1) as f32) * max_dim as f32)
                    .min(max_dim as f32)
                    .max(16.0) as u32,
                ((rgba.height() as f32 / rgba.width().max(1) as f32) * max_dim as f32)
                    .min(max_dim as f32)
                    .max(16.0) as u32,
                image::imageops::FilterType::Triangle,
            )
        } else {
            rgba
        };
        let mut pm = Pixmap::new(resized.width().max(1), resized.height().max(1));
        if let Some(ref mut p) = pm {
            let data = p.data_mut();
            for (dst, src) in data
                .chunks_exact_mut(4)
                .zip(resized.as_raw().chunks_exact(4))
            {
                let a = src[3] as f32 / 255.0;
                dst[0] = (src[0] as f32 * a) as u8;
                dst[1] = (src[1] as f32 * a) as u8;
                dst[2] = (src[2] as f32 * a) as u8;
                dst[3] = src[3];
            }
        }
        pm
    } else {
        render_text_stamp_pixmap(
            &wm.resolved_text(),
            wm.font_size.clamp(10.0, 96.0),
            RgbaColor([wm.color[0], wm.color[1], wm.color[2], 255]),
        )
    };

    let Some(stamp_pm) = stamp else {
        return;
    };

    let ow = overlay.width() as f32;
    let oh = overlay.height() as f32;
    let sw = stamp_pm.width() as f32;
    let sh = stamp_pm.height() as f32;
    let paint = PixmapPaint {
        opacity: wm.opacity.clamp(0.05, 1.0),
        blend_mode: tiny_skia::BlendMode::SourceOver,
        quality: FilterQuality::Bilinear,
    };

    match wm.position {
        WatermarkPosition::Tiled => {
            let step_x = (sw + wm.tile_spacing.max(40.0)).max(60.0);
            let step_y = (sh + wm.tile_spacing.max(40.0)).max(60.0);
            let angle = wm.angle_deg;
            let mut y = -sh;
            let mut row = 0usize;
            while y < oh + step_y {
                let mut x = if row % 2 == 0 {
                    -sw * 0.5
                } else {
                    step_x * 0.5 - sw * 0.5
                };
                while x < ow + step_x {
                    let tf = Transform::from_translate(-sw * 0.5, -sh * 0.5)
                        .post_rotate(angle)
                        .post_translate(x + sw * 0.5, y + sh * 0.5);
                    overlay.draw_pixmap(0, 0, stamp_pm.as_ref(), &paint, tf, None);
                    x += step_x;
                }
                y += step_y;
                row += 1;
            }
        }
        pos => {
            let margin = 16.0_f32;
            let (tx, ty) = match pos {
                WatermarkPosition::TopLeft => (margin, margin),
                WatermarkPosition::TopRight => ((ow - sw - margin).max(margin), margin),
                WatermarkPosition::BottomLeft => (margin, (oh - sh - margin).max(margin)),
                WatermarkPosition::BottomRight | WatermarkPosition::Tiled => (
                    (ow - sw - margin).max(margin),
                    (oh - sh - margin).max(margin),
                ),
            };
            let tf = Transform::from_translate(tx, ty);
            overlay.draw_pixmap(0, 0, stamp_pm.as_ref(), &paint, tf, None);
        }
    }
}

fn render_text_stamp_pixmap(text: &str, font_size: f32, color: RgbaColor) -> Option<Pixmap> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let font = get_font()?;
    let scale = PxScale::from(font_size);
    let scaled = font.as_scaled(scale);

    let mut width = 0.0_f32;
    let mut prev = None;
    for ch in text.chars() {
        let gid = font.glyph_id(ch);
        if let Some(p) = prev {
            width += scaled.kern(p, gid);
        }
        width += scaled.h_advance(gid);
        prev = Some(gid);
    }
    let height = (scaled.ascent() - scaled.descent()).max(font_size);
    let pm_w = (width.ceil() as u32 + 12).max(16);
    let pm_h = (height.ceil() as u32 + 10).max(16);
    let mut pm = Pixmap::new(pm_w, pm_h)?;
    draw_text(
        &mut pm,
        PixelPoint::new(0.0, 0.0),
        text,
        font_size,
        color,
        None,
    );
    Some(pm)
}

fn draw_text(
    pixmap: &mut Pixmap,
    pos: PixelPoint,
    text: &str,
    font_size: f32,
    color: RgbaColor,
    bg_color: Option<RgbaColor>,
) {
    let Some(font) = get_font() else {
        return;
    };
    let scale = PxScale::from(font_size);
    let scaled = font.as_scaled(scale);
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return;
    }

    let line_height = (scaled.ascent() - scaled.descent() + scaled.line_gap()).max(font_size * 1.2);
    let mut max_w = 0.0_f32;
    for line in &lines {
        let mut w = 0.0_f32;
        let mut prev = None;
        for ch in line.chars() {
            let gid = font.glyph_id(ch);
            if let Some(p) = prev {
                w += scaled.kern(p, gid);
            }
            w += scaled.h_advance(gid);
            prev = Some(gid);
        }
        max_w = max_w.max(w);
    }

    let pad_x = 8.0;
    let pad_y = 5.0;
    if let Some(bg) = bg_color {
        let box_rect = PixelRect::new(
            pos.x,
            pos.y,
            max_w + pad_x * 2.0,
            lines.len() as f32 * line_height + pad_y * 2.0,
        );
        if let Some(path) = build_rounded_rect_path(box_rect, 6.0) {
            let paint = to_skia_paint(bg);
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();

    for (line_idx, line) in lines.iter().enumerate() {
        let mut cursor_x = pos.x + pad_x;
        let baseline_y = pos.y + pad_y + scaled.ascent() + line_idx as f32 * line_height;
        let mut prev = None;

        for ch in line.chars() {
            let gid = font.glyph_id(ch);
            if let Some(p) = prev {
                cursor_x += scaled.kern(p, gid);
            }
            let glyph = gid.with_scale_and_position(scale, ab_glyph::point(cursor_x, baseline_y));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                outlined.draw(|gx, gy, cov| {
                    let px = bounds.min.x as i32 + gx as i32;
                    let py = bounds.min.y as i32 + gy as i32;
                    if px >= 0 && py >= 0 && px < pw && py < ph {
                        let cov_a = (cov * (color.0[3] as f32 / 255.0)).clamp(0.0, 1.0);
                        if cov_a > 0.001 {
                            let idx = ((py * pw + px) * 4) as usize;
                            blend_premul_pixel(&mut data[idx..idx + 4], color, cov_a);
                        }
                    }
                });
            }
            cursor_x += scaled.h_advance(gid);
            prev = Some(gid);
        }
    }
}

fn blend_premul_pixel(dst: &mut [u8], src: RgbaColor, src_alpha: f32) {
    let sr = (src.0[0] as f32 / 255.0) * src_alpha;
    let sg = (src.0[1] as f32 / 255.0) * src_alpha;
    let sb = (src.0[2] as f32 / 255.0) * src_alpha;
    let inv = 1.0 - src_alpha;

    let dr = dst[0] as f32 / 255.0;
    let dg = dst[1] as f32 / 255.0;
    let db = dst[2] as f32 / 255.0;
    let da = dst[3] as f32 / 255.0;

    dst[0] = ((sr + dr * inv).clamp(0.0, 1.0) * 255.0) as u8;
    dst[1] = ((sg + dg * inv).clamp(0.0, 1.0) * 255.0) as u8;
    dst[2] = ((sb + db * inv).clamp(0.0, 1.0) * 255.0) as u8;
    dst[3] = ((src_alpha + da * inv).clamp(0.0, 1.0) * 255.0) as u8;
}

fn composite_premultiplied_overlay(base: &mut RgbaImage, overlay: &Pixmap) {
    let raw = overlay.data();
    let base_raw = base.as_mut();
    for (dst, src) in base_raw.chunks_exact_mut(4).zip(raw.chunks_exact(4)) {
        let sa = src[3] as f32 / 255.0;
        if sa <= 0.001 {
            continue;
        }
        if sa >= 0.999 {
            dst.copy_from_slice(src);
            continue;
        }
        let inv = 1.0 - sa;
        // src is premultiplied; dst is straight alpha
        let dr = dst[0] as f32;
        let dg = dst[1] as f32;
        let db = dst[2] as f32;
        let da = dst[3] as f32;

        let out_a = sa * 255.0 + da * inv;
        if out_a > 0.5 {
            let r = (src[0] as f32 + dr * (da / 255.0) * inv) / (out_a / 255.0);
            let g = (src[1] as f32 + dg * (da / 255.0) * inv) / (out_a / 255.0);
            let b = (src[2] as f32 + db * (da / 255.0) * inv) / (out_a / 255.0);
            dst[0] = r.clamp(0.0, 255.0) as u8;
            dst[1] = g.clamp(0.0, 255.0) as u8;
            dst[2] = b.clamp(0.0, 255.0) as u8;
            dst[3] = out_a.clamp(0.0, 255.0) as u8;
        }
    }
}

pub fn save_image_to_file(
    img: &RgbaImage,
    path: &Path,
    format: ImageFormatConfig,
    jpg_quality: u8,
) -> Result<(), String> {
    ensure_parent_dir(path)?;
    match format {
        ImageFormatConfig::Png => {
            img.save_with_format(path, image::ImageFormat::Png)
                .map_err(|e| format!("保存 PNG 失败: {e}"))?;
        }
        ImageFormatConfig::Jpg => {
            let rgb = DynamicImage::ImageRgba8(img.clone()).to_rgb8();
            let file = File::create(path).map_err(|e| format!("创建 JPG 文件失败: {e}"))?;
            let writer = BufWriter::new(file);
            let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                writer,
                jpg_quality.clamp(10, 100),
            );
            encoder
                .write_image(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|e| format!("编码 JPG 失败: {e}"))?;
        }
        ImageFormatConfig::Webp => {
            img.save_with_format(path, image::ImageFormat::WebP)
                .map_err(|e| format!("保存 WebP 失败: {e}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rasterize_crop_and_mosaic_and_rect() {
        let mut base = RgbaImage::new(200, 200);
        for y in 0..200 {
            for x in 0..200 {
                let c = if (x + y) % 2 == 0 { 255 } else { 0 };
                base.put_pixel(x, y, Rgba([c, 100, 50, 255]));
            }
        }
        let items = vec![
            AnnotationItem {
                id: 1,
                kind: AnnotationKind::Mosaic {
                    points: vec![PixelPoint::new(20.0, 20.0), PixelPoint::new(60.0, 60.0)],
                    is_rect: true,
                    brush_radius: 12.0,
                    block_size: 10,
                },
            },
            AnnotationItem {
                id: 2,
                kind: AnnotationKind::Rect {
                    start: PixelPoint::new(30.0, 30.0),
                    end: PixelPoint::new(90.0, 90.0),
                    stroke_color: RgbaColor::RED,
                    stroke_width: 4.0,
                    fill_color: None,
                    corner_radius: 4.0,
                },
            },
        ];

        let out = rasterize_capture(&base, PixelRect::new(10.0, 10.0, 100.0, 100.0), &items);
        assert_eq!(out.width(), 100);
        assert_eq!(out.height(), 100);
        // Mosaic block at (15, 15) in cropped space corresponds to (25, 25) in base: averaged ~127
        let m_px = out.get_pixel(15, 15).0;
        assert!(m_px[0] > 100 && m_px[0] < 160);
    }

    #[test]
    fn test_brush_highlighter_and_watermark() {
        let base = RgbaImage::from_pixel(240, 160, Rgba([240, 240, 240, 255]));
        let items = vec![AnnotationItem {
            id: 1,
            kind: AnnotationKind::Brush {
                points: vec![
                    PixelPoint::new(20.0, 40.0),
                    PixelPoint::new(80.0, 45.0),
                    PixelPoint::new(150.0, 40.0),
                ],
                color: RgbaColor::YELLOW,
                stroke_width: 4.0,
                is_highlighter: true,
            },
        }];
        let wm = WatermarkConfig {
            enabled: true,
            text: "FlashCap Test".to_string(),
            position: WatermarkPosition::Tiled,
            opacity: 0.4,
            ..Default::default()
        };
        let out = rasterize_capture_with_watermark(
            &base,
            PixelRect::new(0.0, 0.0, 240.0, 160.0),
            &items,
            Some(&wm),
        );
        assert_eq!(out.width(), 240);
        assert_eq!(out.height(), 160);
        // Highlighter pixel at (80, 45) should be tinted toward yellow without erasing luminance
        let px = out.get_pixel(80, 45).0;
        assert!(px[0] > 200 && px[2] < 200);
    }
}
