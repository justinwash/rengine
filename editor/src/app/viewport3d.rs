use super::*;
use std::{cell::RefCell, rc::Rc};

const SNAPS: [f32; 5] = [0.25, 0.5, 1.0, 0.1, 0.0];
const HANDLE_PIXELS: f32 = 74.0;
const GRAB_PIXELS: f32 = 9.0;
const SMALLEST_SIDE: f32 = 0.05;
const CLICK_PIXELS: f32 = 4.0;
const GRID_REACH: i32 = 10;
const GRID_SPACING: f32 = 5.0;
const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool3D {
    Move,
    Size,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Handle3D {
    Axis(usize),
    Floor,
    Face(usize, f32),
}

struct Drag3D {
    handle: Handle3D,
    grabbed: Vec3,
    line: Vec3,
    start: Vec<(u64, EditorTransform3D)>,
    captured: bool,
}

struct LookDrag {
    from: Vec2,
    last: Vec2,
    moved: bool,
}

pub(crate) struct Viewport3D {
    target: WorldTarget,
    cube: MeshId,
    blocks: BlockMeshes,
    tool: Tool3D,
    snap: usize,
    drag: Option<Drag3D>,
    look: Option<LookDrag>,
    place_at: Option<Vec3>,
    /// The resolved scene, for one tab at one edit.
    world: RefCell<Option<((u64, u64), Rc<SceneWorld3D>)>>,
}

impl Viewport3D {
    pub(crate) fn new(engine: &mut Engine) -> Self {
        let (vertices, indices) = cube_mesh(1.0, 1.0, 1.0, Color::WHITE);
        Self {
            target: engine.create_world_target(),
            cube: engine.create_mesh(&vertices, &indices),
            blocks: BlockMeshes::new(|vertices, indices| engine.create_mesh(vertices, indices)),
            tool: Tool3D::Move,
            snap: 0,
            drag: None,
            look: None,
            place_at: None,
            world: RefCell::new(None),
        }
    }

    fn snap_step(&self, engine: &Engine) -> f32 {
        if viewport_snap_enabled(engine) {
            SNAPS[self.snap]
        } else {
            0.0
        }
    }
}

struct Eye {
    camera: Camera3D,
    viewport: PanelRect,
}

impl Eye {
    fn aspect(&self) -> f32 {
        self.viewport.w.max(1.0) / self.viewport.h.max(1.0)
    }

    fn ray(&self, point: Vec2) -> Vec3 {
        let half = Vec2::new(self.viewport.w, self.viewport.h).max(Vec2::ONE) * 0.5;
        self.camera
            .screen_ray((point - self.viewport.center()) / half, self.aspect())
    }

    fn screen(&self, point: Vec3) -> Option<Vec2> {
        let at = self.camera.project(point, self.aspect())?;
        Some(self.viewport.center() + at * Vec2::new(self.viewport.w, self.viewport.h) * 0.5)
    }

    fn handle_length(&self, at: Vec3) -> f32 {
        let depth = (at - self.camera.position)
            .dot(self.camera.forward())
            .max(0.1);
        depth * (self.camera.fov_y * 0.5).tan() * 2.0 * HANDLE_PIXELS / self.viewport.h.max(1.0)
    }

    fn line(&self, canvas: &mut Canvas, from: Vec3, to: Vec3, width: f32, color: Color) {
        if let (Some(a), Some(b)) = (self.screen(from), self.screen(to)) {
            canvas.line(a.x, a.y, b.x, b.y, width, color);
        }
    }

    fn outline(&self, canvas: &mut Canvas, node: &SceneNode3D, width: f32, color: Color) {
        let corners = node.corners();
        for from in 0..8usize {
            for bit in 0..3 {
                let to = from | 1 << bit;
                if to != from {
                    self.line(canvas, corners[from], corners[to], width, color);
                }
            }
        }
    }
}

fn distance_to_segment(point: Vec2, a: Vec2, b: Vec2) -> f32 {
    let along = b - a;
    let t = ((point - a).dot(along) / along.length_squared().max(1e-6)).clamp(0.0, 1.0);
    point.distance(a + along * t)
}

fn slide_along(origin: Vec3, ray: Vec3, start: Vec3, line: Vec3) -> Option<f32> {
    let between = start - origin;
    let slant = line.dot(ray);
    let spread = 1.0 - slant * slant;
    (spread > 1e-3).then(|| (slant * ray.dot(between) - line.dot(between)) / spread)
}

fn floor_point(origin: Vec3, ray: Vec3, height: f32) -> Option<Vec3> {
    let distance = (height - origin.y) / ray.y;
    (distance.is_finite() && distance > 0.0 && distance < 500.0).then(|| origin + ray * distance)
}

fn snapped(value: f32, step: f32) -> f32 {
    if step > 0.0 {
        (value / step).round() * step
    } else {
        value
    }
}

pub(crate) fn tidy(value: f32) -> f32 {
    let rounded = (value * 10_000.0).round() / 10_000.0;
    if rounded == 0.0 {
        0.0
    } else {
        rounded
    }
}

fn in_the_way(node: &SceneNode3D, eye: Vec3) -> bool {
    let marker = matches!(node.kind, SceneNodeKind::Camera3d | SceneNodeKind::Light3d);
    marker && node.position.distance(eye) < 1.0
}

fn body(node: &SceneNode3D) -> SceneNode3D {
    let mut body = node.clone();
    match node.kind {
        SceneNodeKind::Spawn3d => body.position += node.rotation * Vec3::Y * node.size.y * 0.5,
        SceneNodeKind::Block3d | SceneNodeKind::Volume3d => {}
        _ => body.size = Vec3::splat(0.5),
    }
    body
}

fn marker_color(kind: SceneNodeKind) -> Color {
    match kind {
        SceneNodeKind::Spawn3d => Color::from_srgb8(92, 190, 232, 255),
        SceneNodeKind::Light3d => Color::from_srgb8(250, 214, 96, 255),
        SceneNodeKind::Camera3d => Color::from_srgb8(176, 132, 232, 255),
        SceneNodeKind::Lamp3d => Color::from_srgb8(255, 170, 80, 255),
        SceneNodeKind::Volume3d => Color::from_srgb8(110, 214, 140, 255),
        _ => Color::from_srgb8(168, 176, 188, 255),
    }
}

fn axis_color(axis: usize) -> Color {
    [
        Color::from_srgb8(236, 98, 84, 255),
        Color::from_srgb8(118, 214, 108, 255),
        Color::from_srgb8(92, 150, 246, 255),
    ][axis]
}

impl RengineNativeEditor {
    pub(crate) fn scene_is_3d(&self) -> bool {
        self.active_scene_tab().scene.is_3d()
    }

    pub(crate) fn node_kind_options(&self) -> Vec<SceneNodeKind> {
        let scene = &self.active_scene_tab().scene;
        if scene.is_3d() {
            return NODE_KIND_OPTIONS_3D.to_vec();
        }
        let mut kinds = NODE_KIND_OPTIONS.to_vec();
        if scene.nodes.is_empty() {
            kinds.extend(NODE_KIND_OPTIONS_3D.into_iter().filter(|kind| kind.is_3d()));
        }
        kinds
    }

    fn world(&self) -> Rc<SceneWorld3D> {
        let tab = self.active_scene_tab();
        let key = (tab.tab_id, tab.edit_revision);
        let mut kept = self.viewport3d.world.borrow_mut();
        match &*kept {
            Some((of, world)) if *of == key => world.clone(),
            _ => {
                let world = Rc::new(SceneWorld3D::from_nodes(&tab.scene.nodes));
                *kept = Some((key, world.clone()));
                world
            }
        }
    }

    fn eye(&self, viewport: PanelRect) -> Eye {
        let camera = self.active_scene_tab().camera3d.clone();
        Eye {
            camera: camera.unwrap_or_else(|| opening_camera(&self.world())),
            viewport,
        }
    }

    fn edit_camera(&mut self, viewport: PanelRect, change: impl FnOnce(&mut Camera3D)) {
        let mut camera = self.eye(viewport).camera;
        change(&mut camera);
        self.active_scene_tab_mut().camera3d = Some(camera);
    }

    fn pick(&self, eye: &Eye, mouse: Vec2) -> Option<(u64, Vec3)> {
        let origin = eye.camera.position;
        let ray = eye.ray(mouse);
        self.world()
            .nodes
            .iter()
            .filter(|node| node.visible && node.kind != SceneNodeKind::Group)
            .filter_map(|node| {
                let body = body(node);
                if in_the_way(node, origin) {
                    return None;
                }
                let hit = body.ray_hit(origin, ray)?.0;
                let hollow = node.kind == SceneNodeKind::Volume3d;
                Some((hollow, hit, node.id))
            })
            .min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)))
            .map(|(_, distance, id)| (id, origin + ray * distance))
    }

    fn primary_3d(&self) -> Option<SceneNode3D> {
        self.world()
            .node(self.active_scene_tab().selected_node?)
            .cloned()
    }

    fn handle_under(&self, eye: &Eye, mouse: Vec2) -> Option<(Handle3D, Vec3, Vec3)> {
        let node = self.primary_3d()?;
        match self.viewport3d.tool {
            Tool3D::Move => {
                let center = node.position;
                let length = eye.handle_length(center);
                let from = eye.screen(center)?;
                (0..3)
                    .filter_map(|axis| {
                        let tip = eye.screen(center + AXES[axis] * length)?;
                        if from.distance(tip) < GRAB_PIXELS {
                            return None;
                        }
                        let start = from + (tip - from) * 0.15;
                        Some((distance_to_segment(mouse, start, tip), axis))
                    })
                    .filter(|(distance, _)| *distance <= GRAB_PIXELS)
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, axis)| (Handle3D::Axis(axis), center, AXES[axis]))
            }
            Tool3D::Size => size_handles(&node)
                .into_iter()
                .filter_map(|(axis, sign, at, out)| {
                    let distance = eye.screen(at)?.distance(mouse);
                    (distance <= GRAB_PIXELS).then_some((
                        distance,
                        Handle3D::Face(axis, sign),
                        at,
                        out,
                    ))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, handle, at, out)| (handle, at, out)),
        }
    }

    fn begin_drag(&mut self, handle: Handle3D, grabbed: Vec3, line: Vec3) {
        let tab = self.active_scene_tab();
        let ids = match handle {
            Handle3D::Face(..) => tab.selected_node.into_iter().collect(),
            _ => tab.selected_root_ids(),
        };
        let start = ids
            .into_iter()
            .filter_map(|id| Some((id, tab.scene.node(id)?.transform3d?)))
            .collect();
        self.viewport3d.drag = Some(Drag3D {
            handle,
            grabbed,
            line,
            start,
            captured: false,
        });
    }

    pub(crate) fn press_viewport_3d(&mut self, engine: &Engine, mouse: Vec2, viewport: PanelRect) {
        if viewport_toolbar_rect(viewport).contains(mouse) {
            let clicked = self
                .viewport_toolbar_3d(viewport)
                .iter()
                .position(|(_, rect, _)| rect.contains(mouse));
            match clicked {
                Some(0) => self.frame_active_scene_view(),
                Some(1) => self.viewport3d.tool = Tool3D::Move,
                Some(2) => self.viewport3d.tool = Tool3D::Size,
                Some(3) => self.turn_selection(),
                Some(4) => self.viewport3d.snap = (self.viewport3d.snap + 1) % SNAPS.len(),
                _ => {}
            }
            return;
        }

        let eye = self.eye(viewport);
        let additive = history_modifier_down(engine);
        if !additive {
            if let Some((handle, start, line)) = self.handle_under(&eye, mouse) {
                let along = slide_along(eye.camera.position, eye.ray(mouse), start, line);
                let grabbed = start + line * along.unwrap_or(0.0);
                self.begin_drag(handle, grabbed, line);
                return;
            }
        }

        match self.pick(&eye, mouse) {
            Some((id, _)) if additive => {
                self.toggle_scene_node_selection(id);
            }
            Some((id, point)) => {
                if self.active_scene_tab().is_node_selected(id) {
                    self.focus_scene_node(id);
                } else {
                    self.select_only_scene_node(Some(id));
                }
                if self.viewport3d.tool == Tool3D::Move {
                    self.begin_drag(Handle3D::Floor, point, Vec3::ZERO);
                }
            }
            None if !additive => {
                self.select_only_scene_node(None);
            }
            None => {}
        }
    }

    pub(crate) fn update_viewport_3d(&mut self, engine: &Engine, viewport: PanelRect) {
        if self.active_scene_tab().camera3d.is_none() {
            let camera = opening_camera(&self.world());
            self.active_scene_tab_mut().camera3d = Some(camera);
        }
        let input = engine.input();
        let mouse = engine.mouse_screen_pos();
        let over = viewport.contains(mouse) && self.popup_menu.is_none();

        if input.is_mouse_pressed(1) && viewport.contains(mouse) {
            self.popup_menu = None;
            self.viewport3d.look = Some(LookDrag {
                from: mouse,
                last: mouse,
                moved: false,
            });
        }
        if let Some(mut look) = self.viewport3d.look.take() {
            let delta = mouse - look.last;
            look.last = mouse;
            look.moved |= mouse.distance(look.from) > CLICK_PIXELS;
            if input.is_mouse_down(1) {
                let speed = if history_shift_down(engine) {
                    24.0
                } else {
                    8.0
                };
                let held = |key| input.is_key_down(key) as i8 as f32;
                let step = Vec3::new(
                    held(KeyCode::KeyD) - held(KeyCode::KeyA),
                    held(KeyCode::KeyE) - held(KeyCode::KeyQ),
                    held(KeyCode::KeyW) - held(KeyCode::KeyS),
                ) * speed
                    * engine.dt();
                look.moved |= step != Vec3::ZERO;
                if look.moved {
                    self.edit_camera(viewport, |camera| {
                        camera.mouse_look(delta.x as f64, -delta.y as f64, 0.004);
                        camera.position +=
                            camera.right() * step.x + Vec3::Y * step.y + camera.forward() * step.z;
                    });
                }
                self.viewport3d.look = Some(look);
            } else if !look.moved {
                self.open_viewport_menu_3d(mouse, viewport);
            }
        }

        let wheel = input.scroll_delta().1;
        if over && wheel != 0.0 {
            let reach = self.look_distance(viewport) * 0.12;
            self.edit_camera(viewport, |camera| {
                camera.position += camera.forward() * wheel * reach.max(0.25);
            });
        }

        if input.is_mouse_pressed(2) && over {
            self.active_scene_tab_mut().viewport_pan_drag = Some(ViewportPanDrag {
                pointer_origin: mouse,
                pan_origin: Vec2::ZERO,
            });
        }
        if !input.is_mouse_down(2) {
            self.active_scene_tab_mut().viewport_pan_drag = None;
        } else if let Some(pan) = self.active_scene_tab().viewport_pan_drag {
            let delta = mouse - pan.pointer_origin;
            let camera = self.eye(viewport).camera;
            let per_pixel = self.look_distance(viewport) * (camera.fov_y * 0.5).tan() * 2.0
                / viewport.h.max(1.0);
            self.edit_camera(viewport, |camera| {
                let up = camera.right().cross(camera.forward());
                camera.position -= (camera.right() * delta.x + up * delta.y) * per_pixel;
            });
            self.active_scene_tab_mut().viewport_pan_drag = Some(ViewportPanDrag {
                pointer_origin: mouse,
                ..pan
            });
        }

        if input.is_mouse_down(0) {
            self.update_drag_3d(engine, mouse, viewport);
        } else if self
            .viewport3d
            .drag
            .take()
            .is_some_and(|drag| drag.captured)
        {
            self.refresh_inspector_form();
        }

        if !self.ui_has_focus() && self.viewport3d.look.is_none() && !history_modifier_down(engine)
        {
            if input.is_key_pressed(KeyCode::Digit1) {
                self.viewport3d.tool = Tool3D::Move;
            } else if input.is_key_pressed(KeyCode::Digit2) {
                self.viewport3d.tool = Tool3D::Size;
            } else if input.is_key_pressed(KeyCode::KeyR) {
                self.turn_selection();
            }
        }
    }

    fn look_distance(&self, viewport: PanelRect) -> f32 {
        let eye = self.eye(viewport);
        self.pick(&eye, viewport.center())
            .map(|(_, point)| point.distance(eye.camera.position))
            .unwrap_or(15.0)
            .clamp(2.0, 80.0)
    }

    fn update_drag_3d(&mut self, engine: &Engine, mouse: Vec2, viewport: PanelRect) {
        let step = self.viewport3d.snap_step(engine);
        let eye = self.eye(viewport);
        let (origin, ray) = (eye.camera.position, eye.ray(mouse));
        let Some(drag) = self.viewport3d.drag.as_ref() else {
            return;
        };

        let slide = || {
            slide_along(origin, ray, drag.grabbed, drag.line).map(|length| snapped(length, step))
        };
        let by = match drag.handle {
            Handle3D::Floor => floor_point(origin, ray, drag.grabbed.y).map(|point| {
                let by = point - drag.grabbed;
                Vec3::new(snapped(by.x, step), 0.0, snapped(by.z, step))
            }),
            _ => slide().map(|length| drag.line * length),
        };
        let Some(by) = by else {
            return;
        };

        let scene = &self.active_scene_tab().scene;
        let moved: Vec<(u64, EditorTransform3D)> = drag
            .start
            .iter()
            .map(|(id, start)| {
                let into_parent = scene.parent_rotation(*id).inverse();
                let mut next = *start;
                let mut shift = by;
                if let Handle3D::Face(axis, _) = drag.handle {
                    let grown = by.dot(drag.line).max(SMALLEST_SIDE - start.size[axis]);
                    next.size[axis] = tidy(start.size[axis] + grown);
                    shift = drag.line * grown * 0.5;
                }
                let position = Vec3::from(start.position) + into_parent * shift;
                next.position = position.to_array().map(tidy);
                (*id, next)
            })
            .collect();
        self.write_drag(moved);
    }

    fn write_drag(&mut self, moved: Vec<(u64, EditorTransform3D)>) {
        let scene = &self.active_scene_tab().scene;
        let changed = moved
            .iter()
            .any(|(id, next)| scene.node(*id).and_then(|node| node.transform3d) != Some(*next));
        if !changed {
            return;
        }
        let first = self
            .viewport3d
            .drag
            .as_mut()
            .is_some_and(|drag| !std::mem::replace(&mut drag.captured, true));
        let before = first.then(|| SceneHistoryEntry::capture(self.active_scene_tab()));
        let tab = self.active_scene_tab_mut();
        if let Some(before) = before {
            tab.push_undo_entry(before);
        }
        for (id, next) in moved {
            if let Some(node) = tab.scene.node_mut(id) {
                node.transform3d = Some(next);
            }
        }
        tab.mark_dirty();
        self.refresh_inspector_form();
    }

    fn turn_selection(&mut self) {
        let before = SceneHistoryEntry::capture(self.active_scene_tab());
        let tab = self.active_scene_tab_mut();
        let mut turned = false;
        for id in tab.selected_root_ids() {
            if let Some(transform) = tab
                .scene
                .node_mut(id)
                .and_then(|node| node.transform3d.as_mut())
            {
                let yaw = (transform.rotation[1] + 90.0).rem_euclid(360.0);
                transform.rotation[1] = if yaw > 180.0 { yaw - 360.0 } else { yaw };
                turned = true;
            }
        }
        if turned {
            tab.push_undo_entry(before);
            tab.mark_dirty();
            self.refresh_inspector_form();
        }
    }

    fn open_viewport_menu_3d(&mut self, mouse: Vec2, viewport: PanelRect) {
        let eye = self.eye(viewport);
        let picked = self.pick(&eye, mouse);
        let place_at = picked
            .map(|(_, point)| point)
            .or_else(|| floor_point(eye.camera.position, eye.ray(mouse), 0.0));
        let parent = picked.and_then(|(id, _)| self.active_scene_tab().scene.node(id)?.parent);
        if let Some((id, _)) = picked {
            self.select_only_scene_node(Some(id));
        }
        self.open_add_node_menu(mouse, parent, None);
        self.viewport3d.place_at = place_at;
    }

    pub(crate) fn place_new_node_3d(&mut self, node_id: u64) {
        let asked = self.viewport3d.place_at.take();
        let tab = self.active_scene_tab();
        if tab
            .scene
            .node(node_id)
            .is_none_or(|node| node.transform3d.is_none())
        {
            return;
        }
        let parent = tab.scene.node(node_id).and_then(|node| node.parent);
        let world = self.world();
        let anchor = parent.and_then(|id| world.node(id));
        let mut at = match (asked, anchor) {
            (Some(point), _) => point,
            (None, Some(anchor)) => anchor.position,
            (None, None) => {
                let camera = tab
                    .camera3d
                    .clone()
                    .unwrap_or_else(|| opening_camera(&world));
                floor_point(camera.position, camera.forward(), 0.0)
                    .filter(|point| point.distance(camera.position) < 60.0)
                    .unwrap_or(camera.position + camera.forward() * 8.0)
            }
        };
        let turn = tab.scene.parent_rotation(node_id);
        let origin = anchor.map_or(Vec3::ZERO, |anchor| anchor.position);
        let step = SNAPS[self.viewport3d.snap];
        at = turn.inverse() * (at - origin);
        let tab = self.active_scene_tab_mut();
        if let Some(node) = tab.scene.node_mut(node_id) {
            let resting = match node.kind {
                SceneNodeKind::Block3d | SceneNodeKind::Volume3d | SceneNodeKind::Lamp3d => 0.5,
                SceneNodeKind::Light3d | SceneNodeKind::Camera3d => 3.0,
                _ => 0.0,
            };
            if let Some(transform) = node.transform3d.as_mut() {
                transform.position = [
                    snapped(at.x, step),
                    snapped(at.y, step) + transform.size[1].max(1.0) * resting,
                    snapped(at.z, step),
                ]
                .map(tidy);
            }
        }
        tab.mark_dirty();
    }

    pub(crate) fn frame_scene_3d(&mut self) {
        let world = self.world();
        let tab = self.active_scene_tab();
        let chosen: Vec<SceneNode3D> = world
            .nodes
            .iter()
            .filter(|node| {
                !tab.has_selection()
                    || tab
                        .selected_nodes
                        .iter()
                        .any(|id| *id == node.id || tab.scene.is_descendant_of(node.id, *id))
            })
            .cloned()
            .collect();
        let mut camera = framing_camera(&chosen);
        if let Some(current) = &tab.camera3d {
            let middle = camera.position + camera.forward() * framing_distance(&chosen);
            camera.yaw = current.yaw;
            camera.pitch = current.pitch;
            camera.position = middle - camera.forward() * framing_distance(&chosen);
        }
        self.active_scene_tab_mut().camera3d = Some(camera);
    }

    fn viewport_toolbar_3d(&self, viewport: PanelRect) -> Vec<(String, PanelRect, bool)> {
        let toolbar = viewport_toolbar_rect(viewport);
        let y = toolbar.y + (toolbar.h - BUTTON_HEIGHT) * 0.5;
        let mut x = toolbar.x + PANEL_PADDING;
        let step = SNAPS[self.viewport3d.snap];
        let snap = if step > 0.0 {
            format!("Snap {step}")
        } else {
            "Snap off".to_string()
        };
        let tool = self.viewport3d.tool;
        [
            ("Frame".to_string(), false),
            ("Move".to_string(), tool == Tool3D::Move),
            ("Size".to_string(), tool == Tool3D::Size),
            ("Turn".to_string(), false),
            (snap, false),
        ]
        .into_iter()
        .map(|(label, active)| {
            let width = label.chars().count() as f32 * 12.0 + 24.0;
            let rect = PanelRect::new(x, y, width, BUTTON_HEIGHT);
            x += width + BUTTON_GAP;
            (label, rect, active)
        })
        .collect()
    }

    pub(crate) fn render_world_3d(&self, frame: &mut Frame, viewport: PanelRect) {
        let world = self.world();
        let cube = self.viewport3d.cube;
        let size = (viewport.w.max(1.0) as u32, viewport.h.max(1.0) as u32);
        let view = frame.world_target(&self.viewport3d.target, size);
        view.clear_color = Color::from_srgb8(44, 52, 64, 255);
        view.camera = self.eye(viewport).camera;
        world.draw(view, &self.viewport3d.blocks);

        for line in -GRID_REACH..=GRID_REACH {
            let along = line as f32 * GRID_SPACING;
            let reach = GRID_REACH as f32 * GRID_SPACING * 2.0;
            let shade = |axis| {
                if line == 0 {
                    axis_color(axis)
                } else {
                    Color::from_srgb8(92, 104, 122, 255)
                }
            };
            for (at, scale, tint) in [
                (Vec3::Z * along, Vec3::new(reach, 0.01, 0.04), shade(0)),
                (Vec3::X * along, Vec3::new(0.04, 0.01, reach), shade(2)),
            ] {
                view.draw_mesh_transformed(
                    DrawCmd3D::new(cube, at).with_scale(scale).with_tint(tint),
                );
            }
        }

        let eye = view.camera.position;
        let shown = |node: &&SceneNode3D| node.visible && !in_the_way(node, eye);
        for node in world.nodes.iter().filter(shown) {
            if matches!(
                node.kind,
                SceneNodeKind::Block3d | SceneNodeKind::Volume3d | SceneNodeKind::Group
            ) {
                continue;
            }
            let body = body(node);
            let nose = body.position
                + node.forward() * (body.size.z * 0.5 + 0.15)
                + Vec3::Y * body.size.y * 0.25;
            for (at, scale) in [
                (body.position, body.size),
                (nose, Vec3::new(0.12, 0.12, 0.4)),
            ] {
                view.draw_mesh_transformed(
                    DrawCmd3D::new(cube, at)
                        .with_rotation(node.rotation)
                        .with_scale(scale)
                        .with_tint(marker_color(node.kind)),
                );
            }
        }
    }

    pub(crate) fn draw_viewport_3d(
        &self,
        engine: &Engine,
        canvas: &mut Canvas,
        viewport: PanelRect,
    ) {
        let eye = self.eye(viewport);
        let world = self.world();
        let tab = self.active_scene_tab();
        canvas.push_clip(viewport.x, viewport.y, viewport.w, viewport.h);
        canvas.image(
            self.viewport3d.target.texture_id(),
            viewport.x,
            viewport.y,
            viewport.w,
            viewport.h,
        );

        for node in &world.nodes {
            let selected = tab.is_node_selected(node.id);
            if !selected && (node.kind != SceneNodeKind::Volume3d || !node.visible) {
                continue;
            }
            let (width, color) = if tab.selected_node == Some(node.id) {
                (2.0, Color::from_srgb8(255, 222, 92, 255))
            } else if selected {
                (2.0, Color::from_srgb8(120, 220, 236, 255))
            } else {
                (1.0, marker_color(node.kind))
            };
            if node.kind == SceneNodeKind::Lamp3d {
                eye.outline(canvas, node, width, color);
            } else {
                eye.outline(canvas, &body(node), width, color);
            }
        }

        if let Some(node) = self.primary_3d() {
            let hovered = self
                .handle_under(&eye, engine.mouse_screen_pos())
                .map(|(handle, ..)| handle);
            let active = self
                .viewport3d
                .drag
                .as_ref()
                .map(|drag| drag.handle)
                .or(hovered);
            let square = |canvas: &mut Canvas, at: Vec3, lit: bool, color: Color| {
                if let Some(at) = eye.screen(at) {
                    let side = if lit { 14.0 } else { 10.0 };
                    canvas.rect(at.x - side * 0.5, at.y - side * 0.5, side, side, color);
                }
            };
            match self.viewport3d.tool {
                Tool3D::Move => {
                    let length = eye.handle_length(node.position);
                    for axis in 0..3 {
                        let lit = active == Some(Handle3D::Axis(axis));
                        let tip = node.position + AXES[axis] * length;
                        let width = if lit { 4.0 } else { 2.5 };
                        eye.line(canvas, node.position, tip, width, axis_color(axis));
                        square(canvas, tip, lit, axis_color(axis));
                    }
                }
                Tool3D::Size => {
                    for (axis, sign, at, _) in size_handles(&node) {
                        let lit = active == Some(Handle3D::Face(axis, sign));
                        square(canvas, at, lit, axis_color(axis));
                    }
                }
            }
        }

        let toolbar = viewport_toolbar_rect(viewport);
        canvas.rect(
            toolbar.x,
            toolbar.y,
            toolbar.w,
            toolbar.h,
            Color::new(0.02, 0.03, 0.05, 0.6),
        );
        let mut tooltips = Vec::new();
        for (label, rect, active) in self.viewport_toolbar_3d(viewport) {
            draw_button(canvas, rect, &label, active, true, &mut tooltips);
        }

        let footer = match self.primary_3d() {
            Some(node) => {
                let [w, h, d] = node.size.to_array().map(tidy);
                let [x, y, z] = node.position.to_array().map(tidy);
                format!("{}   {w} x {h} x {d} m   at {x}, {y}, {z}", node.name)
            }
            None => "Right drag: look, WASD QE: fly, right click: add".to_string(),
        };
        canvas.rect(
            viewport.x,
            viewport.y,
            viewport.w,
            22.0,
            Color::new(0.02, 0.03, 0.05, 0.6),
        );
        canvas.text(
            viewport.x + PANEL_PADDING,
            viewport.y + 16.0,
            &footer,
            11.0,
            Color::from_rgba8(224, 229, 236, 255),
        );
        canvas.pop_clip();
    }
}

fn size_handles(node: &SceneNode3D) -> Vec<(usize, f32, Vec3, Vec3)> {
    if !matches!(
        node.kind,
        SceneNodeKind::Block3d | SceneNodeKind::Volume3d | SceneNodeKind::Lamp3d
    ) {
        return Vec::new();
    }
    (0..3)
        .flat_map(|axis| [(axis, 1.0f32), (axis, -1.0)])
        .map(|(axis, sign)| {
            let out = node.rotation * AXES[axis] * sign;
            (axis, sign, node.position + out * node.size[axis] * 0.5, out)
        })
        .collect()
}

fn bounds(nodes: &[SceneNode3D]) -> (Vec3, f32) {
    let corners = nodes
        .iter()
        .filter(|node| {
            !matches!(
                node.kind,
                SceneNodeKind::Group
                    | SceneNodeKind::Light3d
                    | SceneNodeKind::Lamp3d
                    | SceneNodeKind::Camera3d
            ) || nodes.len() == 1
        })
        .flat_map(|node| body(node).corners());
    let (low, high) = corners.fold(
        (Vec3::INFINITY, Vec3::NEG_INFINITY),
        |(low, high), corner| (low.min(corner), high.max(corner)),
    );
    if low.x > high.x {
        return (Vec3::ZERO, 6.0);
    }
    ((low + high) * 0.5, (high - low).length() * 0.5)
}

fn framing_distance(nodes: &[SceneNode3D]) -> f32 {
    (bounds(nodes).1 * 1.9).max(4.0)
}

fn opening_camera(world: &SceneWorld3D) -> Camera3D {
    world
        .camera()
        .unwrap_or_else(|| framing_camera(&world.nodes))
}

fn framing_camera(nodes: &[SceneNode3D]) -> Camera3D {
    let mut camera = Camera3D::new();
    camera.yaw = 0.6;
    camera.pitch = -0.7;
    camera.z_far = 1000.0;
    camera.position = bounds(nodes).0 - camera.forward() * framing_distance(nodes);
    camera
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eye() -> Eye {
        let mut camera = Camera3D::new();
        camera.position = Vec3::new(4.0, 6.0, 9.0);
        camera.yaw = -0.4;
        camera.pitch = -0.5;
        Eye {
            camera,
            viewport: PanelRect::new(-100.0, -300.0, 640.0, 400.0),
        }
    }

    #[test]
    fn a_scene_opens_from_its_own_camera() {
        let world = SceneWorld3D::from_json(
            r#"{"nodes":[{"id":1,"name":"eye","kind":"Camera3d",
                "transform3d":{"position":[3,4,5]}}]}"#,
        )
        .unwrap();
        let eye = opening_camera(&world).position;
        assert_eq!(eye, Vec3::new(3.0, 4.0, 5.0));
        assert!(in_the_way(&world.nodes[0], eye));
        assert!(!in_the_way(&world.nodes[0], Vec3::ZERO));
    }

    #[test]
    fn pointer_rays_go_through_the_point_drawn_under_the_pointer() {
        let eye = eye();
        let point = Vec3::new(1.0, 0.5, -2.0);
        let mouse = eye.screen(point).unwrap();
        let toward = (point - eye.camera.position).normalize();
        assert!(eye.ray(mouse).abs_diff_eq(toward, 1e-4));
        let floor = floor_point(eye.camera.position, eye.ray(mouse), 0.5).unwrap();
        assert!(floor.abs_diff_eq(point, 1e-3));
    }

    #[test]
    fn dragging_along_an_axis_follows_the_pointer() {
        let eye = eye();
        let start = Vec3::new(1.0, 0.5, -2.0);
        for axis in AXES {
            let mouse = eye.screen(start + axis * 1.75).unwrap();
            let length = slide_along(eye.camera.position, eye.ray(mouse), start, axis).unwrap();
            assert!((length - 1.75).abs() < 1e-2, "{axis}: {length}");
        }
        assert_eq!(slide_along(Vec3::ZERO, Vec3::X, Vec3::X, Vec3::X), None);
    }

    #[test]
    fn snapping_leaves_clean_numbers() {
        assert_eq!(tidy(snapped(1.37, 0.25)), 1.25);
        assert_eq!(tidy(snapped(0.31, 0.1)), 0.3);
        assert_eq!(snapped(0.123, 0.0), 0.123);
        assert!(tidy(-0.00001).is_sign_positive());
    }
}
