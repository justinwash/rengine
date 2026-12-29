use rengine::*;

const SCENE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/shrine.scene.json");
const VIEW: Vec2 = Vec2::new(800.0, 450.0);

struct Scene3DDemo {
    world: SceneWorld3D,
    view: WorldTarget,
    cube: MeshId,
    turn: f32,
    frames_left: Option<u32>,
}

impl Game for Scene3DDemo {
    fn new(engine: &mut Engine) -> Self {
        let (vertices, indices) = cube_mesh(1.0, 1.0, 1.0, Color::WHITE);
        Self {
            world: SceneWorld3D::load_from_path(SCENE).expect("shrine scene should load"),
            view: engine.create_world_target(),
            cube: engine.create_mesh(&vertices, &indices),
            turn: 0.0,
            frames_left: capture_path().map(|_| 3),
        }
    }

    fn update(&mut self, engine: &Engine, _frame: &mut Frame) {
        self.frames_left = self.frames_left.map(|left| left.saturating_sub(1));
        let input = engine.input();
        let turn = input.is_key_down(KeyCode::KeyD) as i8 - input.is_key_down(KeyCode::KeyA) as i8;
        self.turn += turn as f32 * engine.dt();
    }

    fn render(&mut self, engine: &Engine, frame: &mut Frame) {
        let camera = self.world.camera().unwrap_or_default();
        let mouse = engine.mouse_screen_pos() / (VIEW * 0.5);

        let view = frame.world_target(&self.view, (VIEW.x as u32, VIEW.y as u32));
        view.clear_color = Color::from_srgb8(148, 196, 226, 255);
        view.camera = camera;
        view.camera.position = Quat::from_rotation_y(self.turn) * view.camera.position;
        view.camera.yaw -= self.turn;
        let ray = view.camera.screen_ray(mouse, VIEW.x / VIEW.y);
        let origin = view.camera.position;
        self.world.draw(view, self.cube);

        let pointed_at = self
            .world
            .of_kind(EditorSceneNodeKind::Block3d)
            .filter_map(|node| Some((node.ray_hit(origin, ray)?.0, &node.name)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map_or("nothing", |(_, name)| name.as_str());

        frame.clear_color = Color::from_srgb8(24, 28, 36, 255);
        let canvas = frame.canvas(0);
        canvas.image(
            self.view.texture_id(),
            VIEW.x * -0.5,
            VIEW.y * -0.5,
            VIEW.x,
            VIEW.y,
        );
        canvas.text_aligned(
            0.0,
            280.0,
            "A 3D Scene Inside A 2D Frame",
            24.0,
            Color::WHITE,
            TextAlign::Center,
        );
        canvas.text_aligned(
            0.0,
            -250.0,
            &format!("A and D turn the view.  Pointing at: {pointed_at}"),
            14.0,
            Color::WHITE,
            TextAlign::Center,
        );
    }
    fn should_exit(&self) -> bool {
        self.frames_left == Some(0)
    }
}

fn capture_path() -> Option<std::path::PathBuf> {
    let mut args = std::env::args().skip_while(|arg| arg != "--capture");
    args.nth(1).map(Into::into)
}

fn main() {
    let capture = capture_path();
    run::<Scene3DDemo>(EngineConfig {
        title: "Feature: Scene 3D".into(),
        width: 960,
        height: 640,
        headless: capture.is_some(),
        headless_capture_path: capture,
        ..Default::default()
    })
    .expect("scene 3d sample failed");
}
