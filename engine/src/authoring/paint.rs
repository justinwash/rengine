//! **The paint tool**: brush a value into the cells of a [`Grid`]. Press and drag
//! to paint (the stroke is continuous however fast the pointer moves), right-
//! click to pick up the value under the pointer.

use super::{outline, Grid, Pointer, ToolStyle, View2D};
use crate::canvas::Canvas;

#[derive(Clone, Debug, PartialEq)]
pub enum PaintEdit {
    /// These cells took the brush's value this frame.
    Painted(Vec<(i32, i32)>),
    /// The stroke ended: a good moment to save, or to record an undo step.
    StrokeFinished,
    /// The value under the pointer, picked up with the secondary button.
    Picked(u8),
}

#[derive(Clone, Debug)]
pub struct PaintTool {
    /// The value painted.
    pub value: u8,
    /// Brush radius in cells: 0 paints one cell, 1 a 3x3 block, and so on.
    pub radius: i32,
    pub hover: Option<(i32, i32)>,
    last: Option<(i32, i32)>,
}

impl Default for PaintTool {
    fn default() -> Self {
        Self { value: 0, radius: 0, hover: None, last: None }
    }
}

impl PaintTool {
    pub fn new(value: u8) -> Self {
        Self { value, ..Self::default() }
    }

    /// Whether a stroke is under way.
    pub fn painting(&self) -> bool {
        self.last.is_some()
    }

    /// Apply one frame of input to `cells`, a row-major `grid.w * grid.h` array.
    pub fn update(&mut self, p: &Pointer, view: &dyn View2D, grid: &Grid, cells: &mut [u8]) -> Vec<PaintEdit> {
        let mut edits = Vec::new();
        let here = grid.cell_of(view.to_world(p.pos));
        self.hover = p.over.then_some(here);

        if p.alt_pressed && p.over {
            if let Some(k) = grid.index(here) {
                self.value = cells[k];
                edits.push(PaintEdit::Picked(cells[k]));
            }
        }
        let from = match self.last {
            Some(last) if p.down => Some(last),
            Some(_) => {
                self.last = None;
                edits.push(PaintEdit::StrokeFinished);
                None
            }
            None if p.pressed && p.over => Some(here),
            None => None,
        };
        if let Some(from) = from {
            let mut changed = Vec::new();
            for (ci, cj) in line_cells(from, here) {
                for dj in -self.radius..=self.radius {
                    for di in -self.radius..=self.radius {
                        if di * di + dj * dj > self.radius * self.radius + self.radius {
                            continue;
                        }
                        let cell = (ci + di, cj + dj);
                        if let Some(k) = grid.index(cell) {
                            if cells[k] != self.value {
                                cells[k] = self.value;
                                changed.push(cell);
                            }
                        }
                    }
                }
            }
            if !changed.is_empty() {
                edits.push(PaintEdit::Painted(changed));
            }
            self.last = Some(here);
        }
        edits
    }

    /// Outline the brush where it would paint.
    pub fn draw(&self, canvas: &mut Canvas, view: &dyn View2D, grid: &Grid, style: &ToolStyle) {
        let Some((i, j)) = self.hover else { return };
        let r = self.radius;
        let (lo, hi) = grid.block((i - r, j - r), (2 * r + 1, 2 * r + 1));
        outline(canvas, view, lo, hi, style.thickness, if self.painting() { style.selected } else { style.hover });
    }
}

/// The cells on the straight line from `a` to `b`, both ends included.
fn line_cells(a: (i32, i32), b: (i32, i32)) -> Vec<(i32, i32)> {
    let (mut x, mut y) = a;
    let (dx, dy) = ((b.0 - a.0).abs(), -(b.1 - a.1).abs());
    let (sx, sy) = ((b.0 - a.0).signum(), (b.1 - a.1).signum());
    let mut err = dx + dy;
    let mut out = vec![(x, y)];
    while (x, y) != b {
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
        out.push((x, y));
    }
    out
}
