//! **The path tool**: reshape a polyline by its points. Drag a point to move it,
//! press on a segment to put a new point there (and drag it), right-click a
//! point or press Delete on the selected one to take it out.

use super::{Pointer, ToolStyle, View2D};
use crate::canvas::Canvas;
use glam::Vec2;

/// What the pointer is over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathHover {
    Point(usize),
    /// The segment from point `.0` to the next, at world point `.1`.
    Segment(usize, Vec2),
}

/// What an update changed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathEdit {
    /// A point is being dragged; sent every frame it moves.
    Moved(usize),
    /// The drag of a point ended. A caller with costly work to do on an edit
    /// (re-solving a lap) waits for this rather than doing it every `Moved`.
    Dropped(usize),
    Inserted(usize),
    Removed(usize),
    Selected(Option<usize>),
}

#[derive(Clone, Debug, Default)]
pub struct PathTool {
    pub hover: Option<PathHover>,
    pub selected: Option<usize>,
    dragging: Option<usize>,
    /// Where on the dragged point the press landed, so it does not jump.
    grab: Vec2,
}

impl PathTool {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a point is being dragged.
    pub fn dragging(&self) -> Option<usize> {
        self.dragging
    }

    /// What the pointer at screen `pos` is over, nearest first: a point, then a
    /// segment, within `reach` screen units.
    pub fn hit(&self, view: &dyn View2D, points: &[Vec2], closed: bool, pos: Vec2, reach: f32) -> Option<PathHover> {
        let near_point = points
            .iter()
            .enumerate()
            .map(|(i, p)| (i, view.to_screen(*p).distance(pos)))
            .filter(|(_, d)| *d <= reach)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((i, _)) = near_point {
            return Some(PathHover::Point(i));
        }
        let segments = if closed { points.len() } else { points.len().saturating_sub(1) };
        let mut best: Option<(usize, Vec2, f32)> = None;
        for i in 0..segments {
            let (a, b) = (view.to_screen(points[i]), view.to_screen(points[(i + 1) % points.len()]));
            let ab = b - a;
            let len2 = ab.length_squared();
            if len2 <= f32::EPSILON {
                continue;
            }
            let t = ((pos - a).dot(ab) / len2).clamp(0.0, 1.0);
            let on = a + ab * t;
            let d = on.distance(pos);
            if d <= reach && best.is_none_or(|(_, _, bd)| d < bd) {
                best = Some((i, view.to_world(on), d));
            }
        }
        best.map(|(i, at, _)| PathHover::Segment(i, at))
    }

    /// Apply one frame of input to `points`. A path never drops below
    /// `min_points`.
    pub fn update(
        &mut self,
        p: &Pointer,
        view: &dyn View2D,
        points: &mut Vec<Vec2>,
        closed: bool,
        min_points: usize,
        style: &ToolStyle,
    ) -> Vec<PathEdit> {
        let mut edits = Vec::new();
        if self.selected.is_some_and(|i| i >= points.len()) {
            self.selected = None;
        }
        if let Some(i) = self.dragging {
            if i >= points.len() {
                self.dragging = None;
            } else if p.down {
                let to = view.to_world(p.pos) + self.grab;
                if to != points[i] {
                    points[i] = to;
                    edits.push(PathEdit::Moved(i));
                }
                self.hover = Some(PathHover::Point(i));
                return edits;
            } else {
                self.dragging = None;
                edits.push(PathEdit::Dropped(i));
            }
        }
        self.hover = if p.over { self.hit(view, points, closed, p.pos, style.handle_px * 1.6) } else { None };

        if p.pressed && p.over {
            match self.hover {
                Some(PathHover::Point(i)) => {
                    self.grab = points[i] - view.to_world(p.pos);
                    self.dragging = Some(i);
                    if self.selected != Some(i) {
                        self.selected = Some(i);
                        edits.push(PathEdit::Selected(Some(i)));
                    }
                }
                Some(PathHover::Segment(i, at)) => {
                    let index = i + 1;
                    points.insert(index, at);
                    edits.push(PathEdit::Inserted(index));
                    self.grab = Vec2::ZERO;
                    self.dragging = Some(index);
                    self.selected = Some(index);
                    edits.push(PathEdit::Selected(Some(index)));
                }
                None => {
                    if self.selected.is_some() {
                        self.selected = None;
                        edits.push(PathEdit::Selected(None));
                    }
                }
            }
        }

        let remove = match (p.alt_pressed && p.over, self.hover, p.delete) {
            (true, Some(PathHover::Point(i)), _) => Some(i),
            (_, _, true) => self.selected,
            _ => None,
        };
        if let Some(i) = remove {
            if points.len() > min_points {
                points.remove(i);
                edits.push(PathEdit::Removed(i));
                self.hover = None;
                if self.selected == Some(i) {
                    self.selected = None;
                    edits.push(PathEdit::Selected(None));
                } else if let Some(s) = self.selected.filter(|s| *s > i) {
                    self.selected = Some(s - 1);
                }
            }
        }
        edits
    }

    /// Draw the path's line and its handles: the hovered one and the selected
    /// one marked, and where a press on a segment would put a new point.
    pub fn draw(&self, canvas: &mut Canvas, view: &dyn View2D, points: &[Vec2], closed: bool, style: &ToolStyle) {
        if points.is_empty() {
            return;
        }
        let mut line: Vec<(f32, f32)> = points.iter().map(|p| {
            let s = view.to_screen(*p);
            (s.x, s.y)
        }).collect();
        if closed && line.len() > 2 {
            line.push(line[0]);
        }
        canvas.polyline(&line, style.thickness, style.line);
        let r = style.handle_px;
        for (i, p) in points.iter().enumerate() {
            let s = view.to_screen(*p);
            let color = if self.selected == Some(i) {
                style.selected
            } else if self.hover == Some(PathHover::Point(i)) {
                style.hover
            } else {
                style.handle
            };
            canvas.circle_filled(s.x, s.y, r, 16, color);
            canvas.circle(s.x, s.y, r + 1.5, 1.5, 16, crate::assets::Color::from_srgb8(20, 20, 24, 220));
        }
        if let Some(PathHover::Segment(_, at)) = self.hover {
            let s = view.to_screen(at);
            canvas.circle(s.x, s.y, r * 0.8, style.thickness, 16, style.hover);
        }
    }
}
