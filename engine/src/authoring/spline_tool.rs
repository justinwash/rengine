//! **The spline tool**: shape a [`Spline`] by its anchors and handles.
//!
//! - Drag an anchor to move it; drag one of the selected anchor's handles to
//!   shape the curve either side of it (the anchor becomes shaped).
//!   Double-click an anchor to make its handles auto again.
//! - Press on the curve to put a new anchor there, and drag it.
//! - On an open path with appending on, press in empty space to add an anchor
//!   at the end; press the first anchor to close the loop.
//! - Right-click an anchor, or press Delete with one selected, to take it out.
//! - With a value per anchor turned on, each anchor shows two ticks square to
//!   the path at `value / 2` either side (a road's edges, for a width); drag one
//!   to set the anchor's value.
//! - **Markers** are the caller's positions on the path ([`PathParam`]s):
//!   drag one along the path. Adding or removing an anchor keeps each marker
//!   where it was on the ground.
//!
//! Like the other tools it owns none of the data: it edits the caller's spline
//! and markers and reports what it changed.

use super::{Pointer, ToolStyle, View2D};
use crate::assets::Color;
use crate::canvas::Canvas;
use crate::math::spline::{Anchor, PathParam, Spline, SplinePath};
use glam::{DVec2, Vec2};

static WHITE: [Color; 1] = [Color::new(1.0, 1.0, 1.0, 1.0)];

/// A second press on the same anchor inside this long is a double-click.
const DOUBLE_CLICK_SECS: f64 = 0.35;

/// What the pointer is over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SplineHover {
    Anchor(usize),
    HandleIn(usize),
    HandleOut(usize),
    /// One of anchor `.0`'s value ticks.
    Value(usize),
    Marker(usize),
    /// The curve, at parameter `.0` and world point `.1`.
    Curve(PathParam, Vec2),
}

/// What an update changed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SplineEdit {
    /// An anchor is being dragged; sent every frame it moves.
    Moved(usize),
    /// A handle of the anchor is being dragged.
    Shaped(usize),
    /// An anchor's value is being dragged.
    Value(usize),
    /// A marker is being dragged along the path.
    Marker(usize),
    /// A drag of any kind ended. A caller with costly work to do on an edit
    /// can wait for this rather than doing it every frame of the drag.
    Dropped,
    /// An anchor was put in at this index (on the curve, or at the end).
    Inserted(usize),
    Removed(usize),
    /// An open path was closed.
    Closed,
    /// An anchor's handles went back to auto.
    MadeAuto(usize),
    Selected(Option<usize>),
}

/// What the tool may do, and how it draws.
#[derive(Clone, Copy, Debug)]
pub struct SplineToolOptions {
    /// A path never drops below this many anchors.
    pub min_anchors: usize,
    /// On an open path, a press in empty space adds an anchor at the end, and
    /// a press on the first anchor closes the loop.
    pub append: bool,
    /// Show and edit a value per anchor, this being the value of an anchor
    /// that has none.
    pub value_default: Option<f64>,
    /// The range a dragged value is held to.
    pub value_range: (f64, f64),
    /// How each marker is drawn, by index; markers past the end use the last.
    pub marker_colors: &'static [Color],
}

impl Default for SplineToolOptions {
    fn default() -> Self {
        Self {
            min_anchors: 3,
            append: false,
            value_default: None,
            value_range: (0.0, f64::INFINITY),
            marker_colors: &WHITE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    Anchor(usize, DVec2),
    HandleIn(usize),
    HandleOut(usize),
    Value(usize),
    Marker(usize),
}

#[derive(Clone, Debug, Default)]
pub struct SplineTool {
    pub hover: Option<SplineHover>,
    pub selected: Option<usize>,
    drag: Option<Drag>,
    /// The last press on an anchor: when, and which.
    last_press: Option<(f64, usize)>,
}

fn d(v: Vec2) -> DVec2 {
    v.as_dvec2()
}

fn f(v: DVec2) -> Vec2 {
    v.as_vec2()
}

/// The world flattening step that keeps the drawn curve within a pixel or so.
fn screen_step(view: &dyn View2D) -> f64 {
    (3.0 / view.scale().max(1e-6)) as f64
}

/// Where anchor `i`'s two value ticks are, if values are on.
fn value_ticks(spline: &Spline, i: usize, opts: &SplineToolOptions) -> Option<(DVec2, DVec2, DVec2)> {
    let default = opts.value_default?;
    let a = spline.anchors[i];
    let (dir, _, _) = spline.resolved(i);
    let normal = dir.perp();
    let half = a.value.unwrap_or(default) * 0.5;
    Some((a.pos + normal * half, a.pos - normal * half, normal))
}

impl SplineTool {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether something is being dragged.
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// What the pointer at screen `pos` is over, within `reach` screen units:
    /// the selected anchor's handles first, then the nearest anchor, value tick
    /// or marker, then the curve.
    pub fn hit(
        &self,
        view: &dyn View2D,
        spline: &Spline,
        path: &SplinePath,
        markers: &[PathParam],
        opts: &SplineToolOptions,
        pos: Vec2,
        reach: f32,
    ) -> Option<SplineHover> {
        let near = |w: DVec2| view.to_screen(f(w)).distance(pos);
        if let Some(i) = self.selected.filter(|i| *i < spline.len()) {
            let (inn, out) = spline.handle_points(i);
            let (di, dout) = (near(inn), near(out));
            if dout <= reach && dout <= di {
                return Some(SplineHover::HandleOut(i));
            }
            if di <= reach {
                return Some(SplineHover::HandleIn(i));
            }
        }
        // Anchors, value ticks and markers all sit on or by the line: the
        // nearest one within reach wins, so a marker on top of an anchor can
        // still be taken.
        let mut best: Option<(SplineHover, f32)> = None;
        let mut offer = |hover: SplineHover, dist: f32| {
            if dist <= reach && best.is_none_or(|(_, b)| dist < b) {
                best = Some((hover, dist));
            }
        };
        for (i, a) in spline.anchors.iter().enumerate() {
            offer(SplineHover::Anchor(i), near(a.pos));
        }
        for i in 0..spline.len() {
            if let Some((l, r, _)) = value_ticks(spline, i, opts) {
                offer(SplineHover::Value(i), near(l).min(near(r)));
            }
        }
        for (m, u) in markers.iter().enumerate() {
            offer(SplineHover::Marker(m), near(path.at_param(*u).pos));
        }
        if let Some((hover, _)) = best {
            return Some(hover);
        }
        if spline.segment_count() > 0 {
            let on = path.nearest(d(view.to_world(pos)));
            if near(on.pos) <= reach {
                return Some(SplineHover::Curve(on.param, f(on.pos)));
            }
        }
        None
    }

    /// Apply one frame of input to `spline` and `markers`.
    pub fn update(
        &mut self,
        p: &Pointer,
        view: &dyn View2D,
        spline: &mut Spline,
        markers: &mut [PathParam],
        opts: &SplineToolOptions,
        style: &ToolStyle,
    ) -> Vec<SplineEdit> {
        let mut edits = Vec::new();
        if self.selected.is_some_and(|i| i >= spline.len()) {
            self.selected = None;
        }
        let world = d(view.to_world(p.pos));

        if let Some(drag) = self.drag {
            if p.down {
                match drag {
                    Drag::Anchor(i, grab) if i < spline.len() => {
                        let to = world + grab;
                        if to != spline.anchors[i].pos {
                            spline.anchors[i].pos = to;
                            edits.push(SplineEdit::Moved(i));
                        }
                    }
                    Drag::HandleIn(i) if i < spline.len() => {
                        spline.set_handle_in(i, world);
                        edits.push(SplineEdit::Shaped(i));
                    }
                    Drag::HandleOut(i) if i < spline.len() => {
                        spline.set_handle_out(i, world);
                        edits.push(SplineEdit::Shaped(i));
                    }
                    Drag::Value(i) if i < spline.len() => {
                        if let Some((_, _, normal)) = value_ticks(spline, i, opts) {
                            let half = (world - spline.anchors[i].pos).dot(normal).abs();
                            let v = (half * 2.0).clamp(opts.value_range.0, opts.value_range.1);
                            if spline.anchors[i].value != Some(v) {
                                spline.anchors[i].value = Some(v);
                                edits.push(SplineEdit::Value(i));
                            }
                        }
                    }
                    Drag::Marker(m) if m < markers.len() => {
                        let path = SplinePath::new(spline, screen_step(view));
                        let u = path.nearest(world).param;
                        if u != markers[m] {
                            markers[m] = u;
                            edits.push(SplineEdit::Marker(m));
                        }
                    }
                    _ => self.drag = None,
                }
                if self.drag.is_some() {
                    return edits;
                }
            } else {
                self.drag = None;
                edits.push(SplineEdit::Dropped);
            }
        }

        let path = SplinePath::new(spline, screen_step(view));
        self.hover = if p.over {
            self.hit(view, spline, &path, markers, opts, p.pos, style.handle_px * 1.6)
        } else {
            None
        };

        if p.pressed && p.over {
            let double = |last: Option<(f64, usize)>, i: usize| {
                last.is_some_and(|(t, j)| j == i && p.time - t <= DOUBLE_CLICK_SECS)
            };
            match self.hover {
                Some(SplineHover::Anchor(0)) if opts.append && !spline.closed && spline.len() >= 3 => {
                    spline.closed = true;
                    edits.push(SplineEdit::Closed);
                    self.last_press = None;
                }
                Some(SplineHover::Anchor(i)) => {
                    if double(self.last_press, i) {
                        spline.set_auto(i);
                        edits.push(SplineEdit::MadeAuto(i));
                        self.last_press = None;
                    } else {
                        self.last_press = Some((p.time, i));
                        self.drag = Some(Drag::Anchor(i, spline.anchors[i].pos - world));
                    }
                    self.select(Some(i), &mut edits);
                }
                Some(SplineHover::HandleIn(i)) => self.drag = Some(Drag::HandleIn(i)),
                Some(SplineHover::HandleOut(i)) => self.drag = Some(Drag::HandleOut(i)),
                Some(SplineHover::Value(i)) => {
                    self.drag = Some(Drag::Value(i));
                    self.select(Some(i), &mut edits);
                }
                Some(SplineHover::Marker(m)) => self.drag = Some(Drag::Marker(m)),
                Some(SplineHover::Curve(u, at)) => {
                    let (k, _) = spline.split_param(u);
                    let index = k + 1;
                    let kept = marker_points(spline, markers);
                    spline.anchors.insert(index, Anchor::new(d(at)));
                    replace_markers(spline, markers, &kept, view);
                    edits.push(SplineEdit::Inserted(index));
                    self.drag = Some(Drag::Anchor(index, DVec2::ZERO));
                    self.last_press = Some((p.time, index));
                    self.select(Some(index), &mut edits);
                }
                None if opts.append && !spline.closed => {
                    spline.anchors.push(Anchor::new(world));
                    let index = spline.len() - 1;
                    edits.push(SplineEdit::Inserted(index));
                    self.drag = Some(Drag::Anchor(index, DVec2::ZERO));
                    self.last_press = Some((p.time, index));
                    self.select(Some(index), &mut edits);
                }
                None => self.select(None, &mut edits),
            }
        }

        let remove = match (p.alt_pressed && p.over, self.hover, p.delete) {
            (true, Some(SplineHover::Anchor(i)), _) => Some(i),
            (_, _, true) => self.selected,
            _ => None,
        };
        if let Some(i) = remove {
            if spline.len() > opts.min_anchors {
                let kept = marker_points(spline, markers);
                spline.anchors.remove(i);
                if spline.len() < 3 {
                    spline.closed = false;
                }
                replace_markers(spline, markers, &kept, view);
                edits.push(SplineEdit::Removed(i));
                self.hover = None;
                if self.selected == Some(i) {
                    self.select(None, &mut edits);
                } else if let Some(s) = self.selected.filter(|s| *s > i) {
                    self.selected = Some(s - 1);
                }
            }
        }
        edits
    }

    fn select(&mut self, to: Option<usize>, edits: &mut Vec<SplineEdit>) {
        if self.selected != to {
            self.selected = to;
            edits.push(SplineEdit::Selected(to));
        }
    }

    /// Draw the curve, anchors, the selected anchor's handles, value ticks and
    /// markers. What the path *is* (a road) is the caller's to draw beneath.
    pub fn draw(
        &self,
        canvas: &mut Canvas,
        view: &dyn View2D,
        spline: &Spline,
        markers: &[PathParam],
        opts: &SplineToolOptions,
        style: &ToolStyle,
    ) {
        if spline.is_empty() {
            return;
        }
        let dark = Color::from_srgb8(20, 20, 24, 220);
        let scr = |w: DVec2| view.to_screen(f(w));
        let path = SplinePath::new(spline, screen_step(view));
        if spline.segment_count() > 0 {
            let line: Vec<(f32, f32)> = path
                .sample(screen_step(view) * 2.0)
                .iter()
                .map(|pt| scr(pt.pos))
                .chain(spline.closed.then(|| scr(path.at(0.0).pos)))
                .map(|s| (s.x, s.y))
                .collect();
            canvas.polyline(&line, style.thickness, style.line);
        }
        if let Some(Drag::Marker(_)) | None = self.drag {
            if let Some(SplineHover::Curve(_, at)) = self.hover {
                let s = view.to_screen(at);
                canvas.circle(s.x, s.y, style.handle_px * 0.8, style.thickness, 16, style.hover);
            }
        }
        if opts.value_default.is_some() {
            for i in 0..spline.len() {
                let Some((l, r, normal)) = value_ticks(spline, i, opts) else { continue };
                let color = if self.hover == Some(SplineHover::Value(i)) || self.drag == Some(Drag::Value(i)) {
                    style.hover
                } else {
                    style.handle
                };
                // Short bars along the path at each edge, on a dark backing so
                // they read on any ground.
                let along = view.to_screen(f(spline.anchors[i].pos + normal.perp())) - scr(spline.anchors[i].pos);
                let along = if along.length() > 0.0 { along.normalize() * style.handle_px } else { Vec2::ZERO };
                for end in [l, r] {
                    let s = scr(end);
                    canvas.line(s.x - along.x, s.y - along.y, s.x + along.x, s.y + along.y, style.thickness + 3.0, dark);
                    canvas.line(s.x - along.x, s.y - along.y, s.x + along.x, s.y + along.y, style.thickness + 1.0, color);
                }
            }
        }
        for (m, u) in markers.iter().enumerate() {
            let pt = path.at_param(*u);
            let color = opts.marker_colors[m.min(opts.marker_colors.len().saturating_sub(1))];
            let s = scr(pt.pos);
            let across = view.to_screen(f(pt.pos + pt.normal)) - s;
            let across = if across.length() > 0.0 { across.normalize() * style.handle_px * 1.8 } else { Vec2::ZERO };
            let lit = self.hover == Some(SplineHover::Marker(m)) || self.drag == Some(Drag::Marker(m));
            canvas.line(s.x - across.x, s.y - across.y, s.x + across.x, s.y + across.y, style.thickness + 4.0, dark);
            canvas.line(
                s.x - across.x,
                s.y - across.y,
                s.x + across.x,
                s.y + across.y,
                style.thickness + 2.0,
                if lit { style.hover } else { color },
            );
        }
        if let Some(i) = self.selected.filter(|i| *i < spline.len()) {
            let (inn, out) = spline.handle_points(i);
            let a = scr(spline.anchors[i].pos);
            for (h, which) in [(inn, SplineHover::HandleIn(i)), (out, SplineHover::HandleOut(i))] {
                let s = scr(h);
                canvas.line(a.x, a.y, s.x, s.y, 1.5, style.selected);
                let lit = self.hover == Some(which)
                    || matches!((self.drag, which), (Some(Drag::HandleIn(j)), SplineHover::HandleIn(k)) if j == k)
                    || matches!((self.drag, which), (Some(Drag::HandleOut(j)), SplineHover::HandleOut(k)) if j == k);
                let r = style.handle_px * 0.7;
                canvas.rect(s.x - r - 1.0, s.y - r - 1.0, r * 2.0 + 2.0, r * 2.0 + 2.0, dark);
                canvas.rect(s.x - r, s.y - r, r * 2.0, r * 2.0, if lit { style.hover } else { style.selected });
            }
        }
        let r = style.handle_px;
        for (i, a) in spline.anchors.iter().enumerate() {
            let s = scr(a.pos);
            let color = if self.selected == Some(i) {
                style.selected
            } else if self.hover == Some(SplineHover::Anchor(i)) {
                style.hover
            } else {
                style.handle
            };
            canvas.circle_filled(s.x, s.y, r, 16, color);
            canvas.circle(s.x, s.y, r + 1.5, 1.5, 16, dark);
            // Shaped anchors wear a ring, so auto ones read at a glance.
            if !matches!(a.handles, crate::math::spline::Handles::Auto) {
                canvas.circle(s.x, s.y, r * 0.45, 1.5, 12, dark);
            }
        }
        // On an open path being drawn, ring the first anchor: press it to close.
        if opts.append && !spline.closed && spline.len() >= 3 {
            let s = scr(spline.anchors[0].pos);
            let color = if self.hover == Some(SplineHover::Anchor(0)) { style.hover } else { style.line };
            canvas.circle(s.x, s.y, r * 1.9, style.thickness, 20, color);
        }
    }
}

/// Where each marker is on the ground, before an anchor goes in or out.
fn marker_points(spline: &Spline, markers: &[PathParam]) -> Vec<DVec2> {
    markers.iter().map(|u| spline.point_at_param(*u)).collect()
}

/// Put each marker back on the nearest point of the changed path.
fn replace_markers(spline: &Spline, markers: &mut [PathParam], kept: &[DVec2], view: &dyn View2D) {
    if markers.is_empty() || spline.segment_count() == 0 {
        return;
    }
    let path = SplinePath::new(spline, screen_step(view));
    for (u, at) in markers.iter_mut().zip(kept) {
        *u = path.nearest(*at).param;
    }
}
