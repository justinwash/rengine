//! Feature: the authoring tools (`rengine::authoring`). A small level made by
//! hand: a closed path, painted ground, and pieces stamped onto it.
//!
//! 1 path, 2 paint, 3 stamps. Path: drag a point, press on a line to add one,
//! right-click or Delete to remove. Paint: drag to paint, right-click to pick,
//! Space swaps grass and sand, [ ] brush size. Stamps: press to place or pick
//! up, R turns, right-click or Delete removes, K changes the kind, Tab puts the
//! kind away (select only). 4 spline: drag an anchor or the selected one's
//! handles, double-click an anchor for auto handles, drag a width tick, drag a
//! marker along the road, press the curve to add an anchor. 5 draws a new loop:
//! press to add anchors, press the first to close it. Middle-drag pans, the
//! wheel zooms.

use rengine::authoring::{
    Grid, PaintTool, PanZoomView, PathEdit, PathTool, Pointer, SplineEdit, SplineTool, SplineToolOptions, Stamp,
    StampTool, ToolStyle, View2D,
};
use rengine::math::{Spline, SplinePath};
use rengine::*;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Path,
    Paint,
    Stamps,
    Spline,
}

/// The spline's markers: a start line and a finish.
static MARKERS: [Color; 2] = [Color::new(1.0, 1.0, 1.0, 1.0), Color::new(0.95, 0.45, 0.3, 1.0)];
const WIDTH: f64 = 1.6;

const GROUND: [Color; 2] = [
    Color::new(0.30, 0.46, 0.27, 1.0),
    Color::new(0.74, 0.66, 0.45, 1.0),
];
/// Each stamp kind's colour and unturned footprint.
const KINDS: [(&str, Color, (i32, i32)); 2] = [
    ("house", Color::new(0.70, 0.36, 0.28, 1.0), (3, 2)),
    ("tree", Color::new(0.16, 0.34, 0.18, 1.0), (1, 1)),
];

struct AuthoringDemo {
    mode: Mode,
    view: PanZoomView,
    style: ToolStyle,
    path: Vec<Vec2>,
    path_tool: PathTool,
    grid: Grid,
    cells: Vec<u8>,
    paint: PaintTool,
    stamps: Vec<Stamp>,
    stamp_tool: StampTool,
    spline: Spline,
    spline_tool: SplineTool,
    markers: Vec<f64>,
    log: Vec<String>,
}

fn footprint(kind: usize, quarter: u8) -> (i32, i32) {
    let (w, h) = KINDS[kind].2;
    if quarter % 2 == 0 { (w, h) } else { (h, w) }
}

impl Game for AuthoringDemo {
    fn new(_engine: &mut Engine) -> Self {
        let path = (0..8)
            .map(|k| {
                let a = k as f32 / 8.0 * std::f32::consts::TAU;
                Vec2::new(a.cos() * 9.0, a.sin() * 5.5)
            })
            .collect();
        let spline = Spline::through(
            [(-9.0, -2.0), (-4.0, -5.0), (6.0, -5.0), (9.0, 0.0), (5.0, 5.0), (-6.0, 4.0)]
                .map(|(x, y)| DVec2::new(x, y)),
            true,
        );
        let grid = Grid::new(Vec2::new(-15.0, -10.0), 1.0, 30, 20);
        let mut stamp_tool = StampTool::new();
        stamp_tool.kind = Some(0);
        Self {
            mode: Mode::Path,
            view: PanZoomView::new(Vec2::new(0.0, -20.0), Vec2::ZERO, 26.0),
            style: ToolStyle::default(),
            path,
            path_tool: PathTool::new(),
            cells: vec![0; (grid.w * grid.h) as usize],
            grid,
            paint: PaintTool::new(1),
            stamps: Vec::new(),
            stamp_tool,
            spline,
            spline_tool: SplineTool::new(),
            markers: vec![0.5, 3.5],
            log: Vec::new(),
        }
    }

    fn update(&mut self, engine: &Engine, _frame: &mut Frame) {
        let input = engine.input();
        for (key, mode) in [(KeyCode::Digit1, Mode::Path), (KeyCode::Digit2, Mode::Paint), (KeyCode::Digit3, Mode::Stamps), (KeyCode::Digit4, Mode::Spline)] {
            if input.is_key_pressed(key) {
                self.mode = mode;
            }
        }
        if input.is_key_pressed(KeyCode::Digit5) {
            self.mode = Mode::Spline;
            self.spline = Spline::default();
            self.markers.clear();
        }
        let p = Pointer::from_engine(engine);
        self.view.handle(&p);
        let mut note = |s: String| {
            self.log.push(s);
            if self.log.len() > 6 {
                self.log.remove(0);
            }
        };
        match self.mode {
            Mode::Path => {
                for edit in self.path_tool.update(&p, &self.view, &mut self.path, true, 3, &self.style) {
                    if !matches!(edit, PathEdit::Moved(_)) {
                        note(format!("path: {edit:?}"));
                    }
                }
            }
            Mode::Paint => {
                if input.is_key_pressed(KeyCode::Space) {
                    self.paint.value = 1 - self.paint.value;
                }
                if input.is_key_pressed(KeyCode::BracketRight) {
                    self.paint.radius = (self.paint.radius + 1).min(4);
                }
                if input.is_key_pressed(KeyCode::BracketLeft) {
                    self.paint.radius = (self.paint.radius - 1).max(0);
                }
                for edit in self.paint.update(&p, &self.view, &self.grid, &mut self.cells) {
                    match edit {
                        rengine::authoring::PaintEdit::Painted(c) => note(format!("paint: {} cells", c.len())),
                        other => note(format!("paint: {other:?}")),
                    }
                }
            }
            Mode::Spline => {
                let opts = self.spline_options();
                let edits = self.spline_tool.update(&p, &self.view, &mut self.spline, &mut self.markers, &opts, &self.style);
                for edit in edits {
                    if edit == SplineEdit::Closed && self.markers.is_empty() {
                        self.markers = vec![0.5, 1.5];
                    }
                    if !matches!(edit, SplineEdit::Moved(_) | SplineEdit::Shaped(_) | SplineEdit::Value(_) | SplineEdit::Marker(_)) {
                        self.log.push(format!("spline: {edit:?}"));
                        if self.log.len() > 6 {
                            self.log.remove(0);
                        }
                    }
                }
            }
            Mode::Stamps => {
                if input.is_key_pressed(KeyCode::KeyK) {
                    self.stamp_tool.kind = Some(self.stamp_tool.kind.map_or(0, |k| (k + 1) % KINDS.len()));
                }
                if input.is_key_pressed(KeyCode::Tab) {
                    self.stamp_tool.kind = None;
                }
                for edit in self.stamp_tool.update(&p, &self.view, &self.grid, &mut self.stamps, &footprint) {
                    if !matches!(edit, rengine::authoring::StampEdit::Moved(_)) {
                        note(format!("stamps: {edit:?}"));
                    }
                }
            }
        }
    }

    fn render(&mut self, engine: &Engine, frame: &mut Frame) {
        frame.clear_color = Color::new(0.07, 0.07, 0.09, 1.0);
        let (sw, sh) = engine.window_size();
        let (hw, hh) = (sw as f32 / 2.0, sh as f32 / 2.0);
        let c = frame.canvas(0);
        let v = &self.view;
        // The ground.
        for j in 0..self.grid.h {
            for i in 0..self.grid.w {
                let (lo, hi) = self.grid.block((i, j), (1, 1));
                let (a, b) = (v.to_screen(lo), v.to_screen(hi));
                let k = self.grid.index((i, j)).unwrap();
                c.rect(a.x, a.y, b.x - a.x, b.y - a.y, GROUND[self.cells[k] as usize]);
            }
        }
        // The pieces, then the ghost of the one in hand.
        let ghost = if self.mode == Mode::Stamps { self.stamp_tool.ghost(&footprint) } else { None };
        for (s, alpha) in self.stamps.iter().map(|s| (*s, 1.0)).chain(ghost.map(|g| (g, 0.45))) {
            let (lo, hi) = self.grid.block((s.i, s.j), footprint(s.kind, s.quarter));
            let (a, b) = (v.to_screen(lo), v.to_screen(hi));
            let mut color = KINDS[s.kind].1;
            color.a = alpha;
            c.rect(a.x + 2.0, a.y + 2.0, b.x - a.x - 4.0, b.y - a.y - 4.0, color);
        }
        if self.mode == Mode::Spline {
            // The spline is a road whose width eases from anchor to anchor.
            if self.spline.segment_count() > 0 {
                let path = SplinePath::new(&self.spline, 0.05);
                let pts = path.sample(0.2);
                let edge = |pt: &rengine::math::SplinePoint, side: f64| {
                    let half = path.value_at(pt.s, WIDTH) * 0.5 * side;
                    v.to_screen((pt.pos + pt.normal * half).as_vec2())
                };
                let n = if self.spline.closed { pts.len() } else { pts.len() - 1 };
                for k in 0..n {
                    let (a, b) = (&pts[k], &pts[(k + 1) % pts.len()]);
                    let quad = [edge(a, 1.0), edge(a, -1.0), edge(b, -1.0), edge(b, 1.0)];
                    c.polygon(&quad.map(|q| (q.x, q.y)), Color::new(0.2, 0.2, 0.22, 1.0));
                }
            }
            let opts = self.spline_options();
            self.spline_tool.draw(c, v, &self.spline, &self.markers, &opts, &self.style);
        }
        // The path is the road: drawn wide, then the tool's own line and handles.
        let road: Vec<(f32, f32)> = self
            .path
            .iter()
            .chain(self.path.first())
            .map(|p| {
                let s = v.to_screen(*p);
                (s.x, s.y)
            })
            .collect();
        if self.mode != Mode::Spline {
            c.polyline(&road, 1.6 * v.scale(), Color::new(0.2, 0.2, 0.22, 1.0));
        }
        match self.mode {
            Mode::Spline => {}
            Mode::Path => self.path_tool.draw(c, v, &self.path, true, &self.style),
            Mode::Paint => self.paint.draw(c, v, &self.grid, &self.style),
            Mode::Stamps => self.stamp_tool.draw(c, v, &self.grid, &self.stamps, &footprint, &self.style),
        }
        let mode = match self.mode {
            Mode::Spline if !self.spline.closed => "DRAW  press to add anchors, press the first to close".to_string(),
            Mode::Spline => "SPLINE  drag anchors, handles, width ticks, markers / double-click: auto".to_string(),
            Mode::Path => "PATH  drag a point / press a line to add / right-click removes".to_string(),
            Mode::Paint => format!(
                "PAINT  {}  brush {}  (space swaps, [ ] size, right-click picks)",
                ["grass", "sand"][self.paint.value as usize],
                self.paint.radius
            ),
            Mode::Stamps => format!(
                "STAMPS  {}  (K kind, R turn, Tab select only, right-click removes)",
                self.stamp_tool.kind.map_or("select", |k| KINDS[k].0)
            ),
        };
        c.text(-hw + 16.0, hh - 28.0, "1 path   2 paint   3 stamps   4 spline   5 draw", 16.0, Color::WHITE);
        c.text(-hw + 16.0, hh - 50.0, &mode, 14.0, Color::new(0.8, 0.8, 0.85, 1.0));
        for (k, line) in self.log.iter().enumerate() {
            c.text(-hw + 16.0, -hh + 16.0 + 18.0 * (self.log.len() - 1 - k) as f32, line, 13.0, Color::new(0.6, 0.62, 0.7, 1.0));
        }
    }
}

impl AuthoringDemo {
    fn spline_options(&self) -> SplineToolOptions {
        SplineToolOptions {
            min_anchors: 3,
            append: !self.spline.closed,
            value_default: Some(WIDTH),
            value_range: (0.6, 4.0),
            marker_colors: &MARKERS,
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let headless = std::env::args().any(|a| a == "--headless");
    rengine::run::<AuthoringDemo>(EngineConfig {
        title: "Feature: Authoring Tools".into(),
        width: 960,
        height: 640,
        headless,
        ..Default::default()
    })
}
