//! Feature: the authoring tools (`rengine::authoring`). A small level made by
//! hand: a closed path, painted ground, and pieces stamped onto it.
//!
//! 1 path, 2 paint, 3 stamps. Path: drag a point, press on a line to add one,
//! right-click or Delete to remove. Paint: drag to paint, right-click to pick,
//! Space swaps grass and sand, [ ] brush size. Stamps: press to place or pick
//! up, R turns, right-click or Delete removes, K changes the kind, Tab puts the
//! kind away (select only). Middle-drag pans, the wheel zooms.

use rengine::authoring::{
    Grid, PaintTool, PanZoomView, PathEdit, PathTool, Pointer, Stamp, StampTool, ToolStyle, View2D,
};
use rengine::*;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Path,
    Paint,
    Stamps,
}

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
            log: Vec::new(),
        }
    }

    fn update(&mut self, engine: &Engine, _frame: &mut Frame) {
        let input = engine.input();
        for (key, mode) in [(KeyCode::Digit1, Mode::Path), (KeyCode::Digit2, Mode::Paint), (KeyCode::Digit3, Mode::Stamps)] {
            if input.is_key_pressed(key) {
                self.mode = mode;
            }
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
        c.polyline(&road, 1.6 * v.scale(), Color::new(0.2, 0.2, 0.22, 1.0));
        match self.mode {
            Mode::Path => self.path_tool.draw(c, v, &self.path, true, &self.style),
            Mode::Paint => self.paint.draw(c, v, &self.grid, &self.style),
            Mode::Stamps => self.stamp_tool.draw(c, v, &self.grid, &self.stamps, &footprint, &self.style),
        }
        let mode = match self.mode {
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
        c.text(-hw + 16.0, hh - 28.0, "1 path   2 paint   3 stamps", 16.0, Color::WHITE);
        c.text(-hw + 16.0, hh - 50.0, &mode, 14.0, Color::new(0.8, 0.8, 0.85, 1.0));
        for (k, line) in self.log.iter().enumerate() {
            c.text(-hw + 16.0, -hh + 16.0 + 18.0 * (self.log.len() - 1 - k) as f32, line, 13.0, Color::new(0.6, 0.62, 0.7, 1.0));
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
