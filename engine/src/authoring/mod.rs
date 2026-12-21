//! **Authoring tools**: the editing a level is made of, as engine pieces a game
//! (or the editor) builds its own editors from. Drawing and reshaping a
//! **path**, **painting** cells on a grid, **placing stamps** on it, and
//! **undoing** any of it ([`History`]).
//!
//! The tools own none of the data. Each takes the caller's own points, cells or
//! stamps by `&mut`, applies one frame of [`Pointer`] input through a
//! [`View2D`], and reports what it changed, so the caller decides what an edit
//! *means*: a game re-solves a racing line when a corner is dropped, or checks a
//! building is clear of the road. Each tool also draws its own handles and
//! outlines; what the data *looks like* is the caller's to draw.
//!
//! Coordinates: the tools work in **world** units through the view, and take
//! the pointer in whatever space the view maps to (canvas space, for
//! [`Pointer::from_engine`]: centre origin, y up).

mod history;
mod paint;
mod path;
mod spline_tool;
mod stamp;

pub use history::History;
pub use paint::{PaintEdit, PaintTool};
pub use path::{PathEdit, PathHover, PathTool};
pub use spline_tool::{SplineEdit, SplineHover, SplineTool, SplineToolOptions};
pub use stamp::{Stamp, StampEdit, StampTool};

use crate::assets::Color;
use crate::canvas::Canvas;
use glam::Vec2;
use winit::keyboard::KeyCode;

/// Maps the world being edited to the screen it is drawn on. A game supplies its
/// own (its map's projection); [`PanZoomView`] is the plain one.
pub trait View2D {
    fn to_screen(&self, world: Vec2) -> Vec2;
    fn to_world(&self, screen: Vec2) -> Vec2;
    /// Screen units per world unit. The tools assume a uniform scale.
    fn scale(&self) -> f32;
}

/// A world point `center` drawn at `screen_center`, `zoom` screen units to a
/// world unit, with the usual controls: drag with the middle or right button to
/// pan, scroll to zoom about the pointer.
#[derive(Clone, Copy, Debug)]
pub struct PanZoomView {
    pub screen_center: Vec2,
    pub center: Vec2,
    pub zoom: f32,
    pub min_zoom: f32,
    pub max_zoom: f32,
    panning: Option<Vec2>,
}

impl PanZoomView {
    pub fn new(screen_center: Vec2, center: Vec2, zoom: f32) -> Self {
        Self {
            screen_center,
            center,
            zoom,
            min_zoom: zoom * 0.1,
            max_zoom: zoom * 20.0,
            panning: None,
        }
    }

    /// Pan and zoom from this frame's input. Returns whether the view moved.
    pub fn handle(&mut self, p: &Pointer) -> bool {
        let mut moved = false;
        if p.pan_pressed && p.over {
            self.panning = Some(p.pos);
        }
        if let Some(last) = self.panning {
            if p.pan_down {
                let delta = p.pos - last;
                if delta != Vec2::ZERO {
                    self.center -= delta / self.zoom;
                    moved = true;
                }
                self.panning = Some(p.pos);
            } else {
                self.panning = None;
            }
        }
        if p.scroll != 0.0 && p.over {
            let anchor = self.to_world(p.pos);
            self.zoom = (self.zoom * 1.15f32.powf(p.scroll)).clamp(self.min_zoom, self.max_zoom);
            // Keep the world point under the pointer where it was.
            self.center += anchor - self.to_world(p.pos);
            moved = true;
        }
        moved
    }
}

impl View2D for PanZoomView {
    fn to_screen(&self, world: Vec2) -> Vec2 {
        self.screen_center + (world - self.center) * self.zoom
    }

    fn to_world(&self, screen: Vec2) -> Vec2 {
        self.center + (screen - self.screen_center) / self.zoom
    }

    fn scale(&self) -> f32 {
        self.zoom
    }
}

/// One frame of pointer and editing-key input, in the space the view maps.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pointer {
    pub pos: Vec2,
    /// Whether the pointer is over the area being edited. A tool ignores a
    /// press anywhere else, so a click on a button beside the map edits nothing.
    pub over: bool,
    /// The primary button (left).
    pub pressed: bool,
    pub down: bool,
    pub released: bool,
    /// The secondary button (right): remove, or pick.
    pub alt_pressed: bool,
    /// The pan button (middle, or right held).
    pub pan_pressed: bool,
    pub pan_down: bool,
    /// Wheel, in lines, positive up.
    pub scroll: f32,
    pub shift: bool,
    /// Delete or Backspace this frame.
    pub delete: bool,
    /// R this frame: turn the selection a quarter.
    pub rotate: bool,
    /// Either Control key held.
    pub ctrl: bool,
    /// Seconds since the engine started: how a tool tells a double-click.
    pub time: f64,
}

impl Pointer {
    /// This frame's input from the engine, in canvas space. `over` is left
    /// `true`; set it from the caller's own panel.
    pub fn from_engine(engine: &crate::Engine) -> Self {
        let input = &engine.input;
        let (x, y) = input.mouse_position();
        Self {
            pos: Vec2::new(x, y),
            over: true,
            pressed: input.is_mouse_pressed(0),
            down: input.is_mouse_down(0),
            released: input.is_mouse_released(0),
            alt_pressed: input.is_mouse_pressed(1),
            pan_pressed: input.is_mouse_pressed(2),
            pan_down: input.is_mouse_down(2),
            scroll: input.scroll_delta().1,
            shift: input.is_key_down(KeyCode::ShiftLeft) || input.is_key_down(KeyCode::ShiftRight),
            delete: input.is_key_pressed(KeyCode::Delete) || input.is_key_pressed(KeyCode::Backspace),
            rotate: input.is_key_pressed(KeyCode::KeyR),
            ctrl: input.is_key_down(KeyCode::ControlLeft) || input.is_key_down(KeyCode::ControlRight),
            time: engine.time().total_time() as f64,
        }
    }
}

/// A grid of square cells, `w` by `h`, cell `(0, 0)` with its lower-left corner
/// at `origin`. Row `j` grows with world `y`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub origin: Vec2,
    pub cell: f32,
    pub w: i32,
    pub h: i32,
}

impl Grid {
    pub fn new(origin: Vec2, cell: f32, w: i32, h: i32) -> Self {
        Self { origin, cell, w, h }
    }

    /// The cell a world point is in, whether or not it is on the grid.
    pub fn cell_of(&self, world: Vec2) -> (i32, i32) {
        let local = (world - self.origin) / self.cell;
        (local.x.floor() as i32, local.y.floor() as i32)
    }

    pub fn contains(&self, (i, j): (i32, i32)) -> bool {
        i >= 0 && j >= 0 && i < self.w && j < self.h
    }

    /// The index of cell `(i, j)` in a row-major `w * h` array, if it is on the grid.
    pub fn index(&self, (i, j): (i32, i32)) -> Option<usize> {
        self.contains((i, j)).then(|| (j * self.w + i) as usize)
    }

    /// The world corners of a block of cells: lower-left and upper-right.
    pub fn block(&self, (i, j): (i32, i32), (w, h): (i32, i32)) -> (Vec2, Vec2) {
        let lo = self.origin + Vec2::new(i as f32, j as f32) * self.cell;
        (lo, lo + Vec2::new(w as f32, h as f32) * self.cell)
    }
}

/// How the tools draw their handles and outlines.
#[derive(Clone, Copy, Debug)]
pub struct ToolStyle {
    pub line: Color,
    pub handle: Color,
    pub hover: Color,
    pub selected: Color,
    pub danger: Color,
    /// Handle radius and hit distance, in screen units.
    pub handle_px: f32,
    pub thickness: f32,
}

impl Default for ToolStyle {
    fn default() -> Self {
        Self {
            line: Color::from_srgb8(240, 236, 220, 200),
            handle: Color::from_srgb8(240, 236, 220, 255),
            hover: Color::from_srgb8(255, 214, 92, 255),
            selected: Color::from_srgb8(92, 200, 255, 255),
            danger: Color::from_srgb8(232, 84, 60, 255),
            handle_px: 7.0,
            thickness: 2.0,
        }
    }
}

/// Outline a world-space box on screen.
pub(crate) fn outline(canvas: &mut Canvas, view: &dyn View2D, lo: Vec2, hi: Vec2, thickness: f32, color: Color) {
    let corners = [
        view.to_screen(lo),
        view.to_screen(Vec2::new(hi.x, lo.y)),
        view.to_screen(hi),
        view.to_screen(Vec2::new(lo.x, hi.y)),
    ];
    let mut pts: Vec<(f32, f32)> = corners.iter().map(|c| (c.x, c.y)).collect();
    pts.push(pts[0]);
    canvas.polyline(&pts, thickness, color);
}
