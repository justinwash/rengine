//! **The stamp tool**: place, move, turn and remove pieces that stand on a
//! [`Grid`], each covering a block of cells.
//!
//! With a kind in hand (`StampTool::kind`), a press on open ground places one
//! there, centred on the pointer; a press on a piece picks it up instead, to be
//! dragged. With no kind in hand, presses only select and drag. R turns the
//! selection (or the piece in hand) a quarter, Delete or a right-click removes.
//! The topmost piece wins a hit: the last in the list.

use super::{outline, Grid, Pointer, ToolStyle, View2D};
use crate::canvas::Canvas;

/// One piece on the grid: a kind, the lower-left cell it covers, and how many
/// quarter turns it stands at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub kind: usize,
    pub i: i32,
    pub j: i32,
    pub quarter: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StampEdit {
    Placed(usize),
    /// Being dragged; sent every frame it moves.
    Moved(usize),
    /// The drag ended.
    Dropped(usize),
    Turned(usize),
    Removed(usize),
    Selected(Option<usize>),
    /// The kind under the pointer, picked up with the secondary button on a
    /// piece while a kind is in hand.
    Picked(usize),
}

#[derive(Clone, Debug, Default)]
pub struct StampTool {
    /// The kind a press on open ground places. `None`: select and move only.
    pub kind: Option<usize>,
    /// The turn the next placed piece stands at.
    pub quarter: u8,
    pub hover: Option<usize>,
    pub selected: Option<usize>,
    /// The cell under the pointer, when it is over the area being edited.
    pub cell: Option<(i32, i32)>,
    dragging: Option<usize>,
    /// The dragged piece's lower-left cell, relative to the pointer's cell.
    grab: (i32, i32),
}

impl StampTool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn dragging(&self) -> Option<usize> {
        self.dragging
    }

    /// Where a piece of `kind` would go if placed now, centred on the pointer:
    /// for drawing a ghost of it.
    pub fn ghost(&self, footprint: &dyn Fn(usize, u8) -> (i32, i32)) -> Option<Stamp> {
        let (kind, (ci, cj)) = (self.kind?, self.cell?);
        if self.hover.is_some() || self.dragging.is_some() {
            return None;
        }
        let (w, h) = footprint(kind, self.quarter);
        Some(Stamp { kind, i: ci - w / 2, j: cj - h / 2, quarter: self.quarter })
    }

    /// The topmost piece covering `cell`.
    pub fn hit(stamps: &[Stamp], cell: (i32, i32), footprint: &dyn Fn(usize, u8) -> (i32, i32)) -> Option<usize> {
        stamps.iter().enumerate().rev().find_map(|(k, s)| {
            let (w, h) = footprint(s.kind, s.quarter);
            (cell.0 >= s.i && cell.0 < s.i + w && cell.1 >= s.j && cell.1 < s.j + h).then_some(k)
        })
    }

    /// Apply one frame of input to `stamps`. `footprint(kind, quarter)` is a
    /// kind's size in cells at that turn.
    pub fn update(
        &mut self,
        p: &Pointer,
        view: &dyn View2D,
        grid: &Grid,
        stamps: &mut Vec<Stamp>,
        footprint: &dyn Fn(usize, u8) -> (i32, i32),
    ) -> Vec<StampEdit> {
        let mut edits = Vec::new();
        let cell = grid.cell_of(view.to_world(p.pos));
        self.cell = p.over.then_some(cell);
        if self.selected.is_some_and(|k| k >= stamps.len()) {
            self.selected = None;
        }

        if let Some(k) = self.dragging {
            if k >= stamps.len() {
                self.dragging = None;
            } else if p.down {
                let (i, j) = (cell.0 + self.grab.0, cell.1 + self.grab.1);
                if (stamps[k].i, stamps[k].j) != (i, j) {
                    stamps[k].i = i;
                    stamps[k].j = j;
                    edits.push(StampEdit::Moved(k));
                }
            } else {
                self.dragging = None;
                edits.push(StampEdit::Dropped(k));
            }
        }
        if self.dragging.is_none() {
            self.hover = if p.over { Self::hit(stamps, cell, footprint) } else { None };
        }

        if p.pressed && p.over && self.dragging.is_none() {
            match (self.hover, self.kind) {
                (Some(k), _) => {
                    self.dragging = Some(k);
                    self.grab = (stamps[k].i - cell.0, stamps[k].j - cell.1);
                    if self.selected != Some(k) {
                        self.selected = Some(k);
                        edits.push(StampEdit::Selected(Some(k)));
                    }
                }
                (None, Some(kind)) => {
                    let (w, h) = footprint(kind, self.quarter);
                    let (i, j) = (cell.0 - w / 2, cell.1 - h / 2);
                    let fits = grid.contains((i, j)) && grid.contains((i + w - 1, j + h - 1));
                    if fits {
                        stamps.push(Stamp { kind, i, j, quarter: self.quarter });
                        let k = stamps.len() - 1;
                        edits.push(StampEdit::Placed(k));
                        self.selected = Some(k);
                        edits.push(StampEdit::Selected(Some(k)));
                    }
                }
                (None, None) => {
                    if self.selected.take().is_some() {
                        edits.push(StampEdit::Selected(None));
                    }
                }
            }
        }

        if p.rotate {
            match self.selected {
                Some(k) => {
                    stamps[k].quarter = (stamps[k].quarter + 1) % 4;
                    edits.push(StampEdit::Turned(k));
                }
                None => self.quarter = (self.quarter + 1) % 4,
            }
        }

        if p.alt_pressed && p.over && self.dragging.is_none() {
            if let (Some(k), Some(_)) = (self.hover, self.kind.filter(|_| p.shift)) {
                // Shift + right-click with a kind in hand: pick the kind up.
                self.kind = Some(stamps[k].kind);
                edits.push(StampEdit::Picked(stamps[k].kind));
            } else if let Some(k) = self.hover {
                edits.extend(self.remove(stamps, k));
            }
        } else if p.delete && self.dragging.is_none() {
            if let Some(k) = self.selected {
                edits.extend(self.remove(stamps, k));
            }
        }
        edits
    }

    fn remove(&mut self, stamps: &mut Vec<Stamp>, k: usize) -> Vec<StampEdit> {
        let mut edits = vec![StampEdit::Removed(k)];
        stamps.remove(k);
        self.hover = None;
        match self.selected {
            Some(s) if s == k => {
                self.selected = None;
                edits.push(StampEdit::Selected(None));
            }
            Some(s) if s > k => self.selected = Some(s - 1),
            _ => {}
        }
        edits
    }

    /// Outline the hovered and selected pieces, and where the piece in hand
    /// would go.
    pub fn draw(
        &self,
        canvas: &mut Canvas,
        view: &dyn View2D,
        grid: &Grid,
        stamps: &[Stamp],
        footprint: &dyn Fn(usize, u8) -> (i32, i32),
        style: &ToolStyle,
    ) {
        let mut box_of = |s: &Stamp, color| {
            let (lo, hi) = grid.block((s.i, s.j), footprint(s.kind, s.quarter));
            outline(canvas, view, lo, hi, style.thickness, color);
        };
        if let Some(s) = self.hover.and_then(|k| stamps.get(k)) {
            box_of(s, style.hover);
        }
        if let Some(s) = self.selected.and_then(|k| stamps.get(k)) {
            box_of(s, style.selected);
        }
        if let Some(g) = self.ghost(footprint) {
            let fits = grid.contains((g.i, g.j)) && {
                let (w, h) = footprint(g.kind, g.quarter);
                grid.contains((g.i + w - 1, g.j + h - 1))
            };
            box_of(&g, if fits { style.line } else { style.danger });
        }
    }
}
