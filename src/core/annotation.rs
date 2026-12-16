use egui::Color32;

pub const MAX_ANNOTATION_ITEMS: usize = 200;
pub const MAX_UNDO_STEPS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelPoint {
    pub x: f32,
    pub y: f32,
}

impl PixelPoint {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn offset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
        }
    }

    pub fn distance_to(self, other: Self) -> f32 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl PixelRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_two_points(a: PixelPoint, b: PixelPoint) -> Self {
        let min_x = a.x.min(b.x);
        let min_y = a.y.min(b.y);
        let max_x = a.x.max(b.x);
        let max_y = a.y.max(b.y);
        Self {
            x: min_x,
            y: min_y,
            w: max_x - min_x,
            h: max_y - min_y,
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn contains(self, p: PixelPoint) -> bool {
        p.x >= self.x && p.x <= self.right() && p.y >= self.y && p.y <= self.bottom()
    }

    pub fn clamp_to(self, bounds: Self) -> Self {
        let x1 = self.x.clamp(bounds.x, bounds.right());
        let y1 = self.y.clamp(bounds.y, bounds.bottom());
        let x2 = self.right().clamp(bounds.x, bounds.right());
        let y2 = self.bottom().clamp(bounds.y, bounds.bottom());
        Self::new(
            x1.min(x2),
            y1.min(y2),
            (x2 - x1).max(0.0),
            (y2 - y1).max(0.0),
        )
    }

    pub fn translate_clamped(self, dx: f32, dy: f32, bounds: Self) -> Self {
        let max_x = (bounds.right() - self.w).max(bounds.x);
        let max_y = (bounds.bottom() - self.h).max(bounds.y);
        Self {
            x: (self.x + dx).clamp(bounds.x, max_x),
            y: (self.y + dy).clamp(bounds.y, max_y),
            w: self.w,
            h: self.h,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbaColor(pub [u8; 4]);

impl RgbaColor {
    pub const RED: Self = Self([239, 68, 68, 255]);
    pub const ORANGE: Self = Self([249, 115, 22, 255]);
    pub const YELLOW: Self = Self([234, 179, 8, 255]);
    pub const GREEN: Self = Self([34, 197, 94, 255]);
    pub const BLUE: Self = Self([59, 130, 246, 255]);
    pub const WHITE: Self = Self([255, 255, 255, 255]);
    pub const BLACK: Self = Self([24, 24, 27, 255]);

    pub fn to_color32(self) -> Color32 {
        Color32::from_rgba_unmultiplied(self.0[0], self.0[1], self.0[2], self.0[3])
    }

    pub fn with_alpha(self, alpha: u8) -> Self {
        Self([self.0[0], self.0[1], self.0[2], alpha])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationTool {
    Select,
    Rect,
    Ellipse,
    Arrow,
    Brush,
    Highlighter,
    Text,
    Mosaic,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationKind {
    Rect {
        start: PixelPoint,
        end: PixelPoint,
        stroke_color: RgbaColor,
        stroke_width: f32,
        fill_color: Option<RgbaColor>,
        corner_radius: f32,
    },
    Ellipse {
        start: PixelPoint,
        end: PixelPoint,
        stroke_color: RgbaColor,
        stroke_width: f32,
        fill_color: Option<RgbaColor>,
    },
    Arrow {
        start: PixelPoint,
        end: PixelPoint,
        color: RgbaColor,
        stroke_width: f32,
        head_size: f32,
    },
    Brush {
        points: Vec<PixelPoint>,
        color: RgbaColor,
        stroke_width: f32,
        is_highlighter: bool,
    },
    Text {
        pos: PixelPoint,
        text: String,
        font_size: f32,
        color: RgbaColor,
        bg_color: Option<RgbaColor>,
    },
    Mosaic {
        points: Vec<PixelPoint>,
        is_rect: bool,
        brush_radius: f32,
        block_size: u32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnnotationItem {
    pub id: u64,
    pub kind: AnnotationKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    Start,
    End,
}

impl AnnotationItem {
    pub fn bounds(&self) -> PixelRect {
        match &self.kind {
            AnnotationKind::Rect { start, end, .. }
            | AnnotationKind::Ellipse { start, end, .. }
            | AnnotationKind::Arrow { start, end, .. } => PixelRect::from_two_points(*start, *end),
            AnnotationKind::Brush {
                points,
                stroke_width,
                is_highlighter,
                ..
            } => {
                if points.is_empty() {
                    PixelRect::new(0.0, 0.0, 0.0, 0.0)
                } else {
                    let pad = if *is_highlighter {
                        *stroke_width * 1.6
                    } else {
                        *stroke_width * 0.6
                    };
                    let mut min_x = f32::MAX;
                    let mut min_y = f32::MAX;
                    let mut max_x = f32::MIN;
                    let mut max_y = f32::MIN;
                    for p in points {
                        min_x = min_x.min(p.x - pad);
                        min_y = min_y.min(p.y - pad);
                        max_x = max_x.max(p.x + pad);
                        max_y = max_y.max(p.y + pad);
                    }
                    PixelRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
                }
            }
            AnnotationKind::Text {
                pos,
                text,
                font_size,
                ..
            } => {
                let lines: Vec<&str> = text.lines().collect();
                let line_count = lines.len().max(1) as f32;
                let max_chars = lines
                    .iter()
                    .map(|l| l.chars().count())
                    .max()
                    .unwrap_or(1)
                    .max(1) as f32;
                let est_w = (max_chars * font_size * 0.72).max(*font_size * 1.6) + 16.0;
                let est_h = line_count * (*font_size * 1.3) + 10.0;
                PixelRect::new(pos.x, pos.y, est_w, est_h)
            }
            AnnotationKind::Mosaic {
                points,
                is_rect,
                brush_radius,
                ..
            } => {
                if *is_rect && points.len() >= 2 {
                    PixelRect::from_two_points(points[0], points[1])
                } else if points.is_empty() {
                    PixelRect::new(0.0, 0.0, 0.0, 0.0)
                } else {
                    let mut min_x = f32::MAX;
                    let mut min_y = f32::MAX;
                    let mut max_x = f32::MIN;
                    let mut max_y = f32::MIN;
                    for p in points {
                        min_x = min_x.min(p.x - brush_radius);
                        min_y = min_y.min(p.y - brush_radius);
                        max_x = max_x.max(p.x + brush_radius);
                        max_y = max_y.max(p.y + brush_radius);
                    }
                    PixelRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
                }
            }
        }
    }

    pub fn hit_test(&self, pt: PixelPoint, tolerance: f32) -> bool {
        match &self.kind {
            AnnotationKind::Rect {
                start,
                end,
                stroke_width,
                fill_color,
                ..
            } => {
                let rect = PixelRect::from_two_points(*start, *end);
                let pad = tolerance + stroke_width * 0.5;
                let outer = PixelRect::new(
                    rect.x - pad,
                    rect.y - pad,
                    rect.w + pad * 2.0,
                    rect.h + pad * 2.0,
                );
                if !outer.contains(pt) {
                    return false;
                }
                if fill_color.is_some() || rect.w < pad * 2.0 || rect.h < pad * 2.0 {
                    return true;
                }
                let inner = PixelRect::new(
                    rect.x + pad,
                    rect.y + pad,
                    (rect.w - pad * 2.0).max(0.0),
                    (rect.h - pad * 2.0).max(0.0),
                );
                !inner.contains(pt)
            }
            AnnotationKind::Ellipse {
                start,
                end,
                stroke_width,
                fill_color,
                ..
            } => {
                let rect = PixelRect::from_two_points(*start, *end);
                if rect.w < 1.0 || rect.h < 1.0 {
                    return false;
                }
                let cx = rect.x + rect.w * 0.5;
                let cy = rect.y + rect.h * 0.5;
                let rx = (rect.w * 0.5).max(1.0);
                let ry = (rect.h * 0.5).max(1.0);
                let norm = ((pt.x - cx) / rx).powi(2) + ((pt.y - cy) / ry).powi(2);
                if fill_color.is_some() {
                    norm <= 1.15
                } else {
                    let tol = (tolerance + stroke_width * 0.5) / rx.min(ry);
                    (norm.sqrt() - 1.0).abs() <= tol.max(0.12)
                }
            }
            AnnotationKind::Arrow {
                start,
                end,
                stroke_width,
                ..
            } => dist_point_to_segment(pt, *start, *end) <= tolerance + stroke_width * 0.5 + 4.0,
            AnnotationKind::Brush {
                points,
                stroke_width,
                is_highlighter,
                ..
            } => {
                let radius = if *is_highlighter {
                    *stroke_width * 1.5
                } else {
                    *stroke_width * 0.5
                };
                if points.len() == 1 {
                    points[0].distance_to(pt) <= tolerance + radius + 3.0
                } else {
                    points
                        .windows(2)
                        .any(|w| dist_point_to_segment(pt, w[0], w[1]) <= tolerance + radius + 3.0)
                }
            }
            AnnotationKind::Text { .. } => {
                let b = self.bounds();
                let expanded = PixelRect::new(b.x - 4.0, b.y - 4.0, b.w + 8.0, b.h + 8.0);
                expanded.contains(pt)
            }
            AnnotationKind::Mosaic {
                points,
                is_rect,
                brush_radius,
                ..
            } => {
                if *is_rect && points.len() >= 2 {
                    PixelRect::from_two_points(points[0], points[1]).contains(pt)
                } else {
                    points
                        .iter()
                        .any(|p| p.distance_to(pt) <= *brush_radius + tolerance)
                }
            }
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        match &mut self.kind {
            AnnotationKind::Rect { start, end, .. }
            | AnnotationKind::Ellipse { start, end, .. }
            | AnnotationKind::Arrow { start, end, .. } => {
                *start = start.offset(dx, dy);
                *end = end.offset(dx, dy);
            }
            AnnotationKind::Text { pos, .. } => {
                *pos = pos.offset(dx, dy);
            }
            AnnotationKind::Brush { points, .. } | AnnotationKind::Mosaic { points, .. } => {
                for p in points {
                    *p = p.offset(dx, dy);
                }
            }
        }
    }

    pub fn endpoints(&self) -> Option<(PixelPoint, PixelPoint)> {
        match &self.kind {
            AnnotationKind::Rect { start, end, .. }
            | AnnotationKind::Ellipse { start, end, .. }
            | AnnotationKind::Arrow { start, end, .. } => Some((*start, *end)),
            AnnotationKind::Mosaic {
                points, is_rect, ..
            } if *is_rect && points.len() >= 2 => Some((points[0], points[1])),
            _ => None,
        }
    }

    pub fn set_handle(&mut self, handle: ResizeHandle, pos: PixelPoint) {
        match &mut self.kind {
            AnnotationKind::Rect { start, end, .. }
            | AnnotationKind::Ellipse { start, end, .. }
            | AnnotationKind::Arrow { start, end, .. } => match handle {
                ResizeHandle::Start => *start = pos,
                ResizeHandle::End => *end = pos,
            },
            AnnotationKind::Mosaic {
                points, is_rect, ..
            } if *is_rect && points.len() >= 2 => match handle {
                ResizeHandle::Start => points[0] = pos,
                ResizeHandle::End => points[1] = pos,
            },
            _ => {}
        }
    }
}

fn dist_point_to_segment(p: PixelPoint, a: PixelPoint, b: PixelPoint) -> f32 {
    let vx = b.x - a.x;
    let vy = b.y - a.y;
    let len_sq = vx * vx + vy * vy;
    if len_sq < 1e-4 {
        return p.distance_to(a);
    }
    let t = (((p.x - a.x) * vx + (p.y - a.y) * vy) / len_sq).clamp(0.0, 1.0);
    let proj = PixelPoint::new(a.x + t * vx, a.y + t * vy);
    p.distance_to(proj)
}

#[derive(Debug, Clone, Default)]
pub struct AnnotationStore {
    pub items: Vec<AnnotationItem>,
    undo_stack: Vec<Vec<AnnotationItem>>,
    redo_stack: Vec<Vec<AnnotationItem>>,
    next_id: u64,
    pub selected_id: Option<u64>,
}

impl AnnotationStore {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_id: 1,
            selected_id: None,
        }
    }

    pub fn can_add_more(&self) -> bool {
        self.items.len() < MAX_ANNOTATION_ITEMS
    }

    pub fn snapshot_for_undo(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(self.items.clone());
        self.redo_stack.clear();
    }

    pub fn add_item(&mut self, kind: AnnotationKind) -> Result<u64, String> {
        if !self.can_add_more() {
            return Err(format!(
                "标注对象已达上限（{} 个），请先删除不需要的标注",
                MAX_ANNOTATION_ITEMS
            ));
        }
        self.snapshot_for_undo();
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(AnnotationItem { id, kind });
        self.selected_id = Some(id);
        Ok(id)
    }

    pub fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo_stack.pop() {
            if self.redo_stack.len() >= MAX_UNDO_STEPS {
                self.redo_stack.remove(0);
            }
            self.redo_stack.push(self.items.clone());
            self.items = prev;
            if let Some(sel) = self.selected_id
                && !self.items.iter().any(|i| i.id == sel)
            {
                self.selected_id = None;
            }
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.redo_stack.pop() {
            if self.undo_stack.len() >= MAX_UNDO_STEPS {
                self.undo_stack.remove(0);
            }
            self.undo_stack.push(self.items.clone());
            self.items = next;
            if let Some(sel) = self.selected_id
                && !self.items.iter().any(|i| i.id == sel)
            {
                self.selected_id = None;
            }
            true
        } else {
            false
        }
    }

    pub fn delete_selected(&mut self) -> bool {
        let Some(sel) = self.selected_id else {
            return false;
        };
        if let Some(idx) = self.items.iter().position(|i| i.id == sel) {
            self.snapshot_for_undo();
            self.items.remove(idx);
            self.selected_id = None;
            true
        } else {
            false
        }
    }

    pub fn hit_test_topmost(&self, pt: PixelPoint, tolerance: f32) -> Option<u64> {
        self.items
            .iter()
            .rev()
            .find(|item| item.hit_test(pt, tolerance))
            .map(|item| item.id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut AnnotationItem> {
        self.items.iter_mut().find(|i| i.id == id)
    }

    pub fn get(&self, id: u64) -> Option<&AnnotationItem> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn bring_selected_forward(&mut self) -> bool {
        let Some(sel) = self.selected_id else {
            return false;
        };
        if let Some(idx) = self.items.iter().position(|i| i.id == sel)
            && idx + 1 < self.items.len()
        {
            self.snapshot_for_undo();
            self.items.swap(idx, idx + 1);
            return true;
        }
        false
    }

    pub fn send_selected_backward(&mut self) -> bool {
        let Some(sel) = self.selected_id else {
            return false;
        };
        if let Some(idx) = self.items.iter().position(|i| i.id == sel)
            && idx > 0
        {
            self.snapshot_for_undo();
            self.items.swap(idx, idx - 1);
            return true;
        }
        false
    }

    pub fn undo_count(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_count(&self) -> usize {
        self.redo_stack.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_undo_redo_and_limits() {
        let mut store = AnnotationStore::new();
        for i in 0..60 {
            let res = store.add_item(AnnotationKind::Rect {
                start: PixelPoint::new(i as f32, 0.0),
                end: PixelPoint::new(i as f32 + 20.0, 20.0),
                stroke_color: RgbaColor::RED,
                stroke_width: 3.0,
                fill_color: None,
                corner_radius: 0.0,
            });
            assert!(res.is_ok());
        }
        assert_eq!(store.items.len(), 60);
        assert_eq!(store.undo_count(), MAX_UNDO_STEPS);

        assert!(store.undo());
        assert_eq!(store.items.len(), 59);
        assert!(store.redo());
        assert_eq!(store.items.len(), 60);
    }

    #[test]
    fn test_max_items_limit() {
        let mut store = AnnotationStore::new();
        for i in 0..MAX_ANNOTATION_ITEMS {
            assert!(
                store
                    .add_item(AnnotationKind::Arrow {
                        start: PixelPoint::new(0.0, i as f32),
                        end: PixelPoint::new(10.0, i as f32),
                        color: RgbaColor::BLUE,
                        stroke_width: 2.0,
                        head_size: 10.0,
                    })
                    .is_ok()
            );
        }
        let err = store.add_item(AnnotationKind::Arrow {
            start: PixelPoint::new(0.0, 0.0),
            end: PixelPoint::new(10.0, 10.0),
            color: RgbaColor::BLUE,
            stroke_width: 2.0,
            head_size: 10.0,
        });
        assert!(err.is_err());
    }

    #[test]
    fn test_hit_test_and_delete() {
        let mut store = AnnotationStore::new();
        let id = store
            .add_item(AnnotationKind::Rect {
                start: PixelPoint::new(10.0, 10.0),
                end: PixelPoint::new(110.0, 110.0),
                stroke_color: RgbaColor::RED,
                stroke_width: 4.0,
                fill_color: None,
                corner_radius: 0.0,
            })
            .unwrap();
        // Border hit
        assert_eq!(
            store.hit_test_topmost(PixelPoint::new(10.0, 50.0), 6.0),
            Some(id)
        );
        // Empty interior miss
        assert_eq!(
            store.hit_test_topmost(PixelPoint::new(60.0, 60.0), 6.0),
            None
        );
        assert!(store.delete_selected());
        assert!(store.items.is_empty());
    }
}
