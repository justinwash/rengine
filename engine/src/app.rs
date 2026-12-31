use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::window::Window;

use serde::de::DeserializeOwned;
use winit::dpi::LogicalSize;
use winit::event::{DeviceEvent, Event, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::EventLoop;
use winit::keyboard::PhysicalKey;
use winit::window::{CursorGrabMode, WindowBuilder};

use crate::assets::{
    AssetBundle, AssetError, AssetPack, AssetPipeline, AudioBus, AudioClip, AudioSystem, Color, PlacedSound,
    LoopId,
    MeshAsset, SpriteSheet, TextureAsset,
};
use crate::canvas;
use crate::debug::{self, DebugCommand, DebugLogLevel, DebugOverlayInfo, DebugUiState};
use crate::film;
use crate::input::{ActionMap, GamepadAssignMode, GamepadSystem, InputState};
use crate::math::tween::Easing;
use crate::math::{Rng, TimeState};
use crate::renderer::postfx::PostFxChain;
use crate::renderer::{Frame, RenderTarget, Renderer, TextureId, WorldTarget};
use crate::renderer3d::{Frame3D, MeshId, Renderer3D, Vertex3D};
use crate::scene::{Globals, Scene, Scene2D, Scene3D, SceneOp, SceneOp3D};
use crate::text;

fn handle_text_event(input: &mut InputState, event: &KeyEvent) {
    if event.state != winit::event::ElementState::Pressed {
        return;
    }

    if let Some(text) = event.text.as_deref() {
        input.handle_committed_text(text);
    }
}

fn handle_ime_event(input: &mut InputState, event: Ime) {
    input.handle_ime_event(event);
}

const REQUESTED_TEXTURE_RETRY_COOLDOWN_SECS: f32 = 1.0;
const REQUESTED_TEXTURE_LOG_TARGET: &str = "rengine::texture-request";

fn route_debug_text_and_key_event(
    input: &mut InputState,
    debug_ui: &mut DebugUiState,
    event: &KeyEvent,
) -> bool {
    let consumed_text = if event.state == winit::event::ElementState::Pressed {
        event
            .text
            .as_deref()
            .is_some_and(|text| debug_ui.handle_committed_text(text))
    } else {
        false
    };
    let consumed_key = debug_ui.handle_key_event(event);

    if !consumed_text {
        handle_text_event(input, event);
    }

    if !consumed_key {
        if let PhysicalKey::Code(key) = event.physical_key {
            input.handle_key_event(key, event.state);
        }
    }

    consumed_key
}

enum DebugEscapeHandling {
    None,
    ExitOrReleaseMouseCapture { mouse_captured: bool },
}

enum Debug3DKeyboardOutcome {
    None,
    ReleaseMouseCapture,
    Exit,
}

fn route_debug_keyboard_event(
    input: &mut InputState,
    debug_ui: &mut DebugUiState,
    event: &KeyEvent,
    escape_handling: DebugEscapeHandling,
) -> Debug3DKeyboardOutcome {
    let consumed_key = route_debug_text_and_key_event(input, debug_ui, event);

    if event.state == winit::event::ElementState::Pressed
        && !consumed_key
        && matches!(
            event.physical_key,
            PhysicalKey::Code(winit::keyboard::KeyCode::Escape)
        )
    {
        match escape_handling {
            DebugEscapeHandling::None => Debug3DKeyboardOutcome::None,
            DebugEscapeHandling::ExitOrReleaseMouseCapture { mouse_captured } => {
                if mouse_captured {
                    Debug3DKeyboardOutcome::ReleaseMouseCapture
                } else {
                    Debug3DKeyboardOutcome::Exit
                }
            }
        }
    } else {
        Debug3DKeyboardOutcome::None
    }
}

fn route_debug_ime_event(input: &mut InputState, debug_ui: &mut DebugUiState, event: Ime) {
    if !debug_ui.handle_ime_event(&event) {
        handle_ime_event(input, event);
    }
}

fn route_debug_scroll_event(
    input: &mut InputState,
    debug_ui: &mut DebugUiState,
    window_size: (u32, u32),
    dx: f32,
    dy: f32,
) {
    let mouse_position = input.mouse_position();
    if !debug_ui.handle_scroll(window_size, mouse_position, dy) {
        input.handle_scroll(dx, dy);
    }
}

fn route_debug_mouse_button_event(
    input: &mut InputState,
    debug_ui: &mut DebugUiState,
    window_size: (u32, u32),
    button: usize,
    state: winit::event::ElementState,
) -> bool {
    let mouse_position = input.mouse_position();
    if debug_ui.handle_mouse_button(window_size, mouse_position, button, state) {
        true
    } else {
        input.handle_mouse_button(button, state);
        false
    }
}

/// Convert winit's physical window dimensions into the logical coordinate space
/// used by game layout and input. `WindowEvent::Resized` reports physical pixels,
/// while `with_inner_size(LogicalSize)` and authored UI coordinates are logical
/// pixels. Keeping this boundary explicit prevents a HiDPI display from making a
/// 1280x800 layout behave like a 2560x1600 layout.
fn logical_size_from_physical(width: u32, height: u32, scale_factor: f64) -> (u32, u32) {
    let scale_factor = scale_factor.max(f64::EPSILON);
    (
        ((width as f64 / scale_factor).round().max(1.0)) as u32,
        ((height as f64 / scale_factor).round().max(1.0)) as u32,
    )
}

fn logical_point_from_physical(
    x: f64,
    y: f64,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f64,
) -> (f32, f32) {
    let scale_factor = scale_factor.max(f64::EPSILON);
    (
        (x / scale_factor - logical_width as f64 / 2.0) as f32,
        -(y / scale_factor - logical_height as f64 / 2.0) as f32,
    )
}

fn normalize_asset_bundle_dependencies(mut deps: Vec<PathBuf>) -> Vec<PathBuf> {
    deps.sort();
    deps.dedup();
    deps
}

fn evict_released_asset_paths(
    assets: &mut AssetPipeline,
    audio: &mut AudioSystem,
    released_paths: Vec<PathBuf>,
) {
    for path in released_paths {
        audio.unload_clip(&path);
        assets.unload_texture(&path);
        assets.unload_mesh(&path);
        assets.unload_data(&path);
        assets.unload_manifest(&path);
    }
}

fn push_fps_overlay(
    canvases: &mut Vec<canvas::Canvas>,
    screen_size: (u32, u32),
    atlas: *const text::FontAtlas,
    fps: f32,
) {
    let mut fps_canvas = canvas::Canvas::new(screen_size, atlas);
    canvas::draw_fps(&mut fps_canvas, fps);
    canvases.push(fps_canvas);
}

fn push_debug_overlay(
    canvases: &mut Vec<canvas::Canvas>,
    screen_size: (u32, u32),
    atlas: *const text::FontAtlas,
    info: DebugOverlayInfo<'_>,
    state: &DebugUiState,
    mouse_position: (f32, f32),
) {
    let mut overlay = canvas::Canvas::new(screen_size, atlas);
    debug::draw_overlay(&mut overlay, &info, state, Some(mouse_position));
    debug::draw_console(&mut overlay, state);
    canvases.push(overlay);
}

fn push_builtin_2d_overlays(frame: &mut Frame, engine: &Engine, show_fps: bool) {
    let screen_size = engine.window_size();
    let atlas = engine.font_atlas() as *const text::FontAtlas;

    if show_fps {
        push_fps_overlay(&mut frame.canvases, screen_size, atlas, engine.time.fps());
    }

    if engine.debug_ui.overlay_visible() {
        push_debug_overlay(
            &mut frame.canvases,
            screen_size,
            atlas,
            DebugOverlayInfo {
                mode: "2D",
                fps: engine.time.fps(),
                dt: engine.time.dt(),
                frame_count: engine.time.frame_count(),
                total_time: engine.time.total_time(),
                window_size: engine.window_size(),
                game_size: engine.game_size(),
                hot_reload_enabled: engine.hot_reload_enabled,
                gamepads_connected: Some(engine.gamepads_connected()),
                mouse_captured: None,
            },
            &engine.debug_ui,
            engine.input.mouse_position(),
        );
    }
}

fn push_builtin_3d_overlays(frame: &mut Frame3D, engine: &Engine3D, show_fps: bool) {
    let screen_size = engine.window_size();
    let atlas = engine.font_atlas() as *const text::FontAtlas;

    if show_fps {
        push_fps_overlay(&mut frame.canvases, screen_size, atlas, engine.time.fps());
    }

    if engine.debug_ui.overlay_visible() {
        push_debug_overlay(
            &mut frame.canvases,
            screen_size,
            atlas,
            DebugOverlayInfo {
                mode: "3D",
                fps: engine.time.fps(),
                dt: engine.time.dt(),
                frame_count: engine.time.frame_count(),
                total_time: engine.time.total_time(),
                window_size: engine.window_size(),
                game_size: engine.game_size(),
                hot_reload_enabled: engine.hot_reload_enabled,
                gamepads_connected: None,
                mouse_captured: Some(engine.mouse_captured),
            },
            &engine.debug_ui,
            engine.input.mouse_position(),
        );
    }
}

fn console_target() -> &'static str {
    "rengine::debug::console"
}

fn log_console_line(level: DebugLogLevel, message: impl AsRef<str>) {
    debug::log_message(level, console_target(), message.as_ref());
}

fn execute_debug_command(
    debug_ui: &mut DebugUiState,
    hot_reload_enabled: &mut bool,
    command_text: &str,
) {
    match debug::parse_command(command_text) {
        Ok(DebugCommand::Help) => {
            log_console_line(DebugLogLevel::Debug, format!("> {command_text}"));
            for line in debug::command_help_lines() {
                log_console_line(DebugLogLevel::Info, *line);
            }
        }
        Ok(DebugCommand::State) => {
            log_console_line(DebugLogLevel::Debug, format!("> {command_text}"));
            log_console_line(
                DebugLogLevel::Info,
                format!(
                    "overlay={} console={} follow={} level={} target={} hot_reload={} log_capacity={}",
                    debug_ui.overlay_visible(),
                    debug_ui.console_open(),
                    debug_ui.follow_logs(),
                    debug_ui.severity_filter().label(),
                    if debug_ui.target_filter().is_empty() {
                        "*"
                    } else {
                        debug_ui.target_filter()
                    },
                    *hot_reload_enabled,
                    debug::log_capacity(),
                ),
            );
        }
        Ok(DebugCommand::Clear) => {
            debug_ui.scroll_to_latest();
            debug::clear_logs();
        }
        Ok(DebugCommand::Overlay(toggle)) => {
            log_console_line(DebugLogLevel::Debug, format!("> {command_text}"));
            debug_ui.set_overlay_visible(toggle.apply(debug_ui.overlay_visible()));
            log_console_line(
                DebugLogLevel::Info,
                format!(
                    "overlay {}",
                    if debug_ui.overlay_visible() {
                        "on"
                    } else {
                        "off"
                    }
                ),
            );
        }
        Ok(DebugCommand::Console(toggle)) => {
            log_console_line(DebugLogLevel::Debug, format!("> {command_text}"));
            debug_ui.set_console_open(toggle.apply(debug_ui.console_open()));
            log_console_line(
                DebugLogLevel::Info,
                format!(
                    "console {}",
                    if debug_ui.console_open() { "on" } else { "off" }
                ),
            );
        }
        Ok(DebugCommand::Follow(toggle)) => {
            log_console_line(DebugLogLevel::Debug, format!("> {command_text}"));
            debug_ui.set_follow_logs(toggle.apply(debug_ui.follow_logs()));
            log_console_line(
                DebugLogLevel::Info,
                format!(
                    "log follow {}",
                    if debug_ui.follow_logs() {
                        "live"
                    } else {
                        "paused"
                    }
                ),
            );
        }
        Ok(DebugCommand::Level(filter)) => {
            log_console_line(DebugLogLevel::Debug, format!("> {command_text}"));
            debug_ui.set_severity_filter(filter);
            log_console_line(
                DebugLogLevel::Info,
                format!("severity filter {}", filter.label()),
            );
        }
        Ok(DebugCommand::Capacity(capacity)) => {
            log_console_line(DebugLogLevel::Debug, format!("> {command_text}"));
            debug::set_log_capacity(capacity);
            log_console_line(
                DebugLogLevel::Info,
                format!("log capacity {}", debug::log_capacity()),
            );
        }
        Ok(DebugCommand::Target(target)) => {
            log_console_line(DebugLogLevel::Debug, format!("> {command_text}"));
            match target {
                Some(target) => {
                    debug_ui.set_target_filter(target);
                    log_console_line(
                        DebugLogLevel::Info,
                        format!("target filter {}", debug_ui.target_filter()),
                    );
                }
                None => {
                    debug_ui.clear_target_filter();
                    log_console_line(DebugLogLevel::Info, "target filter cleared");
                }
            }
        }
        Ok(DebugCommand::HotReload(toggle)) => {
            log_console_line(DebugLogLevel::Debug, format!("> {command_text}"));
            *hot_reload_enabled = toggle.apply(*hot_reload_enabled);
            log_console_line(
                DebugLogLevel::Info,
                format!(
                    "hot reload {}",
                    if *hot_reload_enabled { "on" } else { "off" }
                ),
            );
        }
        Ok(DebugCommand::Echo(level, message)) => {
            log_console_line(DebugLogLevel::Debug, format!("> {command_text}"));
            log_console_line(level, message);
        }
        Err(error) => {
            log_console_line(DebugLogLevel::Error, format!("{error}; try 'help'"));
        }
    }
}

/// With `RENGINE_UI_AUDIT` set, write the captured frame's UI audit beside
/// its PNG (`canvas/audit.rs`): what every canvas drew and, under the game's
/// rules, what does not fit. With `RENGINE_UI_AUDIT=check` the findings also go
/// to stderr, so a harness that requires a clean stderr fails on them.
fn write_capture_audit(
    capture: &std::path::Path,
    frame: &Frame,
    rules: &canvas::AuditRules,
) -> std::io::Result<()> {
    if !canvas::audit_enabled() {
        return Ok(());
    }
    let findings = canvas::audit_findings(frame.screen_size(), &frame.canvases, rules);
    if canvas::audit_check_mode() {
        for finding in &findings {
            eprintln!("ui-audit: {}", finding.line());
        }
    }
    canvas::write_audit(
        &canvas::audit_path_for(capture),
        frame.screen_size(),
        &frame.canvases,
        &findings,
    )
}

/// The console's commands for a `Game`: the engine's own run as ever, and any
/// other word is offered to the game (`Game::debug_command`).
fn drain_debug_commands_for_game<G: Game>(engine: &mut Engine, game: &mut G) {
    let commands = engine.debug_ui.drain_pending_commands();
    for command in commands {
        if debug::is_builtin_command(&command) {
            execute_debug_command(
                &mut engine.debug_ui,
                &mut engine.hot_reload_enabled,
                &command,
            );
            continue;
        }
        log_console_line(DebugLogLevel::Debug, format!("> {command}"));
        match game.debug_command(engine, &command) {
            Some(lines) => {
                for line in lines {
                    log_console_line(DebugLogLevel::Info, line);
                }
            }
            None => log_console_line(
                DebugLogLevel::Error,
                format!("unknown command '{}'; try 'help'", command.trim()),
            ),
        }
    }
}

fn drain_debug_commands_2d(engine: &mut Engine) {
    let commands = engine.debug_ui.drain_pending_commands();
    for command in commands {
        execute_debug_command(
            &mut engine.debug_ui,
            &mut engine.hot_reload_enabled,
            &command,
        );
    }
}

fn drain_debug_commands_3d(engine: &mut Engine3D) {
    let commands = engine.debug_ui.drain_pending_commands();
    for command in commands {
        execute_debug_command(
            &mut engine.debug_ui,
            &mut engine.hot_reload_enabled,
            &command,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{
        execute_debug_command, logical_point_from_physical, logical_size_from_physical,
        normalize_asset_bundle_dependencies,
    };
    use crate::debug::{self, DebugLogLevel, DebugUiState};
    use std::path::PathBuf;

    #[test]
    fn asset_bundle_dependencies_are_sorted_and_deduplicated() {
        let deps = vec![
            PathBuf::from("z.txt"),
            PathBuf::from("a.txt"),
            PathBuf::from("z.txt"),
            PathBuf::from("m.txt"),
        ];

        let normalized = normalize_asset_bundle_dependencies(deps);

        assert_eq!(
            normalized,
            vec![
                PathBuf::from("a.txt"),
                PathBuf::from("m.txt"),
                PathBuf::from("z.txt"),
            ]
        );
    }

    #[test]
    fn clear_command_empties_log_buffer() {
        // The log buffer is process-wide; without this, a sibling test logging
        // between the clear and the assert fails this one at random.
        let _serialised = debug::LOG_TEST_LOCK.lock();
        debug::clear_logs();
        debug::log_message(DebugLogLevel::Info, "app-test", "before clear");

        let mut debug_ui = DebugUiState::new(true);
        let mut hot_reload_enabled = false;
        execute_debug_command(&mut debug_ui, &mut hot_reload_enabled, "clear");

        assert_eq!(debug::log_count(), 0);
    }

    #[test]
    fn hidpi_dimensions_and_points_are_converted_to_logical_pixels() {
        assert_eq!(logical_size_from_physical(2560, 1600, 2.0), (1280, 800));
        assert_eq!(logical_size_from_physical(1920, 1080, 1.25), (1536, 864));
        assert_eq!(
            logical_point_from_physical(1280.0, 800.0, 1280, 800, 2.0),
            (0.0, -0.0)
        );
        assert_eq!(
            logical_point_from_physical(0.0, 0.0, 1280, 800, 2.0),
            (-640.0, 400.0)
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleMode {
    Stretch,
    Letterbox,
    PixelPerfect,
}

impl Default for ScaleMode {
    fn default() -> Self {
        Self::Letterbox
    }
}

pub struct EngineConfig {
    pub title: String,
    pub width: u32,
    pub height: u32,

    pub vsync: bool,
    /// Most pictures drawn per second by the 3D loops. `None` is unlimited.
    pub max_fps: Option<u32>,
    /// Open the 3D loops' window in borderless fullscreen.
    pub fullscreen: bool,
    /// Open the 3D loops' window without taking focus or the mouse.
    pub background: bool,
    /// In 3D games, whether Esc frees the mouse and then quits. Turn it off to
    /// open a menu with it instead.
    pub escape_quits: bool,
    /// Try DirectX 12 before Vulkan in the 3D loops, on real Windows only
    /// (not Wine or Proton). `WGPU_BACKEND` still overrides it.
    pub prefer_dx12: bool,
    pub headless: bool,
    pub hot_reload: bool,
    pub show_fps: bool,
    pub show_debug_overlay: bool,
    /// Whether F3, F4 and the backquote key open the debug overlay and
    /// console. On by default; a shipped game turns it off.
    pub debug_hotkeys: bool,
    pub debug_log_capacity: usize,
    pub fixed_dt: f32,

    pub render_width: Option<u32>,
    pub render_height: Option<u32>,
    pub headless_capture_path: Option<PathBuf>,
    pub scale_mode: ScaleMode,
    pub gamepad_assign: GamepadAssignMode,
    /// In-memory audio clips (path + encoded bytes, WAV/OGG) registered at
    /// boot so a game can synthesize its own sounds without shipping asset
    /// files. The game plays them by path through
    /// [`Engine::bundled_audio`]. Empty for every existing caller.
    pub audio_bundles: Vec<(String, Vec<u8>)>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            title: "Rengine Game".into(),
            width: 800,
            height: 600,
            vsync: false,
            max_fps: None,
            fullscreen: false,
            background: false,
            escape_quits: true,
            prefer_dx12: false,
            headless: false,
            hot_reload: true,
            show_fps: true,
            show_debug_overlay: false,
            debug_hotkeys: true,
            debug_log_capacity: 4096,
            fixed_dt: 1.0 / 60.0,
            render_width: None,
            render_height: None,
            headless_capture_path: None,
            scale_mode: ScaleMode::default(),
            gamepad_assign: GamepadAssignMode::default(),
            audio_bundles: Vec::new(),
        }
    }
}

pub struct Engine {
    pub(crate) renderer: Renderer,
    pub(crate) assets: AssetPipeline,
    pub(crate) audio: AudioSystem,
    pub(crate) input: InputState,
    pub(crate) time: TimeState,
    pub(crate) window_width: u32,
    pub(crate) window_height: u32,
    pub(crate) render_resolution: Option<(u32, u32)>,
    pub(crate) gamepads: GamepadSystem,
    pub(crate) hot_reload_enabled: bool,
    /// When the files were last checked for changes.
    reload_check: ReloadCheck,
    pub(crate) debug_ui: DebugUiState,
    pub(crate) actions: ActionMap,
    pub(crate) rng: RefCell<Rng>,
    pub(crate) postfx_chain: PostFxChain,
    pending_texture_requests: RefCell<Vec<PathBuf>>,
    failed_texture_requests: RefCell<HashMap<PathBuf, f32>>,
    pub(crate) window: Arc<Window>,
    /// Whether the window has keyboard focus. A game reads it to mute or
    /// duck its audio while the player is in another window.
    pub(crate) window_focused: bool,
}

impl Engine {
    /// Set the window size at runtime (in logical pixels)
    pub fn set_window_size(&self, width: u32, height: u32) {
        use winit::dpi::LogicalSize;
        let _ = self
            .window
            .request_inner_size(LogicalSize::new(width as f64, height as f64));
    }

    /// Set fullscreen mode at runtime
    pub fn set_fullscreen(&self, enabled: bool) {
        use winit::window::Fullscreen;
        if enabled {
            self.window
                .as_ref()
                .set_fullscreen(Some(Fullscreen::Borderless(None)));
        } else {
            self.window.as_ref().set_fullscreen(None);
        }
    }
    pub fn input(&self) -> &InputState {
        &self.input
    }
    pub fn time(&self) -> &TimeState {
        &self.time
    }

    pub fn dt(&self) -> f32 {
        self.time.dt()
    }
    /// The window's logical size, in the coordinate space used by game layout
    /// and input. Physical framebuffer sizes stay inside the renderer.
    pub fn window_size(&self) -> (u32, u32) {
        (self.window_width, self.window_height)
    }

    /// Half the drawable canvas, in canvas units. With a fixed render resolution
    /// this is `game_size / 2` (e.g. 320×180 for a 640×360 canvas), so UI laid
    /// out from `half_size` stays in canvas space; without one it is half the
    /// logical window size, unchanged.
    pub fn half_size(&self) -> (f32, f32) {
        let (w, h) = self.game_size();
        (w as f32 / 2.0, h as f32 / 2.0)
    }

    pub fn game_size(&self) -> (u32, u32) {
        self.render_resolution
            .unwrap_or((self.window_width, self.window_height))
    }

    /// The drawable canvas as a [`Rect`] in canvas space — center origin, y-up —
    /// the anchor every screen's layout hangs off. Its size is the fixed render
    /// resolution when one is configured, otherwise the window size, so a screen
    /// laid out against `canvas_rect()` reflows automatically when a fixed canvas
    /// is switched on. Matches `mouse_canvas_pos` for hit-testing.
    pub fn canvas_rect(&self) -> crate::math::Rect {
        let (w, h) = self.game_size();
        crate::math::Rect::new(-(w as f32) / 2.0, -(h as f32) / 2.0, w as f32, h as f32)
    }

    pub fn mouse_screen_pos(&self) -> glam::Vec2 {
        let (x, y) = self.input.mouse_position();
        glam::Vec2::new(x, y)
    }

    /// Cursor position in fixed-canvas coordinates (center origin, y-up — the
    /// same space as sprite/canvas draw positions, `Rect`, and node positions).
    ///
    /// The cursor is already mapped into canvas space when it's ingested (the
    /// window→canvas transform runs in the event loop), so this is the stored
    /// position. A cursor out in the letterbox bars is outside `±canvas/2`, so it
    /// misses on-canvas widgets rather than snapping to an edge.
    pub fn mouse_canvas_pos(&self) -> glam::Vec2 {
        self.mouse_screen_pos()
    }

    /// Map a point in logical window space into the fixed game canvas. See
    /// [`Engine::mouse_canvas_pos`].
    pub fn window_to_canvas(&self, point: glam::Vec2) -> glam::Vec2 {
        match self.renderer.offscreen_info() {
            Some((gw, gh, mode)) => crate::renderer::window_to_canvas(
                mode,
                gw,
                gh,
                self.window_width,
                self.window_height,
                point,
            ),
            None => point,
        }
    }

    pub fn set_scale_mode(&self, mode: ScaleMode) {
        self.renderer.set_scale_mode(mode);
    }

    pub fn postfx(&self) -> &PostFxChain {
        &self.postfx_chain
    }

    pub fn gamepad(&self, player: usize) -> &crate::input::GamepadState {
        self.gamepads.player(player)
    }

    /// The controller the game should read as "player 1": the connected pad
    /// with the most recent input, whatever its slot (see
    /// [`GamepadSystem::primary_index`]). All the game's input helpers read
    /// through this, so a replacement controller that produces input becomes
    /// the live pad instantly — the fixed `gamepad(0)` path is the historical
    /// reason a mid-session swap looked dead.
    pub fn primary_gamepad(&self) -> &crate::input::GamepadState {
        self.gamepads.player(self.gamepads.primary_index())
    }

    pub fn gamepads_connected(&self) -> usize {
        self.gamepads.connected_count()
    }

    pub fn gamepads_unassigned(&self) -> usize {
        self.gamepads.unassigned_count()
    }

    pub fn set_gamepad_assign_mode(&mut self, mode: GamepadAssignMode) {
        self.gamepads.set_assign_mode(mode);
    }

    pub fn actions(&self) -> &ActionMap {
        &self.actions
    }

    pub fn actions_mut(&mut self) -> &mut ActionMap {
        &mut self.actions
    }

    pub fn rng(&self) -> std::cell::RefMut<'_, Rng> {
        self.rng.borrow_mut()
    }

    pub fn action_down(&self, action: &str) -> bool {
        self.actions
            .is_down(action, &self.input, self.gamepads.player(0))
    }

    pub fn action_pressed(&self, action: &str) -> bool {
        self.actions
            .is_pressed(action, &self.input, self.gamepads.player(0))
    }

    pub fn action_released(&self, action: &str) -> bool {
        self.actions
            .is_released(action, &self.input, self.gamepads.player(0))
    }

    pub fn axis(&self, name: &str) -> f32 {
        self.actions
            .axis(name, &self.input, self.gamepads.player(0))
    }

    pub fn action_down_player(&self, action: &str, player: usize) -> bool {
        self.actions
            .is_down(action, &self.input, self.gamepads.player_or_default(player))
    }

    pub fn action_pressed_player(&self, action: &str, player: usize) -> bool {
        self.actions
            .is_pressed(action, &self.input, self.gamepads.player_or_default(player))
    }

    pub fn action_released_player(&self, action: &str, player: usize) -> bool {
        self.actions
            .is_released(action, &self.input, self.gamepads.player_or_default(player))
    }

    pub fn axis_player(&self, name: &str, player: usize) -> f32 {
        self.actions
            .axis(name, &self.input, self.gamepads.player_or_default(player))
    }

    pub fn asset_root(&self) -> &Path {
        self.assets.root()
    }

    pub fn set_asset_root<P: Into<PathBuf>>(&mut self, root: P) {
        self.assets.set_root(root);
    }

    pub fn request_texture<P: AsRef<Path>>(&self, path: P) {
        let path = path.as_ref();
        if self.assets.loaded_texture(path).is_some() {
            return;
        }

        let resolved = self.assets.resolve_path(path);
        let now = self.time.total_time();
        if self
            .failed_texture_requests
            .borrow()
            .get(&resolved)
            .is_some_and(|retry_at| *retry_at > now)
        {
            return;
        }

        let mut pending = self.pending_texture_requests.borrow_mut();
        if !pending.iter().any(|pending_path| pending_path == &resolved) {
            pending.push(resolved);
        }
    }

    pub fn loaded_texture<P: AsRef<Path>>(&self, path: P) -> Option<TextureAsset> {
        self.assets.loaded_texture(path)
    }

    pub fn hot_reload_enabled(&self) -> bool {
        self.hot_reload_enabled
    }

    fn process_requested_textures(&mut self) {
        let pending = std::mem::take(&mut *self.pending_texture_requests.borrow_mut());
        let now = self.time.total_time();
        for path in pending {
            match self.load_texture(&path) {
                Ok(_) => {
                    self.failed_texture_requests.borrow_mut().remove(&path);
                }
                Err(error) => {
                    let mut failed = self.failed_texture_requests.borrow_mut();
                    let should_log = match failed.get(&path) {
                        Some(retry_at) => *retry_at <= now,
                        None => true,
                    };
                    failed.insert(path.clone(), now + REQUESTED_TEXTURE_RETRY_COOLDOWN_SECS);
                    drop(failed);

                    if should_log {
                        self.log_warn(
                            REQUESTED_TEXTURE_LOG_TARGET,
                            format!(
                                "Failed to load requested texture {}: {}",
                                path.display(),
                                error
                            ),
                        );
                    }
                }
            }
        }
    }

    pub fn set_hot_reload_enabled(&mut self, enabled: bool) {
        self.hot_reload_enabled = enabled;
    }

    pub fn debug_overlay_visible(&self) -> bool {
        self.debug_ui.overlay_visible()
    }

    pub fn set_debug_overlay_visible(&mut self, visible: bool) {
        self.debug_ui.set_overlay_visible(visible);
    }

    pub fn toggle_debug_overlay(&mut self) {
        self.debug_ui.toggle_overlay();
    }

    pub fn debug_console_open(&self) -> bool {
        self.debug_ui.console_open()
    }

    pub fn set_debug_console_open(&mut self, open: bool) {
        self.debug_ui.set_console_open(open);
    }

    pub fn toggle_debug_console(&mut self) {
        self.debug_ui.toggle_console();
    }

    pub fn debug_logs(&self, limit: usize) -> Vec<crate::debug::DebugLogEntry> {
        crate::debug::recent_logs(limit)
    }

    pub fn debug_log_count(&self) -> usize {
        crate::debug::log_count()
    }

    pub fn debug_log_capacity(&self) -> usize {
        crate::debug::log_capacity()
    }

    pub fn set_debug_log_capacity(&self, capacity: usize) {
        crate::debug::set_log_capacity(capacity);
    }

    pub fn clear_debug_logs(&self) {
        crate::debug::clear_logs();
    }

    pub fn log_trace(&self, target: &str, message: impl AsRef<str>) {
        crate::debug::log_message(DebugLogLevel::Trace, target, message.as_ref());
    }

    pub fn log_debug(&self, target: &str, message: impl AsRef<str>) {
        crate::debug::log_message(DebugLogLevel::Debug, target, message.as_ref());
    }

    pub fn log_info(&self, target: &str, message: impl AsRef<str>) {
        crate::debug::log_message(DebugLogLevel::Info, target, message.as_ref());
    }

    pub fn log_warn(&self, target: &str, message: impl AsRef<str>) {
        crate::debug::log_message(DebugLogLevel::Warn, target, message.as_ref());
    }

    pub fn log_error(&self, target: &str, message: impl AsRef<str>) {
        crate::debug::log_message(DebugLogLevel::Error, target, message.as_ref());
    }

    pub fn create_texture(&mut self, width: u32, height: u32, pixels: &[u8]) -> TextureId {
        self.renderer.create_texture(width, height, pixels)
    }

    /// A picture file that is built into the game.
    pub fn add_picture(&mut self, bytes: &[u8]) -> Result<TextureId, String> {
        let picture = image::load_from_memory(bytes).map_err(|e| e.to_string())?.to_rgba8();
        Ok(self.create_texture(picture.width(), picture.height(), &picture))
    }

    /// Many textures at once, each `(width, height, rgba)`, their mip chains
    /// built in parallel (see [`Renderer::create_textures`]).
    pub fn create_textures(&mut self, items: &[(u32, u32, &[u8])]) -> Vec<TextureId> {
        self.renderer.create_textures(items)
    }

    /// Give textures created from now on a mip chain: hard pixels at their
    /// own size and up, filtered when drawn smaller. Off by default; see
    /// `Renderer::set_texture_mipmaps`. Call it before the art loads.
    pub fn set_texture_mipmaps(&mut self, on: bool) {
        self.renderer.set_texture_mipmaps(on);
    }

    pub fn create_render_target(&mut self, width: u32, height: u32) -> RenderTarget {
        self.renderer.create_render_target(width, height)
    }

    pub fn resize_render_target(&mut self, target: &mut RenderTarget, width: u32, height: u32) {
        self.renderer.resize_render_target(target, width, height);
    }

    pub fn create_world_target(&mut self) -> WorldTarget {
        self.renderer.create_world_target()
    }

    pub fn create_mesh(&mut self, vertices: &[Vertex3D], indices: &[u32]) -> MeshId {
        self.renderer.create_mesh(vertices, indices)
    }

    pub fn replace_mesh(&mut self, id: MeshId, vertices: &[Vertex3D], indices: &[u32]) {
        self.renderer.replace_mesh(id, vertices, indices);
    }

    pub fn load_bytes<P: AsRef<Path>>(&mut self, path: P) -> Result<Arc<[u8]>, AssetError> {
        self.assets.load_bytes(path)
    }

    pub fn load_text<P: AsRef<Path>>(&mut self, path: P) -> Result<Arc<str>, AssetError> {
        self.assets.load_text(path)
    }

    pub fn load_resource<T: DeserializeOwned>(
        &mut self,
        path: impl AsRef<Path>,
    ) -> Result<T, AssetError> {
        let text = self.assets.load_text(&path)?;
        let resolved = self.assets.resolve_path(path.as_ref());
        serde_json::from_str(&text).map_err(|source| AssetError::Json {
            path: resolved,
            source,
        })
    }

    pub fn load_resource_list<T: DeserializeOwned>(
        &mut self,
        path: impl AsRef<Path>,
    ) -> Result<Vec<T>, AssetError> {
        let text = self.assets.load_text(&path)?;
        let resolved = self.assets.resolve_path(path.as_ref());
        serde_json::from_str(&text).map_err(|source| AssetError::Json {
            path: resolved,
            source,
        })
    }

    fn load_asset_pack_from_manifest_path(
        &mut self,
        manifest_path: &Path,
    ) -> Result<(AssetPack, Vec<PathBuf>), AssetError> {
        let manifest = self.assets.load_manifest(manifest_path)?;
        let mut pack = AssetPack::default();
        let mut deps = Vec::new();

        for (alias, rel_path) in manifest.bytes {
            let resolved = self.assets.resolve_path(Path::new(&rel_path));
            deps.push(resolved);
            pack.insert_bytes(alias, self.assets.load_bytes(rel_path)?);
        }
        for (alias, rel_path) in manifest.text {
            let resolved = self.assets.resolve_path(Path::new(&rel_path));
            deps.push(resolved);
            pack.insert_text(alias, self.assets.load_text(rel_path)?);
        }
        for (alias, rel_path) in manifest.fonts {
            let resolved = self.assets.resolve_path(Path::new(&rel_path));
            deps.push(resolved);
            pack.insert_font(
                alias,
                self.assets
                    .load_font(rel_path, |font_bytes| self.renderer.load_font(font_bytes))?,
            );
        }
        for (alias, rel_path) in manifest.textures {
            let resolved = self.assets.resolve_path(Path::new(&rel_path));
            deps.push(resolved);
            pack.insert_texture(alias, self.load_texture(rel_path)?);
        }
        for (alias, sheet) in manifest.sprite_sheets {
            let resolved = self.assets.resolve_path(Path::new(&sheet.path));
            deps.push(resolved);
            pack.insert_sprite_sheet(
                alias,
                self.load_sprite_sheet(sheet.path, sheet.cell_width, sheet.cell_height)?,
            );
        }
        for (alias, rel_path) in manifest.audio {
            let resolved = self.assets.resolve_path(Path::new(&rel_path));
            deps.push(resolved);
            pack.insert_audio(alias, self.load_audio(rel_path)?);
        }
        if !manifest.meshes.is_empty() {
            return Err(AssetError::manifest_message(
                self.assets.root(),
                "2D Engine manifest cannot load mesh entries; use Engine3D instead",
            ));
        }

        Ok((pack, deps))
    }

    pub fn load_asset_bundle<P: AsRef<Path>>(
        &mut self,
        path: P,
    ) -> Result<AssetBundle, AssetError> {
        let manifest_path = self.assets.resolve_path(path.as_ref());
        let (pack, deps) = self.load_asset_pack_from_manifest_path(&manifest_path)?;
        let deps = normalize_asset_bundle_dependencies(deps);
        self.assets
            .record_manifest_deps(manifest_path.clone(), deps.clone());
        self.assets.retain_bundle(&manifest_path, &deps);
        Ok(AssetBundle::new(manifest_path, deps, pack))
    }

    pub fn reload_asset_bundle(&mut self, bundle: &mut AssetBundle) -> Result<(), AssetError> {
        let manifest_path = bundle.manifest_path().to_path_buf();
        let old_deps = bundle.dependencies().to_vec();
        let (pack, deps) = self.load_asset_pack_from_manifest_path(&manifest_path)?;
        let deps = normalize_asset_bundle_dependencies(deps);
        self.assets
            .record_manifest_deps(manifest_path.clone(), deps.clone());
        let released = self
            .assets
            .sync_retained_bundle(&manifest_path, &old_deps, &deps);
        evict_released_asset_paths(&mut self.assets, &mut self.audio, released);
        *bundle = AssetBundle::new(manifest_path, deps, pack);
        Ok(())
    }

    pub fn unload_asset_bundle(&mut self, bundle: &AssetBundle) {
        let released = self
            .assets
            .release_bundle(bundle.manifest_path(), bundle.dependencies());
        evict_released_asset_paths(&mut self.assets, &mut self.audio, released);
    }

    pub fn load_asset_manifest<P: AsRef<Path>>(
        &mut self,
        path: P,
    ) -> Result<AssetPack, AssetError> {
        let manifest_path = self.assets.resolve_path(path.as_ref());
        let (pack, deps) = self.load_asset_pack_from_manifest_path(&manifest_path)?;
        self.assets
            .record_manifest_deps(manifest_path, normalize_asset_bundle_dependencies(deps));
        Ok(pack)
    }

    pub fn load_texture<P: AsRef<Path>>(&mut self, path: P) -> Result<TextureAsset, AssetError> {
        self.assets.load_texture(path, |width, height, pixels| {
            self.renderer.create_texture(width, height, pixels)
        })
    }

    pub fn load_sprite_sheet<P: AsRef<Path>>(
        &mut self,
        path: P,
        cell_width: u32,
        cell_height: u32,
    ) -> Result<SpriteSheet, AssetError> {
        self.assets
            .load_sprite_sheet(path, cell_width, cell_height, |width, height, pixels| {
                self.renderer.create_texture(width, height, pixels)
            })
    }

    pub fn load_audio<P: AsRef<Path>>(&mut self, path: P) -> Result<AudioClip, AssetError> {
        let resolved = self.assets.resolve_path(path.as_ref());
        let bytes = self.assets.load_bytes(path)?;
        Ok(self.audio.register_clip(resolved, bytes))
    }

    /// Look up a boot-time bundled clip by its path key (see
    /// [`EngineConfig::audio_bundles`]). A game that synthesised its sounds at
    /// startup reaches them through this — it holds `&Engine` and therefore
    /// cannot have taken the clip handle itself.
    pub fn bundled_audio(&self, path: &str) -> Option<&AudioClip> {
        self.audio.get_clip(path)
    }

    pub fn play_sound(&self, clip: &AudioClip) -> Result<(), AssetError> {
        self.audio.play(clip)
    }

    pub fn play_sound_on_bus(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        volume: f32,
    ) -> Result<(), AssetError> {
        self.audio.play_on_bus(bus, clip, volume)
    }

    /// Play `clip` once on `bus` at `speed` times its rate (and pitch). See
    /// `AudioSystem::play_on_bus_at_speed`.
    pub fn play_sound_on_bus_at_speed(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        volume: f32,
        speed: f32,
    ) -> Result<(), AssetError> {
        self.audio.play_on_bus_at_speed(bus, clip, volume, speed)
    }

    pub fn play_sound_placed(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        sound: &PlacedSound,
    ) -> Result<(), AssetError> {
        self.audio.play_placed(bus, clip, sound)
    }

    /// Loop `clip` on `bus` until stopped, fading in over `fade_in` seconds.
    /// For beds: engines, crowds, rain. See `AudioSystem::play_loop_on_bus`.
    pub fn play_loop_on_bus(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        volume: f32,
        fade_in: f32,
    ) -> Result<LoopId, AssetError> {
        self.audio.play_loop_on_bus(bus, clip, volume, fade_in)
    }

    pub fn play_loop_placed(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        sound: &PlacedSound,
    ) -> Result<LoopId, AssetError> {
        self.audio.play_loop_placed(bus, clip, sound)
    }

    pub fn move_loop(&self, id: LoopId, sound: &PlacedSound) {
        self.audio.move_loop(id, sound);
    }

    pub fn set_loop_volume(&self, id: LoopId, volume: f32, duration: f32, easing: Easing) {
        self.audio.set_loop_volume(id, volume, duration, easing);
    }

    pub fn stop_loop(&self, id: LoopId, fade_out: f32, easing: Easing) {
        self.audio.stop_loop(id, fade_out, easing);
    }

    pub fn loop_playing(&self, id: LoopId) -> bool {
        self.audio.loop_playing(id)
    }

    pub fn play_music(&self, clip: &AudioClip) -> Result<(), AssetError> {
        self.audio.play_music(clip)
    }

    /// Play decoded samples once on `bus`. For tools; see
    /// [`crate::audio_loop::decode_pcm`].
    pub fn play_samples_on_bus(
        &self,
        bus: AudioBus,
        channels: u16,
        sample_rate: u32,
        samples: Vec<i16>,
        volume: f32,
    ) -> Result<(), AssetError> {
        self.audio
            .play_samples_on_bus(bus, channels, sample_rate, samples, volume)
    }

    pub fn play_music_with_volume(&self, clip: &AudioClip, volume: f32) -> Result<(), AssetError> {
        self.audio.play_music_with_volume(clip, volume)
    }

    pub fn stop_music(&self) {
        self.audio.stop_music();
    }

    pub fn pause_music(&self) {
        self.audio.pause_music();
    }

    pub fn resume_music(&self) {
        self.audio.resume_music();
    }

    pub fn stop_audio_bus(&self, bus: AudioBus) {
        self.audio.stop_bus(bus);
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.audio.set_master_volume(volume);
    }

    pub fn set_audio_bus_volume(&self, bus: AudioBus, volume: f32) {
        self.audio.set_bus_volume(bus, volume);
    }

    pub fn audio_bus_volume(&self, bus: AudioBus) -> f32 {
        self.audio.bus_volume(bus)
    }

    pub fn fade_in_music(
        &self,
        clip: &AudioClip,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        self.audio.fade_in_music(clip, duration, easing)
    }

    pub fn fade_in_music_with_volume(
        &self,
        clip: &AudioClip,
        volume: f32,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        self.audio
            .fade_in_music_with_volume(clip, volume, duration, easing)
    }

    pub fn fade_out_music(&self, duration: f32, easing: Easing) {
        self.audio.fade_out_music(duration, easing);
    }

    pub fn crossfade_music(
        &self,
        clip: &AudioClip,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        self.audio.crossfade_music(clip, duration, easing)
    }

    pub fn crossfade_music_with_volume(
        &self,
        clip: &AudioClip,
        volume: f32,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        self.audio
            .crossfade_music_with_volume(clip, volume, duration, easing)
    }

    pub fn fade_bus_volume(&self, bus: AudioBus, target: f32, duration: f32, easing: Easing) {
        self.audio.fade_bus_volume(bus, target, duration, easing);
    }

    pub fn fade_master_volume(&self, target: f32, duration: f32, easing: Easing) {
        self.audio.fade_master_volume(target, duration, easing);
    }

    pub fn is_audio_fading(&self) -> bool {
        self.audio.is_fading()
    }

    /// Fade a bus's duck level to `level` (1.0 = not ducked). The duck sits on
    /// top of the bus volume, so lowering music under a pop-up never touches
    /// the volume the player set.
    pub fn duck_audio_bus(&self, bus: AudioBus, level: f32, duration: f32, easing: Easing) {
        self.audio.duck_bus(bus, level, duration, easing);
    }

    pub fn audio_bus_duck(&self, bus: AudioBus) -> f32 {
        self.audio.bus_duck(bus)
    }

    /// Whether the window has keyboard focus.
    pub fn window_focused(&self) -> bool {
        self.window_focused
    }

    pub fn load_scene2d<P: AsRef<Path>>(
        &mut self,
        assets: &AssetPack,
        path: P,
    ) -> Result<Scene2D, AssetError> {
        let resolved = self.assets.resolve_path(path.as_ref());
        Scene2D::load_from_path(&resolved, assets)
    }

    pub fn reload_assets_if_changed(&mut self) {
        if !self.hot_reload_enabled || !self.reload_check.due() {
            return;
        }

        for result in self
            .assets
            .reload_changed_textures(|id, width, height, pixels| {
                self.renderer.replace_texture(id, width, height, pixels)
            })
        {
            match result {
                Ok(path) => log::info!("Reloaded texture {}", path.display()),
                Err(error) => log::warn!("Texture reload failed: {error}"),
            }
        }

        for path in self.assets.invalidate_changed_manifests() {
            log::info!("Invalidated asset manifest {}", path.display());
        }

        for result in self.audio.reload_changed() {
            match result {
                Ok(path) => log::info!("Reloaded audio {}", path.display()),
                Err(error) => log::warn!("Audio reload failed: {error}"),
            }
        }
    }

    pub fn validate_manifest<P: AsRef<Path>>(&self, path: P) -> Vec<AssetError> {
        let path = path.as_ref();
        let mut errors = self.assets.validate_manifest(path);
        if let Ok(manifest) = self.assets.peek_manifest(path) {
            if !manifest.meshes.is_empty() {
                errors.push(AssetError::manifest_message(
                    &self.assets.resolve_path(path),
                    "2D Engine manifest cannot contain mesh entries; use Engine3D instead",
                ));
            }
        }
        errors
    }

    pub fn loaded_asset_summary(&self) -> crate::assets::AssetSummary {
        self.assets.loaded_asset_summary()
    }

    pub fn manifest_dependencies<P: AsRef<Path>>(&self, path: P) -> Option<Vec<PathBuf>> {
        self.assets
            .manifest_dependencies(path)
            .map(|deps| deps.to_vec())
    }

    pub fn unload_texture<P: AsRef<Path>>(&mut self, path: P) {
        self.assets.unload_texture(path);
    }

    pub fn unload_data<P: AsRef<Path>>(&mut self, path: P) {
        self.assets.unload_data(path);
    }

    pub fn create_color_texture(&mut self, width: u32, height: u32, color: Color) -> TextureId {
        let r = (color.r.clamp(0.0, 1.0) * 255.0) as u8;
        let g = (color.g.clamp(0.0, 1.0) * 255.0) as u8;
        let b = (color.b.clamp(0.0, 1.0) * 255.0) as u8;
        let a = (color.a.clamp(0.0, 1.0) * 255.0) as u8;
        let pixels: Vec<u8> = [r, g, b, a]
            .iter()
            .copied()
            .cycle()
            .take((width * height * 4) as usize)
            .collect();
        self.renderer.create_texture(width, height, &pixels)
    }

    pub fn white_texture(&self) -> TextureId {
        self.renderer.white_texture
    }

    pub fn font_atlas(&self) -> &text::FontAtlas {
        self.font(text::FontId::DEFAULT)
    }

    /// Every loaded atlas, in `FontId` order. Handed to `Frame::begin_with_fonts`
    /// so scene text can resolve `ui_font` to any of them.
    pub fn fonts(&self) -> &[text::FontAtlas] {
        &self.renderer.fonts
    }

    pub fn load_font<P: AsRef<Path>>(&mut self, path: P) -> Result<text::FontId, AssetError> {
        self.assets
            .load_font(path, |font_bytes| self.renderer.load_font(font_bytes))
            .map(|font| font.id)
    }

    /// Load a pixel face (`text::FontRaster::Pixel`): rasterised on its own
    /// `native_px` grid and drawn nearest-neighbour, so its pixels stay solid
    /// blocks instead of being resampled from a large outline raster.
    pub fn load_pixel_font<P: AsRef<Path>>(
        &mut self,
        path: P,
        native_px: f32,
    ) -> Result<text::FontId, AssetError> {
        self.assets
            .load_font(path, |font_bytes| {
                self.renderer
                    .load_font_with(font_bytes, text::FontRaster::Pixel { native_px })
            })
            .map(|font| font.id)
    }

    pub fn font(&self, id: text::FontId) -> &text::FontAtlas {
        &self.renderer.fonts[id.0]
    }
}

/// Pointer input a game makes up for one frame (see [`Game::synthetic_pointer`]),
/// in the same space as [`InputState::mouse_position`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointerEvent {
    /// Put the pointer here.
    Move(f32, f32),
    /// Press and release a mouse button (0 left, 1 right, 2 middle) where the
    /// pointer is.
    Click(usize),
    /// Press (`true`) or release a mouse button and leave it that way.
    Button(usize, bool),
    /// Turn the wheel, in lines (positive `y` is up).
    Scroll(f32, f32),
}

fn apply_pointer_events(input: &mut InputState, events: Vec<PointerEvent>) {
    for event in events {
        match event {
            PointerEvent::Move(x, y) => input.inject_mouse_move(x, y),
            PointerEvent::Click(button) => input.inject_mouse_click(button),
            PointerEvent::Button(button, down) => input.inject_mouse_button(button, down),
            PointerEvent::Scroll(dx, dy) => input.inject_scroll(dx, dy),
        }
    }
}

pub trait Game: 'static + Sized {
    fn new(engine: &mut Engine) -> Self;

    /// Pointer input the game makes up this frame: a gamepad driving a focus
    /// cursor, say. Asked once a frame, after the gamepads update and before
    /// [`Game::update`], and applied to the engine's input as if the mouse had
    /// done it, so a mouse-driven interface takes it unchanged. A real mouse
    /// moving afterwards moves the pointer back, so the two can be mixed.
    fn synthetic_pointer(&mut self, _engine: &Engine) -> Vec<PointerEvent> {
        Vec::new()
    }

    fn update(&mut self, engine: &Engine, frame: &mut Frame);

    fn fixed_update(&mut self, _engine: &Engine) {}

    fn render(&mut self, _engine: &Engine, _frame: &mut Frame) {}

    fn should_exit(&self) -> bool {
        false
    }

    /// A console command the engine does not know is offered to the game.
    /// Return the lines to print for it, or `None` when the game does not know
    /// it either (the console then says so).
    fn debug_command(&mut self, _engine: &Engine, _command: &str) -> Option<Vec<String>> {
        None
    }

    /// Lines the game adds to the debug overlay, below the engine's own stats.
    /// Asked once a frame, and only while the overlay is visible.
    fn debug_overlay_lines(&self, _engine: &Engine) -> Vec<String> {
        Vec::new()
    }

    /// What this game draws over itself on purpose, for the UI audit
    /// (`RENGINE_UI_AUDIT`, `canvas::audit_findings`): its modals, the labels
    /// it puts on a map, the lines it clips and shows whole elsewhere.
    fn ui_audit_rules(&self) -> canvas::AuditRules {
        canvas::AuditRules::default()
    }
}

/// One line of a headless playtest script.
enum PlayStep {
    /// Advance N frames with no input.
    Wait(u32),
    /// Inject a key press for one frame.
    Key(winit::keyboard::KeyCode),
    /// Move the synthetic cursor to this engine-space position.
    Move(f32, f32),
    /// Press-and-release a mouse button (0=left, 1=right, 2=middle) at the
    /// cursor's current position.
    Click(usize),
    /// Press (`press [button]`, true) or release (`release [button]`, false)
    /// a mouse button and hold that state, for scripted drags.
    Button(usize, bool),
    /// Inject literal text, e.g. into a focused text field — for characters
    /// `key` has no mapping for (letters, punctuation).
    Text(String),
    /// Screenshot this frame to the given path.
    Shot(PathBuf),
    /// Write every named node's rect, as the last frame drew it, to a file:
    /// one `name x y w h` line each (screen pixels, y down). For checking
    /// that a layout holds still between two states.
    Rects(PathBuf),
    /// Move the cursor to the centre of a named scene node, as the previous
    /// frame laid it out (`move @name`, or `move @name#2` for the third
    /// node drawn under that name).
    MoveTo(NodeTarget),
    /// `MoveTo`, then click there (`click @name [button]`).
    ClickOn(NodeTarget, usize),
    /// Turn the mouse wheel this frame (`wheel <dy>`, lines, positive is up),
    /// at wherever the cursor is.
    Wheel(f32),
}

/// A named scene node in a play script: `@name`, or `@name#n` for the `n`th
/// (0-based, in draw order) of several drawn under one name, a repeater's
/// rows for instance.
struct NodeTarget {
    name: String,
    nth: usize,
}

impl NodeTarget {
    fn parse(word: &str) -> Option<Self> {
        let target = word.strip_prefix('@')?;
        let (name, nth) = match target.rsplit_once('#') {
            Some((name, n)) => (
                name,
                n.parse()
                    .unwrap_or_else(|_| panic!("bad node index in play script: {word}")),
            ),
            None => (target, 0),
        };
        Some(Self {
            name: name.to_string(),
            nth,
        })
    }

    /// Where the node's centre is in engine space (origin at the window
    /// centre, +y up), read off what the last frame drew. A target that is
    /// not on screen is a broken script, so this panics and says what was.
    fn resolve(&self, frame: &Frame) -> (f32, f32) {
        let Some([x, y, w, h]) = frame.find_node_rect(&self.name, self.nth) else {
            let names = frame.visible_node_names();
            panic!(
                "play script: no node `{}`#{} on screen; {} named nodes were: {}",
                self.name,
                self.nth,
                names.len(),
                names.join(", ")
            );
        };
        let (sw, sh) = frame.screen_size();
        (x + w * 0.5 - sw as f32 * 0.5, sh as f32 * 0.5 - (y + h * 0.5))
    }
}

/// Asks the disk about changed assets once a second, not once a frame. The
/// check reads every loaded file's timestamp: 26 ms a frame on a game with a
/// few hundred files, in every build with hot reload on.
#[derive(Default)]
struct ReloadCheck(Option<std::time::Instant>);

impl ReloadCheck {
    const EVERY: std::time::Duration = std::time::Duration::from_secs(1);

    fn due(&mut self) -> bool {
        let due = self.0.is_none_or(|last| last.elapsed() >= Self::EVERY);
        if due {
            self.0 = Some(std::time::Instant::now());
        }
        due
    }
}

/// Scripted keyboard/mouse input + screenshots for headless playtesting.
/// Enabled by pointing `RENGINE_PLAY_SCRIPT` at a text file whose lines are
/// `wait N`, `key <KeyCode>`, `move <x> <y>`, `click [button]`,
/// `press [button]`, `release [button]`,
/// `wheel <dy>`, `text <literal>`, `shot <path>`, or `rects <path>` (every
/// named node's rect, for layout checks). Coordinates are engine space (origin
/// at window centre, +y up — see [`InputState::mouse_position`]), so a click
/// target for a UI panel is whatever `resolved_rect`/layout math the game
/// itself would compute for that element.
///
/// Better than coordinates: `move @node` and `click @node [button]` aim at a
/// named scene node's centre, as the previous frame laid it out (`@node#n`
/// for the `n`th of several with one name). A layout change then moves the
/// click with the thing it is aimed at, and a node that is not on screen
/// stops the run with a list of what was.
///
/// With `RENGINE_PLAY_FOLLOW` set, running out of script does not end the run:
/// the frame blocks until more complete lines are appended to the file, so a
/// session can be played one decision at a time. Headless time is fixed-step,
/// so the block changes nothing about what the game computes.
struct PlayScript {
    steps: std::collections::VecDeque<PlayStep>,
    waiting: u32,
    finished: bool,
    /// Follow mode: the script's path and how many bytes of it are consumed.
    follow: Option<(PathBuf, usize)>,
}

impl PlayScript {
    fn from_env() -> Option<Self> {
        let path = std::env::var("RENGINE_PLAY_SCRIPT").ok()?;
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read play script {path}: {e}"));
        let follow = std::env::var_os("RENGINE_PLAY_FOLLOW").is_some();
        // A follower only takes whole lines, so a half-appended one waits.
        let taken = match follow {
            true => text.rfind('\n').map_or(0, |i| i + 1),
            false => text.len(),
        };
        Some(Self {
            steps: Self::parse(&text[..taken]).into(),
            waiting: 0,
            finished: false,
            follow: follow.then(|| (PathBuf::from(path), taken)),
        })
    }

    fn parse(text: &str) -> Vec<PlayStep> {
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| {
                let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
                let rest = rest.trim();
                match verb {
                    "wait" => PlayStep::Wait(rest.parse().unwrap_or(1)),
                    "shot" => PlayStep::Shot(PathBuf::from(rest)),
                    "rects" => PlayStep::Rects(PathBuf::from(rest)),
                    "key" => PlayStep::Key(
                        parse_key_code(rest)
                            .unwrap_or_else(|| panic!("unknown key in play script: {rest}")),
                    ),
                    "move" if rest.starts_with('@') => PlayStep::MoveTo(
                        NodeTarget::parse(rest).expect("`@` was just checked"),
                    ),
                    "click" if rest.starts_with('@') => {
                        let mut parts = rest.split_whitespace();
                        let target = NodeTarget::parse(parts.next().unwrap_or_default())
                            .expect("`@` was just checked");
                        let button = parts.next().map_or(0, |b| {
                            b.parse().unwrap_or_else(|_| {
                                panic!("bad click button in play script: {rest}")
                            })
                        });
                        PlayStep::ClickOn(target, button)
                    }
                    "move" => {
                        let mut parts = rest.split_whitespace();
                        let x: f32 = parts
                            .next()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or_else(|| panic!("bad move x in play script: {rest}"));
                        let y: f32 = parts
                            .next()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or_else(|| panic!("bad move y in play script: {rest}"));
                        PlayStep::Move(x, y)
                    }
                    "click" => {
                        let button = if rest.is_empty() {
                            0
                        } else {
                            rest.parse().unwrap_or_else(|_| {
                                panic!("bad click button in play script: {rest}")
                            })
                        };
                        PlayStep::Click(button)
                    }
                    "press" | "release" => PlayStep::Button(
                        if rest.is_empty() {
                            0
                        } else {
                            rest.parse().unwrap_or_else(|_| {
                                panic!("bad {verb} button in play script: {rest}")
                            })
                        },
                        verb == "press",
                    ),
                    "text" => PlayStep::Text(rest.to_string()),
                    "wheel" => PlayStep::Wheel(
                        rest.parse()
                            .unwrap_or_else(|_| panic!("bad wheel delta in play script: {rest}")),
                    ),
                    other => panic!("unknown play script verb: {other}"),
                }
            })
            .collect()
    }

    /// Follow mode: block until the file grows by at least one whole line.
    fn wait_for_more(&mut self) -> bool {
        let Some((path, taken)) = self.follow.as_mut() else {
            return false;
        };
        loop {
            if let Ok(text) = std::fs::read_to_string(&*path) {
                if let Some(end) = text.get(*taken..).and_then(|rest| rest.rfind('\n')) {
                    let chunk = &text[*taken..*taken + end + 1];
                    *taken += end + 1;
                    self.steps.extend(Self::parse(chunk));
                    return true;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    fn finished(&self) -> bool {
        self.finished
    }

    /// Run this frame's steps: consumes keys until a wait/shot boundary.
    /// Returns a screenshot path when this frame should be captured.
    ///
    /// `last_frame` is the frame drawn last time round, still holding its node
    /// records, which is where `@node` targets are looked up.
    fn step(&mut self, input: &mut InputState, last_frame: &Frame) -> Option<PathBuf> {
        if self.waiting > 0 {
            self.waiting -= 1;
            return None;
        }
        loop {
            match self.steps.pop_front() {
                Some(PlayStep::Key(key)) => {
                    input.inject_key_press(key);
                    // A real keyboard delivers a text event next to the key event, so
                    // scripted input has to as well or text fields never see it.
                    if let Some(ch) = key_code_text(key) {
                        input.inject_text(ch);
                    }
                }
                Some(PlayStep::Move(x, y)) => input.inject_mouse_move(x, y),
                Some(PlayStep::Click(button)) => input.inject_mouse_click(button),
                Some(PlayStep::Button(button, down)) => input.inject_mouse_button(button, down),
                Some(PlayStep::Text(text)) => input.inject_text(&text),
                Some(PlayStep::MoveTo(target)) => {
                    let (x, y) = target.resolve(last_frame);
                    input.inject_mouse_move(x, y);
                }
                Some(PlayStep::ClickOn(target, button)) => {
                    let (x, y) = target.resolve(last_frame);
                    input.inject_mouse_move(x, y);
                    input.inject_mouse_click(button);
                }
                Some(PlayStep::Wheel(dy)) => input.inject_scroll(0.0, dy),
                Some(PlayStep::Wait(frames)) => {
                    self.waiting = frames.saturating_sub(1);
                    return None;
                }
                Some(PlayStep::Shot(path)) => return Some(path),
                Some(PlayStep::Rects(path)) => {
                    let text: String = last_frame
                        .node_rects()
                        .into_iter()
                        .map(|(name, [x, y, w, h])| format!("{name} {x:.1} {y:.1} {w:.1} {h:.1}
"))
                        .collect();
                    if let Err(error) = std::fs::write(&path, text) {
                        log::warn!("play script: could not write {}: {error}", path.display());
                    }
                }
                None if self.wait_for_more() => {}
                None => {
                    self.finished = true;
                    return None;
                }
            }
        }
    }
}

/// The text a key would commit, for keys that produce a character.
fn key_code_text(key: winit::keyboard::KeyCode) -> Option<&'static str> {
    use winit::keyboard::KeyCode as K;
    Some(match key {
        K::Digit0 => "0",
        K::Digit1 => "1",
        K::Digit2 => "2",
        K::Digit3 => "3",
        K::Digit4 => "4",
        K::Digit5 => "5",
        K::Digit6 => "6",
        K::Digit7 => "7",
        K::Digit8 => "8",
        K::Digit9 => "9",
        K::Space => " ",
        _ => return None,
    })
}

/// Map a play-script key name onto a winit `KeyCode`.
fn parse_key_code(name: &str) -> Option<winit::keyboard::KeyCode> {
    use winit::keyboard::KeyCode as K;
    Some(match name.to_ascii_lowercase().as_str() {
        "space" => K::Space,
        "enter" => K::Enter,
        "escape" | "esc" => K::Escape,
        "backspace" => K::Backspace,
        "delete" => K::Delete,
        "tab" => K::Tab,
        "[" | "bracketleft" => K::BracketLeft,
        "]" | "bracketright" => K::BracketRight,
        "up" => K::ArrowUp,
        "down" => K::ArrowDown,
        "left" => K::ArrowLeft,
        "right" => K::ArrowRight,
        "f1" => K::F1,
        "f2" => K::F2,
        "f3" => K::F3,
        "0" => K::Digit0,
        "1" => K::Digit1,
        "2" => K::Digit2,
        "3" => K::Digit3,
        "4" => K::Digit4,
        "5" => K::Digit5,
        "6" => K::Digit6,
        "7" => K::Digit7,
        "8" => K::Digit8,
        "9" => K::Digit9,
        "a" => K::KeyA,
        "b" => K::KeyB,
        "c" => K::KeyC,
        "d" => K::KeyD,
        "e" => K::KeyE,
        "f" => K::KeyF,
        "g" => K::KeyG,
        "h" => K::KeyH,
        "i" => K::KeyI,
        "j" => K::KeyJ,
        "k" => K::KeyK,
        "l" => K::KeyL,
        "m" => K::KeyM,
        "n" => K::KeyN,
        "o" => K::KeyO,
        "p" => K::KeyP,
        "q" => K::KeyQ,
        "r" => K::KeyR,
        "s" => K::KeyS,
        "t" => K::KeyT,
        "u" => K::KeyU,
        "v" => K::KeyV,
        "w" => K::KeyW,
        "x" => K::KeyX,
        "y" => K::KeyY,
        "z" => K::KeyZ,
        _ => return None,
    })
}

pub fn run<G: Game>(config: EngineConfig) -> Result<(), Box<dyn std::error::Error>> {
    debug::init_logging();
    debug::set_log_capacity(config.debug_log_capacity);

    let headless = config.headless;
    let show_fps = config.show_fps;
    let fixed_dt = config.fixed_dt;
    let headless_capture_path = config.headless_capture_path.clone();
    let gamepad_assign = config.gamepad_assign;
    assert!(
        config.render_width.is_some() == config.render_height.is_some(),
        "render_width and render_height must both be set or both be None"
    );
    let render_res = config
        .render_width
        .and_then(|w| config.render_height.map(|h| (w, h)));
    if let Some((rw, rh)) = render_res {
        assert!(
            rw >= 1 && rh >= 1,
            "render_width and render_height must both be >= 1"
        );
    }
    let scale_mode = config.scale_mode;

    let event_loop = EventLoop::new()?;
    let window = Arc::new(
        WindowBuilder::new()
            .with_title(&config.title)
            .with_inner_size(LogicalSize::new(config.width, config.height))
            .with_visible(!headless)
            .build(&event_loop)?,
    );
    window.set_ime_allowed(true);
    let initial_size = window.inner_size();
    let (window_width, window_height) = logical_size_from_physical(
        initial_size.width,
        initial_size.height,
        window.scale_factor(),
    );

    let present_mode = if config.vsync {
        wgpu::PresentMode::AutoVsync
    } else {
        wgpu::PresentMode::AutoNoVsync
    };
    let renderer = pollster::block_on(Renderer::new(window.clone(), present_mode))?;

    let mut engine = Engine {
        renderer,
        assets: AssetPipeline::default(),
        audio: AudioSystem::new(config.headless),
        input: InputState::new(),
        time: TimeState::new(),
        window_width,
        window_height,
        render_resolution: render_res,
        gamepads: GamepadSystem::new(gamepad_assign),
        hot_reload_enabled: config.hot_reload,
        reload_check: ReloadCheck::default(),
        debug_ui: DebugUiState::new(config.show_debug_overlay).with_hotkeys(config.debug_hotkeys),
        actions: ActionMap::new(),
        rng: RefCell::new(Rng::from_time()),
        postfx_chain: PostFxChain::new(),
        pending_texture_requests: RefCell::new(Vec::new()),
        failed_texture_requests: RefCell::new(HashMap::new()),
        window_focused: true,
        window: window.clone(),
    };
    // G8: register in-memory (synthesised/bundled) audio before the first
    // frame, so games can play sounds that never touched disk.
    for (path, bytes) in &config.audio_bundles {
        engine
            .audio
            .register_clip(PathBuf::from(path), Arc::from(bytes.as_slice()));
    }
    engine.time.set_fixed_dt(fixed_dt);
    // Headless runs (captures, smoke tests, CI) advance time by a fixed step so
    // output is reproducible frame-for-frame instead of depending on wall clock.
    engine.time.set_deterministic(headless);
    if let Some((rw, rh)) = render_res {
        engine.renderer.init_offscreen(rw, rh, scale_mode);
    }

    let mut game = G::new(&mut engine);
    let mut frame = Frame::new();

    if headless {
        let mut headless_frame = Frame::new();
        // ponytail: playtest driver — scripted keys + screenshots, headless only.
        let mut play_script = PlayScript::from_env();
        loop {
            engine.time.tick();
            engine.gamepads.update();
            engine.gamepads.translate_to_keys(&mut engine.input);
            engine.reload_assets_if_changed();
            engine.process_requested_textures();
            engine.audio.update(engine.time.dt());
            while engine.time.consume_fixed_step() {
                game.fixed_update(&engine);
            }
            let shot = play_script
                .as_mut()
                .and_then(|script| script.step(&mut engine.input, &headless_frame));
            let pointer = game.synthetic_pointer(&engine);
            apply_pointer_events(&mut engine.input, pointer);
            headless_frame.begin_with_fonts(
                engine.game_size(),
                engine.font_atlas(),
                engine.fonts(),
            );
            headless_frame.set_pixel_grid(engine.renderer.canvas_pixel_grid(engine.game_size()));
            game.update(&engine, &mut headless_frame);
            game.render(&engine, &mut headless_frame);
            if let Some(shot_path) = shot {
                let captured = engine
                    .renderer
                    .capture_frame_rgba(&mut headless_frame, &engine.postfx_chain)
                    .map_err(|error| format!("failed to capture playtest frame: {error}"))?;
                if let Some(parent) = shot_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)?;
                    }
                }
                image::save_buffer(
                    &shot_path,
                    &captured.rgba8,
                    captured.width,
                    captured.height,
                    image::ColorType::Rgba8,
                )?;
                write_capture_audit(&shot_path, &headless_frame, &game.ui_audit_rules())?;
            }
            // A finished play script ends the run, but must still honour
            // `--capture` — otherwise a script that is shorter than the frame
            // limit exits 0 having written nothing, and the caller only finds
            // out when it goes looking for a file that isn't there.
            if game.should_exit() || play_script.as_ref().is_some_and(PlayScript::finished) {
                if let Some(path) = &headless_capture_path {
                    let captured = engine
                        .renderer
                        .capture_frame_rgba(&mut headless_frame, &engine.postfx_chain)
                        .map_err(|error| format!("failed to capture headless frame: {error}"))?;
                    if let Some(parent) = path.parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent)?;
                        }
                    }
                    image::save_buffer(
                        path,
                        &captured.rgba8,
                        captured.width,
                        captured.height,
                        image::ColorType::Rgba8,
                    )?;
                    write_capture_audit(path, &headless_frame, &game.ui_audit_rules())?;
                }
                return Ok(());
            }
            engine.input.end_frame();
        }
    }

    event_loop.run(move |event, target| {
        target.set_control_flow(winit::event_loop::ControlFlow::Poll);
        match event {
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => target.exit(),

                WindowEvent::Focused(focused) => engine.window_focused = focused,

                WindowEvent::Resized(new_size) => {
                    (engine.window_width, engine.window_height) = logical_size_from_physical(
                        new_size.width,
                        new_size.height,
                        window.scale_factor(),
                    );
                    engine.renderer.resize(new_size.width, new_size.height);
                }

                WindowEvent::KeyboardInput { event, .. } => {
                    let _ = route_debug_keyboard_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        &event,
                        DebugEscapeHandling::None,
                    );
                }

                WindowEvent::Ime(event) => {
                    route_debug_ime_event(&mut engine.input, &mut engine.debug_ui, event);
                }

                WindowEvent::CursorMoved { position, .. } => {
                    // Map into canvas space so hit-testing matches canvas-positioned
                    // UI. Winit reports physical pixels; the game uses logical
                    // center-origin coordinates.
                    let (x, y) = logical_point_from_physical(
                        position.x,
                        position.y,
                        engine.window_width,
                        engine.window_height,
                        window.scale_factor(),
                    );
                    let c = engine.window_to_canvas(glam::Vec2::new(x, y));
                    engine.input.handle_cursor_moved(c.x, c.y);
                }

                WindowEvent::MouseInput { button, state, .. } => {
                    let idx = match button {
                        MouseButton::Left => 0,
                        MouseButton::Right => 1,
                        MouseButton::Middle => 2,
                        MouseButton::Back => 3,
                        MouseButton::Forward => 4,
                        _ => return,
                    };
                    let window_size = engine.window_size();
                    route_debug_mouse_button_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        window_size,
                        idx,
                        state,
                    );
                }

                WindowEvent::MouseWheel { delta, .. } => {
                    let (dx, dy) = match delta {
                        MouseScrollDelta::LineDelta(x, y) => (x, y),
                        MouseScrollDelta::PixelDelta(pos) => {
                            let scale = window.scale_factor().max(f64::EPSILON) as f32;
                            (pos.x as f32 / scale / 40.0, pos.y as f32 / scale / 40.0)
                        }
                    };
                    let window_size = engine.window_size();
                    route_debug_scroll_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        window_size,
                        dx,
                        dy,
                    );
                }

                WindowEvent::RedrawRequested => {
                    engine.time.tick();
                    engine.gamepads.update();
                    engine.gamepads.translate_to_keys(&mut engine.input);
                    engine.reload_assets_if_changed();
                    engine.process_requested_textures();
                    engine.audio.update(engine.time.dt());
                    drain_debug_commands_for_game(&mut engine, &mut game);

                    while engine.time.consume_fixed_step() {
                        game.fixed_update(&engine);
                    }
                    let pointer = game.synthetic_pointer(&engine);
                    apply_pointer_events(&mut engine.input, pointer);
                    frame.begin_with_fonts(engine.game_size(), engine.font_atlas(), engine.fonts());
                    frame.set_pixel_grid(engine.renderer.canvas_pixel_grid(engine.game_size()));
                    game.update(&engine, &mut frame);

                    if game.should_exit() {
                        target.exit();
                        return;
                    }

                    game.render(&engine, &mut frame);

                    if engine.debug_ui.overlay_visible() {
                        let lines = game.debug_overlay_lines(&engine);
                        engine.debug_ui.set_host_lines(lines);
                    }
                    push_builtin_2d_overlays(&mut frame, &engine, show_fps);
                    engine
                        .renderer
                        .render_frame(&mut frame, &engine.postfx_chain);

                    engine.input.end_frame();
                }

                _ => {}
            },

            Event::AboutToWait => {
                window.request_redraw();
            }

            _ => {}
        }
    })?;

    Ok(())
}

pub fn run_with_scenes<F>(config: EngineConfig, init: F) -> Result<(), Box<dyn std::error::Error>>
where
    F: FnOnce(&mut Engine, &mut Globals) -> Box<dyn Scene>,
{
    debug::init_logging();
    debug::set_log_capacity(config.debug_log_capacity);

    let headless = config.headless;
    let show_fps = config.show_fps;
    let fixed_dt = config.fixed_dt;
    let gamepad_assign = config.gamepad_assign;
    let render_res = config
        .render_width
        .and_then(|w| config.render_height.map(|h| (w, h)));
    let scale_mode = config.scale_mode;

    let event_loop = EventLoop::new()?;
    let window = Arc::new(
        WindowBuilder::new()
            .with_title(&config.title)
            .with_inner_size(LogicalSize::new(config.width, config.height))
            .with_visible(!headless)
            .build(&event_loop)?,
    );
    window.set_ime_allowed(true);
    let initial_size = window.inner_size();
    let (window_width, window_height) = logical_size_from_physical(
        initial_size.width,
        initial_size.height,
        window.scale_factor(),
    );

    let present_mode = if config.vsync {
        wgpu::PresentMode::AutoVsync
    } else {
        wgpu::PresentMode::AutoNoVsync
    };
    let renderer = pollster::block_on(Renderer::new(window.clone(), present_mode))?;

    let mut engine = Engine {
        renderer,
        assets: AssetPipeline::default(),
        audio: AudioSystem::new(config.headless),
        input: InputState::new(),
        time: TimeState::new(),
        window_width,
        window_height,
        render_resolution: render_res,
        gamepads: GamepadSystem::new(gamepad_assign),
        hot_reload_enabled: config.hot_reload,
        reload_check: ReloadCheck::default(),
        debug_ui: DebugUiState::new(config.show_debug_overlay).with_hotkeys(config.debug_hotkeys),
        actions: ActionMap::new(),
        rng: RefCell::new(Rng::from_time()),
        postfx_chain: PostFxChain::new(),
        pending_texture_requests: RefCell::new(Vec::new()),
        failed_texture_requests: RefCell::new(HashMap::new()),
        window_focused: true,
        window: window.clone(),
    };
    // G8: register in-memory (synthesised/bundled) audio before the first
    // frame, so games can play sounds that never touched disk.
    for (path, bytes) in &config.audio_bundles {
        engine
            .audio
            .register_clip(PathBuf::from(path), Arc::from(bytes.as_slice()));
    }
    engine.time.set_fixed_dt(fixed_dt);
    // Headless runs (captures, smoke tests, CI) advance time by a fixed step so
    // output is reproducible frame-for-frame instead of depending on wall clock.
    engine.time.set_deterministic(headless);
    if let Some((rw, rh)) = render_res {
        engine.renderer.init_offscreen(rw, rh, scale_mode);
    }

    let mut globals = Globals::new();
    let mut stack: Vec<Box<dyn Scene>> = Vec::new();

    let mut initial = init(&mut engine, &mut globals);
    initial.on_enter(&mut engine, &mut globals);
    stack.push(initial);
    let mut frame = Frame::new();

    if headless {
        loop {
            engine.time.tick();
            engine.gamepads.update();
            engine.gamepads.translate_to_keys(&mut engine.input);
            engine.reload_assets_if_changed();
            engine.audio.update(engine.time.dt());

            while engine.time.consume_fixed_step() {
                if let Some(scene) = stack.last_mut() {
                    scene.fixed_update(&engine, &mut globals);
                }
            }

            frame.begin_with_fonts(engine.game_size(), engine.font_atlas(), engine.fonts());
            frame.set_pixel_grid(engine.renderer.canvas_pixel_grid(engine.game_size()));
            let op = if let Some(scene) = stack.last_mut() {
                scene.update(&engine, &mut globals, &mut frame)
            } else {
                return Ok(());
            };

            apply_scene_op(&mut stack, op, &mut engine, &mut globals);

            if stack.is_empty() {
                return Ok(());
            }

            engine.input.end_frame();
        }
    }

    let mut transition: Option<crate::scene::ActiveTransition> = None;

    event_loop.run(move |event, target| {
        target.set_control_flow(winit::event_loop::ControlFlow::Poll);
        match event {
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => target.exit(),

                WindowEvent::Focused(focused) => engine.window_focused = focused,

                WindowEvent::Resized(new_size) => {
                    (engine.window_width, engine.window_height) = logical_size_from_physical(
                        new_size.width,
                        new_size.height,
                        window.scale_factor(),
                    );
                    engine.renderer.resize(new_size.width, new_size.height);
                }

                WindowEvent::KeyboardInput { event, .. } => {
                    let _ = route_debug_keyboard_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        &event,
                        DebugEscapeHandling::None,
                    );
                }

                WindowEvent::Ime(event) => {
                    route_debug_ime_event(&mut engine.input, &mut engine.debug_ui, event);
                }

                WindowEvent::CursorMoved { position, .. } => {
                    // Map into canvas space so hit-testing matches canvas-positioned
                    // UI. Winit reports physical pixels; the game uses logical
                    // center-origin coordinates.
                    let (x, y) = logical_point_from_physical(
                        position.x,
                        position.y,
                        engine.window_width,
                        engine.window_height,
                        window.scale_factor(),
                    );
                    let c = engine.window_to_canvas(glam::Vec2::new(x, y));
                    engine.input.handle_cursor_moved(c.x, c.y);
                }

                WindowEvent::MouseInput { button, state, .. } => {
                    let idx = match button {
                        MouseButton::Left => 0,
                        MouseButton::Right => 1,
                        MouseButton::Middle => 2,
                        MouseButton::Back => 3,
                        MouseButton::Forward => 4,
                        _ => return,
                    };
                    let window_size = engine.window_size();
                    route_debug_mouse_button_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        window_size,
                        idx,
                        state,
                    );
                }

                WindowEvent::MouseWheel { delta, .. } => {
                    let (dx, dy) = match delta {
                        MouseScrollDelta::LineDelta(x, y) => (x, y),
                        MouseScrollDelta::PixelDelta(pos) => {
                            let scale = window.scale_factor().max(f64::EPSILON) as f32;
                            (pos.x as f32 / scale / 40.0, pos.y as f32 / scale / 40.0)
                        }
                    };
                    let window_size = engine.window_size();
                    route_debug_scroll_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        window_size,
                        dx,
                        dy,
                    );
                }

                WindowEvent::RedrawRequested => {
                    engine.time.tick();
                    engine.gamepads.update();
                    engine.gamepads.translate_to_keys(&mut engine.input);
                    engine.reload_assets_if_changed();
                    engine.process_requested_textures();
                    engine.audio.update(engine.time.dt());
                    drain_debug_commands_2d(&mut engine);

                    while engine.time.consume_fixed_step() {
                        if let Some(scene) = stack.last_mut() {
                            scene.fixed_update(&engine, &mut globals);
                        }
                    }

                    frame.begin_with_fonts(engine.game_size(), engine.font_atlas(), engine.fonts());
                    frame.set_pixel_grid(engine.renderer.canvas_pixel_grid(engine.game_size()));

                    if transition.is_none() {
                        let op = if let Some(scene) = stack.last_mut() {
                            scene.update(&engine, &mut globals, &mut frame)
                        } else {
                            target.exit();
                            return;
                        };

                        match op {
                            SceneOp::FadePush(new_scene, t) => {
                                transition = Some(crate::scene::ActiveTransition::new(
                                    t,
                                    SceneOp::Push(new_scene),
                                ));
                            }
                            SceneOp::FadeSwitch(new_scene, t) => {
                                transition = Some(crate::scene::ActiveTransition::new(
                                    t,
                                    SceneOp::Switch(new_scene),
                                ));
                            }
                            SceneOp::FadePop(t) => {
                                transition =
                                    Some(crate::scene::ActiveTransition::new(t, SceneOp::Pop));
                            }
                            other => {
                                apply_scene_op(&mut stack, other, &mut engine, &mut globals);
                            }
                        }
                    }

                    if let Some(ref mut t) = transition {
                        t.tick(engine.time.dt());
                        if t.at_midpoint() {
                            if let Some(pending) = t.pending_op.take() {
                                apply_scene_op(&mut stack, pending, &mut engine, &mut globals);
                            }
                        }
                    }

                    if stack.is_empty() {
                        target.exit();
                        return;
                    }

                    for scene in stack.iter() {
                        scene.render(&engine, &globals, &mut frame);
                    }

                    if let Some(ref t) = transition {
                        let alpha = t.alpha();
                        if alpha > 0.001 {
                            let screen_size = engine.window_size();
                            let hw = screen_size.0 as f32 / 2.0;
                            let hh = screen_size.1 as f32 / 2.0;
                            let atlas: *const text::FontAtlas = &engine.renderer.fonts[0];
                            let mut overlay = canvas::Canvas::new(screen_size, atlas);
                            let c =
                                crate::assets::Color::new(t.color.r, t.color.g, t.color.b, alpha);
                            overlay.rect(-hw, -hh, screen_size.0 as f32, screen_size.1 as f32, c);
                            frame.canvases.push(overlay);
                        }
                    }

                    if let Some(ref t) = transition {
                        if t.is_done() {
                            transition = None;
                        }
                    }

                    push_builtin_2d_overlays(&mut frame, &engine, show_fps);
                    engine
                        .renderer
                        .render_frame(&mut frame, &engine.postfx_chain);

                    engine.input.end_frame();
                }

                _ => {}
            },

            Event::AboutToWait => {
                window.request_redraw();
            }

            _ => {}
        }
    })?;

    Ok(())
}

fn apply_scene_op(
    stack: &mut Vec<Box<dyn Scene>>,
    op: SceneOp,
    engine: &mut Engine,
    globals: &mut Globals,
) {
    match op {
        SceneOp::Continue => {}
        SceneOp::Quit => {
            while let Some(mut scene) = stack.pop() {
                scene.on_exit(engine, globals);
            }
        }
        SceneOp::Push(mut new_scene) => {
            if let Some(current) = stack.last_mut() {
                current.on_pause(engine, globals);
            }
            new_scene.on_enter(engine, globals);
            stack.push(new_scene);
        }
        SceneOp::Pop => {
            if let Some(mut old) = stack.pop() {
                old.on_exit(engine, globals);
            }
            if let Some(current) = stack.last_mut() {
                current.on_resume(engine, globals);
            }
        }
        SceneOp::Switch(mut new_scene) => {
            if let Some(mut old) = stack.pop() {
                old.on_exit(engine, globals);
            }
            new_scene.on_enter(engine, globals);
            stack.push(new_scene);
        }
        SceneOp::FadePush(new_scene, _) => {
            apply_scene_op(stack, SceneOp::Push(new_scene), engine, globals);
        }
        SceneOp::FadeSwitch(new_scene, _) => {
            apply_scene_op(stack, SceneOp::Switch(new_scene), engine, globals);
        }
        SceneOp::FadePop(_) => {
            apply_scene_op(stack, SceneOp::Pop, engine, globals);
        }
    }
}

struct FrameLimiter {
    interval: std::time::Duration,
    next: std::time::Instant,
}

impl FrameLimiter {
    fn new(max_fps: Option<u32>) -> Self {
        Self {
            interval: Self::interval(max_fps),
            next: std::time::Instant::now(),
        }
    }

    fn interval(max_fps: Option<u32>) -> std::time::Duration {
        let seconds = max_fps.map_or(0.0, |fps| 1.0 / fps.max(1) as f64);
        std::time::Duration::from_secs_f64(seconds)
    }

    fn time_left(&mut self, now: std::time::Instant) -> Option<std::time::Duration> {
        if now < self.next {
            return Some(self.next - now);
        }
        self.next = (self.next + self.interval).max(now);
        None
    }
}

fn request_next_frame(window: &Window, limiter: &mut FrameLimiter) {
    const SPIN: std::time::Duration = std::time::Duration::from_millis(1);
    match limiter.time_left(std::time::Instant::now()) {
        Some(left) => std::thread::sleep(left.saturating_sub(SPIN)),
        None => window.request_redraw(),
    }
}

#[cfg(test)]
mod frame_limiter_tests {
    use super::FrameLimiter;
    use std::time::Duration;

    #[test]
    fn holds_the_rate_and_does_not_rush_after_a_stall() {
        let mut limiter = FrameLimiter::new(Some(100));
        let mut unlimited = FrameLimiter::new(None);
        let start = unlimited.next;
        limiter.next = start;
        let frames = |limiter: &mut FrameLimiter, from: u64, to: u64| {
            (from..to)
                .filter(|&ms| limiter.time_left(start + Duration::from_millis(ms)).is_none())
                .count()
        };
        assert_eq!(frames(&mut limiter, 0, 1000), 100);
        assert!(frames(&mut limiter, 3000, 3100) <= 11);
        assert_eq!(frames(&mut unlimited, 0, 50), 50);
    }
}

/// The error the 3D loops end with when the graphics card is gone.
/// Gets a lost GPU back while the game keeps running.
struct Recovery {
    /// Since when nothing is drawn, and when it was last tried.
    lost: Option<(Instant, Instant)>,
    recovered: Vec<Instant>,
}

impl Recovery {
    const TRY_AGAIN: Duration = Duration::from_millis(500);
    const GIVE_UP: Duration = Duration::from_secs(20);
    /// A driver that fails this often in a minute won't get better.
    const MOST: usize = 3;

    fn new(renderer: &mut Renderer3D) -> Self {
        let frames = std::env::var("RENGINE_LOSE_GPU").ok();
        renderer.lose_after(frames.and_then(|frames| frames.parse().ok()));
        Self { lost: None, recovered: Vec::new() }
    }

    fn worn_out(&mut self, now: Instant) -> bool {
        self.recovered.retain(|at| now - *at < Duration::from_secs(60));
        self.recovered.len() >= Self::MOST
    }

    /// Call after every frame. False when there is no point in going on.
    fn keep_drawing(&mut self, renderer: &mut Renderer3D) -> bool {
        if !renderer.device_lost() {
            return true;
        }
        let now = Instant::now();
        let first = self.lost.is_none();
        if first && self.worn_out(now) {
            return false;
        }
        let (since, tried) = self.lost.get_or_insert((now, now));
        if !first && now - *tried < Self::TRY_AGAIN {
            return true;
        }
        match renderer.rebuild() {
            Ok(()) => {
                log::warn!("GPU back after {:.1} s", since.elapsed().as_secs_f32());
                self.lost = None;
                self.recovered.push(Instant::now());
                true
            }
            Err(error) => {
                log::error!("GPU not back yet: {error}");
                *tried = Instant::now();
                since.elapsed() < Self::GIVE_UP
            }
        }
    }
}

pub const GPU_LOST: &str = "the graphics driver stopped responding, so the game had to close";

fn gamepads_3d(config: &EngineConfig, headless: bool) -> Option<GamepadSystem> {
    (!headless && !config.background)
        .then(|| GamepadSystem::try_new(GamepadAssignMode::OnButtonPress))
        .flatten()
}

pub struct Engine3D {
    window: Arc<Window>,
    pub(crate) renderer: Renderer3D,
    pub(crate) assets: AssetPipeline,
    pub(crate) audio: AudioSystem,
    input: InputState,
    time: TimeState,
    window_width: u32,
    window_height: u32,
    render_resolution: Option<(u32, u32)>,
    mouse_captured: bool,
    max_fps: std::cell::Cell<Option<u32>>,
    keep_gamepads: std::cell::Cell<bool>,
    /// Asked for in this picture: the player, or `None` for whichever pad was used last.
    rumbles: std::cell::RefCell<Vec<(Option<usize>, crate::input::Rumble)>>,
    hot_reload_enabled: bool,
    /// When the files were last checked for changes.
    reload_check: ReloadCheck,
    debug_ui: DebugUiState,
    actions: ActionMap,
    /// `None` without a window to play in, or where gamepads can't be read.
    gamepads: Option<GamepadSystem>,
    rng: RefCell<Rng>,
}

impl Engine3D {
    pub fn set_fullscreen(&self, enabled: bool) {
        let mode = enabled.then_some(winit::window::Fullscreen::Borderless(None));
        self.window.set_fullscreen(mode);
    }

    pub fn set_max_fps(&self, max_fps: Option<u32>) {
        self.max_fps.set(max_fps);
    }

    pub fn is_fullscreen(&self) -> bool {
        self.window.fullscreen().is_some()
    }

    pub fn input(&self) -> &InputState {
        &self.input
    }
    /// The pad being played on. It reads as untouched while the window is in
    /// the background, so a game left open doesn't follow another one's pad.
    pub fn gamepad(&self) -> &crate::input::GamepadState {
        static UNTOUCHED: crate::input::GamepadState = crate::input::GamepadState::DEFAULT;
        self.gamepads
            .as_ref()
            .filter(|_| self.window.has_focus())
            .map_or(&UNTOUCHED, |pads| pads.player(pads.primary_index()))
    }

    /// One player's own pad, for players who share the game. They are numbered
    /// from 0 in the order they were first used; see [`Self::keep_gamepads`].
    pub fn gamepad_of(&self, player: usize) -> &crate::input::GamepadState {
        static UNTOUCHED: crate::input::GamepadState = crate::input::GamepadState::DEFAULT;
        self.gamepads
            .as_ref()
            .filter(|_| self.window.has_focus())
            .map_or(&UNTOUCHED, |pads| pads.player_or_default(player))
    }

    /// Also true while the window is in the background.
    pub fn has_gamepad(&self, player: usize) -> bool {
        self.gamepads.as_ref().is_some_and(|pads| pads.player_or_default(player).is_connected())
    }

    /// While on, every pad keeps its number. Otherwise the one used last is the
    /// first, which suits a single player who changes pads.
    pub fn keep_gamepads(&self, keep: bool) {
        self.keep_gamepads.set(keep);
    }

    /// Shakes a player's own pad, or the one used last for `None`. It does
    /// nothing without a pad, and while the window is in the background.
    pub fn rumble(&self, player: Option<usize>, rumble: crate::input::Rumble) {
        if self.gamepads.is_some() && self.window.has_focus() {
            self.rumbles.borrow_mut().push((player, rumble));
        }
    }

    pub fn time(&self) -> &TimeState {
        &self.time
    }
    pub fn dt(&self) -> f32 {
        self.time.dt()
    }
    pub fn window_size(&self) -> (u32, u32) {
        (self.window_width, self.window_height)
    }

    pub fn half_size(&self) -> (f32, f32) {
        let (w, h) = self.game_size();
        (w as f32 / 2.0, h as f32 / 2.0)
    }

    pub fn game_size(&self) -> (u32, u32) {
        self.render_resolution
            .unwrap_or((self.window_width, self.window_height))
    }

    pub fn mouse_screen_pos(&self) -> glam::Vec2 {
        let (x, y) = self.input.mouse_position();
        glam::Vec2::new(x, y)
    }

    pub fn set_scale_mode(&self, mode: ScaleMode) {
        self.renderer.set_scale_mode(mode);
    }

    pub fn is_mouse_captured(&self) -> bool {
        self.mouse_captured
    }

    pub fn debug_overlay_visible(&self) -> bool {
        self.debug_ui.overlay_visible()
    }

    pub fn set_debug_overlay_visible(&mut self, visible: bool) {
        self.debug_ui.set_overlay_visible(visible);
    }

    pub fn toggle_debug_overlay(&mut self) {
        self.debug_ui.toggle_overlay();
    }

    pub fn debug_console_open(&self) -> bool {
        self.debug_ui.console_open()
    }

    pub fn set_debug_console_open(&mut self, open: bool) {
        self.debug_ui.set_console_open(open);
    }

    pub fn toggle_debug_console(&mut self) {
        self.debug_ui.toggle_console();
    }

    pub fn actions(&self) -> &ActionMap {
        &self.actions
    }

    pub fn actions_mut(&mut self) -> &mut ActionMap {
        &mut self.actions
    }

    pub fn rng(&self) -> std::cell::RefMut<'_, Rng> {
        self.rng.borrow_mut()
    }

    pub fn action_down(&self, action: &str) -> bool {
        self.actions.is_down(action, &self.input, self.gamepad())
    }

    pub fn action_pressed(&self, action: &str) -> bool {
        self.actions
            .is_pressed(action, &self.input, self.gamepad())
    }

    pub fn action_released(&self, action: &str) -> bool {
        self.actions
            .is_released(action, &self.input, self.gamepad())
    }

    pub fn axis(&self, name: &str) -> f32 {
        self.actions.axis(name, &self.input, self.gamepad())
    }

    pub fn debug_logs(&self, limit: usize) -> Vec<crate::debug::DebugLogEntry> {
        crate::debug::recent_logs(limit)
    }

    pub fn debug_log_count(&self) -> usize {
        crate::debug::log_count()
    }

    pub fn debug_log_capacity(&self) -> usize {
        crate::debug::log_capacity()
    }

    pub fn set_debug_log_capacity(&self, capacity: usize) {
        crate::debug::set_log_capacity(capacity);
    }

    pub fn clear_debug_logs(&self) {
        crate::debug::clear_logs();
    }

    pub fn log_trace(&self, target: &str, message: impl AsRef<str>) {
        crate::debug::log_message(DebugLogLevel::Trace, target, message.as_ref());
    }

    pub fn log_debug(&self, target: &str, message: impl AsRef<str>) {
        crate::debug::log_message(DebugLogLevel::Debug, target, message.as_ref());
    }

    pub fn log_info(&self, target: &str, message: impl AsRef<str>) {
        crate::debug::log_message(DebugLogLevel::Info, target, message.as_ref());
    }

    pub fn log_warn(&self, target: &str, message: impl AsRef<str>) {
        crate::debug::log_message(DebugLogLevel::Warn, target, message.as_ref());
    }

    pub fn log_error(&self, target: &str, message: impl AsRef<str>) {
        crate::debug::log_message(DebugLogLevel::Error, target, message.as_ref());
    }

    pub fn asset_root(&self) -> &Path {
        self.assets.root()
    }

    pub fn set_asset_root<P: Into<PathBuf>>(&mut self, root: P) {
        self.assets.set_root(root);
    }

    pub fn create_texture(&mut self, width: u32, height: u32, pixels: &[u8]) -> TextureId {
        self.renderer.create_texture(width, height, pixels)
    }

    /// A picture file that is built into the game.
    pub fn add_picture(&mut self, bytes: &[u8]) -> Result<TextureId, String> {
        let picture = image::load_from_memory(bytes).map_err(|e| e.to_string())?.to_rgba8();
        Ok(self.create_texture(picture.width(), picture.height(), &picture))
    }

    pub fn font_atlas(&self) -> &text::FontAtlas {
        self.font(text::FontId::DEFAULT)
    }

    pub fn load_font<P: AsRef<Path>>(&mut self, path: P) -> Result<text::FontId, AssetError> {
        self.assets
            .load_font(path, |font_bytes| self.renderer.load_font(font_bytes))
            .map(|font| font.id)
    }

    /// Load a pixel face (`text::FontRaster::Pixel`): rasterised on its own
    /// `native_px` grid and drawn nearest-neighbour, so its pixels stay solid
    /// blocks instead of being resampled from a large outline raster.
    pub fn load_pixel_font<P: AsRef<Path>>(
        &mut self,
        path: P,
        native_px: f32,
    ) -> Result<text::FontId, AssetError> {
        self.assets
            .load_font(path, |font_bytes| {
                self.renderer
                    .load_font_with(font_bytes, text::FontRaster::Pixel { native_px })
            })
            .map(|font| font.id)
    }

    pub fn font(&self, id: text::FontId) -> &text::FontAtlas {
        &self.renderer.fonts[id.0]
    }

    pub fn load_bytes<P: AsRef<Path>>(&mut self, path: P) -> Result<Arc<[u8]>, AssetError> {
        self.assets.load_bytes(path)
    }

    pub fn load_text<P: AsRef<Path>>(&mut self, path: P) -> Result<Arc<str>, AssetError> {
        self.assets.load_text(path)
    }

    pub fn load_texture<P: AsRef<Path>>(&mut self, path: P) -> Result<TextureAsset, AssetError> {
        self.assets.load_texture(path, |width, height, pixels| {
            self.renderer.create_texture(width, height, pixels)
        })
    }

    pub fn load_resource<T: DeserializeOwned>(
        &mut self,
        path: impl AsRef<Path>,
    ) -> Result<T, AssetError> {
        let text = self.assets.load_text(&path)?;
        let resolved = self.assets.resolve_path(path.as_ref());
        serde_json::from_str(&text).map_err(|source| AssetError::Json {
            path: resolved,
            source,
        })
    }

    pub fn load_resource_list<T: DeserializeOwned>(
        &mut self,
        path: impl AsRef<Path>,
    ) -> Result<Vec<T>, AssetError> {
        let text = self.assets.load_text(&path)?;
        let resolved = self.assets.resolve_path(path.as_ref());
        serde_json::from_str(&text).map_err(|source| AssetError::Json {
            path: resolved,
            source,
        })
    }

    fn load_asset_pack_from_manifest_path(
        &mut self,
        manifest_path: &Path,
    ) -> Result<(AssetPack, Vec<PathBuf>), AssetError> {
        let manifest = self.assets.load_manifest(manifest_path)?;
        let mut pack = AssetPack::default();
        let mut deps = Vec::new();

        for (alias, rel_path) in manifest.bytes {
            let resolved = self.assets.resolve_path(Path::new(&rel_path));
            deps.push(resolved);
            pack.insert_bytes(alias, self.assets.load_bytes(rel_path)?);
        }
        for (alias, rel_path) in manifest.text {
            let resolved = self.assets.resolve_path(Path::new(&rel_path));
            deps.push(resolved);
            pack.insert_text(alias, self.assets.load_text(rel_path)?);
        }
        for (alias, rel_path) in manifest.fonts {
            let resolved = self.assets.resolve_path(Path::new(&rel_path));
            deps.push(resolved);
            pack.insert_font(
                alias,
                self.assets
                    .load_font(rel_path, |font_bytes| self.renderer.load_font(font_bytes))?,
            );
        }
        for (alias, rel_path) in manifest.audio {
            let resolved = self.assets.resolve_path(Path::new(&rel_path));
            deps.push(resolved);
            pack.insert_audio(alias, self.load_audio(rel_path)?);
        }
        for (alias, rel_path) in manifest.meshes {
            let resolved = self.assets.resolve_path(Path::new(&rel_path));
            deps.push(resolved);
            pack.insert_mesh(alias, self.load_mesh(rel_path)?);
        }
        if !manifest.textures.is_empty() || !manifest.sprite_sheets.is_empty() {
            return Err(AssetError::manifest_message(
                self.assets.root(),
                "3D Engine manifest currently supports meshes, audio, text, and bytes only",
            ));
        }

        Ok((pack, deps))
    }

    pub fn load_asset_bundle<P: AsRef<Path>>(
        &mut self,
        path: P,
    ) -> Result<AssetBundle, AssetError> {
        let manifest_path = self.assets.resolve_path(path.as_ref());
        let (pack, deps) = self.load_asset_pack_from_manifest_path(&manifest_path)?;
        let deps = normalize_asset_bundle_dependencies(deps);
        self.assets
            .record_manifest_deps(manifest_path.clone(), deps.clone());
        self.assets.retain_bundle(&manifest_path, &deps);
        Ok(AssetBundle::new(manifest_path, deps, pack))
    }

    pub fn reload_asset_bundle(&mut self, bundle: &mut AssetBundle) -> Result<(), AssetError> {
        let manifest_path = bundle.manifest_path().to_path_buf();
        let old_deps = bundle.dependencies().to_vec();
        let (pack, deps) = self.load_asset_pack_from_manifest_path(&manifest_path)?;
        let deps = normalize_asset_bundle_dependencies(deps);
        self.assets
            .record_manifest_deps(manifest_path.clone(), deps.clone());
        let released = self
            .assets
            .sync_retained_bundle(&manifest_path, &old_deps, &deps);
        evict_released_asset_paths(&mut self.assets, &mut self.audio, released);
        *bundle = AssetBundle::new(manifest_path, deps, pack);
        Ok(())
    }

    pub fn unload_asset_bundle(&mut self, bundle: &AssetBundle) {
        let released = self
            .assets
            .release_bundle(bundle.manifest_path(), bundle.dependencies());
        evict_released_asset_paths(&mut self.assets, &mut self.audio, released);
    }

    pub fn load_asset_manifest<P: AsRef<Path>>(
        &mut self,
        path: P,
    ) -> Result<AssetPack, AssetError> {
        let manifest_path = self.assets.resolve_path(path.as_ref());
        let (pack, deps) = self.load_asset_pack_from_manifest_path(&manifest_path)?;
        self.assets
            .record_manifest_deps(manifest_path, normalize_asset_bundle_dependencies(deps));
        Ok(pack)
    }

    pub fn load_obj_mesh<P: AsRef<Path>>(&mut self, path: P) -> Result<MeshAsset, AssetError> {
        self.assets.load_obj_mesh(path, |vertices, indices| {
            self.renderer.create_mesh(vertices, indices)
        })
    }

    pub fn load_gltf_mesh<P: AsRef<Path>>(&mut self, path: P) -> Result<MeshAsset, AssetError> {
        self.assets.load_gltf_mesh(path, |vertices, indices| {
            self.renderer.create_mesh(vertices, indices)
        })
    }

    pub fn load_mesh<P: AsRef<Path>>(&mut self, path: P) -> Result<MeshAsset, AssetError> {
        self.assets.load_mesh(path, |vertices, indices| {
            self.renderer.create_mesh(vertices, indices)
        })
    }

    /// A font that is built into the game.
    pub fn add_font(&mut self, bytes: &[u8]) -> text::FontId {
        self.renderer.load_font(bytes)
    }

    pub fn add_audio(&mut self, name: &str, bytes: &[u8]) -> AudioClip {
        self.audio
            .register_clip(PathBuf::from(name), Arc::from(bytes))
    }

    pub fn load_audio<P: AsRef<Path>>(&mut self, path: P) -> Result<AudioClip, AssetError> {
        let resolved = self.assets.resolve_path(path.as_ref());
        let bytes = self.assets.load_bytes(path)?;
        Ok(self.audio.register_clip(resolved, bytes))
    }

    pub fn white_texture(&self) -> TextureId {
        self.renderer.white_texture
    }

    pub fn play_sound(&self, clip: &AudioClip) -> Result<(), AssetError> {
        self.audio.play(clip)
    }

    pub fn play_sound_on_bus(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        volume: f32,
    ) -> Result<(), AssetError> {
        self.audio.play_on_bus(bus, clip, volume)
    }

    /// Play `clip` once on `bus` at `speed` times its rate (and pitch). See
    /// `AudioSystem::play_on_bus_at_speed`.
    pub fn play_sound_on_bus_at_speed(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        volume: f32,
        speed: f32,
    ) -> Result<(), AssetError> {
        self.audio.play_on_bus_at_speed(bus, clip, volume, speed)
    }

    pub fn play_sound_placed(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        sound: &PlacedSound,
    ) -> Result<(), AssetError> {
        self.audio.play_placed(bus, clip, sound)
    }

    /// Loop `clip` on `bus` until stopped, fading in over `fade_in` seconds.
    /// For beds: engines, crowds, rain. See `AudioSystem::play_loop_on_bus`.
    pub fn play_loop_on_bus(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        volume: f32,
        fade_in: f32,
    ) -> Result<LoopId, AssetError> {
        self.audio.play_loop_on_bus(bus, clip, volume, fade_in)
    }

    pub fn play_loop_placed(
        &self,
        bus: AudioBus,
        clip: &AudioClip,
        sound: &PlacedSound,
    ) -> Result<LoopId, AssetError> {
        self.audio.play_loop_placed(bus, clip, sound)
    }

    pub fn move_loop(&self, id: LoopId, sound: &PlacedSound) {
        self.audio.move_loop(id, sound);
    }

    pub fn set_loop_volume(&self, id: LoopId, volume: f32, duration: f32, easing: Easing) {
        self.audio.set_loop_volume(id, volume, duration, easing);
    }

    pub fn stop_loop(&self, id: LoopId, fade_out: f32, easing: Easing) {
        self.audio.stop_loop(id, fade_out, easing);
    }

    pub fn loop_playing(&self, id: LoopId) -> bool {
        self.audio.loop_playing(id)
    }

    pub fn play_music(&self, clip: &AudioClip) -> Result<(), AssetError> {
        self.audio.play_music(clip)
    }

    pub fn play_music_with_volume(&self, clip: &AudioClip, volume: f32) -> Result<(), AssetError> {
        self.audio.play_music_with_volume(clip, volume)
    }

    pub fn stop_music(&self) {
        self.audio.stop_music();
    }

    pub fn pause_music(&self) {
        self.audio.pause_music();
    }

    pub fn resume_music(&self) {
        self.audio.resume_music();
    }

    pub fn stop_audio_bus(&self, bus: AudioBus) {
        self.audio.stop_bus(bus);
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.audio.set_master_volume(volume);
    }

    pub fn set_audio_bus_volume(&self, bus: AudioBus, volume: f32) {
        self.audio.set_bus_volume(bus, volume);
    }

    pub fn audio_bus_volume(&self, bus: AudioBus) -> f32 {
        self.audio.bus_volume(bus)
    }

    pub fn fade_in_music(
        &self,
        clip: &AudioClip,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        self.audio.fade_in_music(clip, duration, easing)
    }

    pub fn fade_in_music_with_volume(
        &self,
        clip: &AudioClip,
        volume: f32,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        self.audio
            .fade_in_music_with_volume(clip, volume, duration, easing)
    }

    pub fn fade_out_music(&self, duration: f32, easing: Easing) {
        self.audio.fade_out_music(duration, easing);
    }

    pub fn crossfade_music(
        &self,
        clip: &AudioClip,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        self.audio.crossfade_music(clip, duration, easing)
    }

    pub fn crossfade_music_with_volume(
        &self,
        clip: &AudioClip,
        volume: f32,
        duration: f32,
        easing: Easing,
    ) -> Result<(), AssetError> {
        self.audio
            .crossfade_music_with_volume(clip, volume, duration, easing)
    }

    pub fn fade_bus_volume(&self, bus: AudioBus, target: f32, duration: f32, easing: Easing) {
        self.audio.fade_bus_volume(bus, target, duration, easing);
    }

    pub fn fade_master_volume(&self, target: f32, duration: f32, easing: Easing) {
        self.audio.fade_master_volume(target, duration, easing);
    }

    pub fn is_audio_fading(&self) -> bool {
        self.audio.is_fading()
    }

    pub fn reload_assets_if_changed(&mut self) {
        if !self.hot_reload_enabled || !self.reload_check.due() {
            return;
        }

        for result in self
            .assets
            .reload_changed_textures(|id, width, height, pixels| {
                self.renderer.replace_texture(id, width, height, pixels)
            })
        {
            match result {
                Ok(path) => log::info!("Reloaded texture {}", path.display()),
                Err(error) => log::warn!("Texture reload failed: {error}"),
            }
        }

        for result in self.assets.reload_changed_meshes(|id, vertices, indices| {
            self.renderer.replace_mesh(id, vertices, indices)
        }) {
            match result {
                Ok(path) => log::info!("Reloaded mesh {}", path.display()),
                Err(error) => log::warn!("Mesh reload failed: {error}"),
            }
        }

        for path in self.assets.invalidate_changed_manifests() {
            log::info!("Invalidated asset manifest {}", path.display());
        }

        for result in self.audio.reload_changed() {
            match result {
                Ok(path) => log::info!("Reloaded audio {}", path.display()),
                Err(error) => log::warn!("Audio reload failed: {error}"),
            }
        }
    }

    pub fn validate_manifest<P: AsRef<Path>>(&self, path: P) -> Vec<AssetError> {
        let path = path.as_ref();
        let mut errors = self.assets.validate_manifest(path);
        if let Ok(manifest) = self.assets.peek_manifest(path) {
            if !manifest.textures.is_empty() || !manifest.sprite_sheets.is_empty() {
                errors.push(AssetError::manifest_message(
                    &self.assets.resolve_path(path),
                    "3D Engine manifest does not support textures or sprite_sheets",
                ));
            }
        }
        errors
    }

    pub fn loaded_asset_summary(&self) -> crate::assets::AssetSummary {
        self.assets.loaded_asset_summary()
    }

    pub fn manifest_dependencies<P: AsRef<Path>>(&self, path: P) -> Option<Vec<PathBuf>> {
        self.assets
            .manifest_dependencies(path)
            .map(|deps| deps.to_vec())
    }

    pub fn unload_mesh<P: AsRef<Path>>(&mut self, path: P) {
        self.assets.unload_mesh(path);
    }

    pub fn unload_texture<P: AsRef<Path>>(&mut self, path: P) {
        self.assets.unload_texture(path);
    }

    pub fn unload_data<P: AsRef<Path>>(&mut self, path: P) {
        self.assets.unload_data(path);
    }

    pub fn create_mesh(&mut self, vertices: Vec<Vertex3D>, indices: Vec<u32>) -> MeshId {
        self.renderer.create_mesh(vertices, indices)
    }
}

pub trait Game3D: 'static + Sized {
    fn new(engine: &mut Engine3D) -> Self;
    fn update(&mut self, engine: &Engine3D, frame: &mut Frame3D);
    fn fixed_update(&mut self, _engine: &Engine3D) {}
    fn render(&mut self, _engine: &Engine3D, _frame: &mut Frame3D) {}
    fn should_exit(&self) -> bool {
        false
    }
}

pub fn run3d<G: Game3D>(config: EngineConfig) -> Result<(), Box<dyn std::error::Error>> {
    debug::init_logging();
    debug::set_log_capacity(config.debug_log_capacity);

    let headless = config.headless;
    let headless_capture_path = config.headless_capture_path.clone();
    let show_fps = config.show_fps;
    let fixed_dt = config.fixed_dt;
    assert!(
        config.render_width.is_some() == config.render_height.is_some(),
        "render_width and render_height must both be set or both be None"
    );
    let render_res = config
        .render_width
        .and_then(|w| config.render_height.map(|h| (w, h)));
    if let Some((rw, rh)) = render_res {
        assert!(
            rw >= 1 && rh >= 1,
            "render_width and render_height must both be >= 1"
        );
    }
    let scale_mode = config.scale_mode;

    let event_loop = EventLoop::new()?;
    let window = Arc::new(
        WindowBuilder::new()
            .with_title(&config.title)
            .with_inner_size(LogicalSize::new(config.width, config.height))
            .with_visible(!headless)
            .with_active(!config.background)
            .build(&event_loop)?,
    );
    window.set_ime_allowed(true);
    let initial_size = window.inner_size();
    let (window_width, window_height) = logical_size_from_physical(
        initial_size.width,
        initial_size.height,
        window.scale_factor(),
    );

    let present_mode = if config.vsync {
        wgpu::PresentMode::AutoVsync
    } else {
        wgpu::PresentMode::AutoNoVsync
    };
    let renderer = pollster::block_on(Renderer3D::new(
        window.clone(),
        present_mode,
        config.prefer_dx12,
    ))?;

    if config.fullscreen && !headless {
        window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
    }
    let film_path = film::wanted().filter(|_| headless);
    let mut limiter = FrameLimiter::new(config.max_fps);
    let gpu_lost = std::rc::Rc::new(std::cell::Cell::new(false));
    let gpu_lost_in_loop = gpu_lost.clone();
    let mut renderer = renderer;
    let mut recovery = Recovery::new(&mut renderer);

    let mut engine = Engine3D {
        window: window.clone(),
        renderer,
        assets: AssetPipeline::default(),
        audio: match film_path {
            Some(_) => AudioSystem::recording(),
            None => AudioSystem::new(headless),
        },
        input: InputState::new(),
        time: TimeState::new(),
        window_width,
        window_height,
        render_resolution: render_res,
        mouse_captured: false,
        max_fps: std::cell::Cell::new(config.max_fps),
        keep_gamepads: std::cell::Cell::new(false),
        rumbles: Default::default(),
        hot_reload_enabled: config.hot_reload,
        reload_check: ReloadCheck::default(),
        debug_ui: DebugUiState::new(config.show_debug_overlay).with_hotkeys(config.debug_hotkeys),
        actions: ActionMap::new(),
        gamepads: gamepads_3d(&config, headless),
        rng: RefCell::new(Rng::from_time()),
    };
    engine.time.set_fixed_dt(fixed_dt);
    // Headless runs (captures, smoke tests, CI) advance time by a fixed step so
    // output is reproducible frame-for-frame instead of depending on wall clock.
    engine.time.set_deterministic(headless);
    if let Some((rw, rh)) = render_res {
        engine.renderer.init_offscreen(rw, rh, scale_mode);
    }

    let mut game = G::new(&mut engine);

    if headless {
        let mut film = match film_path {
            Some(path) => Some(film::Film::new(path, engine.time.fixed_dt())?),
            None => None,
        };
        let mut play_script = PlayScript::from_env();
        // A 3D game's screens keep no record of where their nodes were drawn,
        // so `@node` targets find nothing here.
        let nodes = Frame::new();
        loop {
            engine.time.tick();
            engine.reload_assets_if_changed();
            engine.audio.update(engine.time.dt());
            while engine.time.consume_fixed_step() {
                game.fixed_update(&engine);
            }
            let shot = play_script
                .as_mut()
                .and_then(|script| script.step(&mut engine.input, &nodes));
            engine.renderer.count_down();
            if engine.renderer.device_lost() {
                engine.renderer.rebuild()?;
                log::warn!("GPU back");
            }
            let mut headless_frame = Frame3D::new(engine.game_size(), &engine.renderer.fonts[..]);
            headless_frame.set_pixel_grid(engine.renderer.canvas_pixel_grid(engine.game_size()));
            game.update(&engine, &mut headless_frame);
            let last = game.should_exit() || play_script.as_ref().is_some_and(PlayScript::finished);
            let pictures = [shot.as_ref(), headless_capture_path.as_ref().filter(|_| last)];
            if film.is_some() || pictures.iter().any(Option::is_some) {
                game.render(&engine, &mut headless_frame);
                let captured = engine
                    .renderer
                    .capture_frame_rgba(&mut headless_frame)
                    .map_err(|error| format!("failed to capture headless frame: {error}"))?;
                let (width, height) = (captured.width, captured.height);
                for path in pictures.into_iter().flatten() {
                    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                        std::fs::create_dir_all(parent)?;
                    }
                    image::save_buffer(path, &captured.rgba8, width, height, image::ColorType::Rgba8)?;
                }
                if let Some(film) = &mut film {
                    film.add_picture(&captured.rgba8, width, height)?;
                    film.add_sound(&engine.audio.record(film.samples_due()))?;
                }
            }
            if last {
                if let Some(film) = film.take() {
                    film.finish()?;
                }
                return Ok(());
            }
            engine.input.end_frame();
        }
    }

    if !config.background {
        let _ = window
            .set_cursor_grab(CursorGrabMode::Confined)
            .or_else(|_| window.set_cursor_grab(CursorGrabMode::Locked));
        window.set_cursor_visible(false);
        engine.mouse_captured = true;
    }

    event_loop.run(move |event, target| {
        target.set_control_flow(winit::event_loop::ControlFlow::Poll);
        match event {
            Event::DeviceEvent {
                event: DeviceEvent::MouseMotion { delta: (dx, dy) },
                ..
            } => {
                if engine.mouse_captured {
                    engine.input.handle_mouse_motion(dx, dy);
                }
            }

            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => target.exit(),

                WindowEvent::Focused(focused) => {
                    if focused {
                        let _ = window
                            .set_cursor_grab(CursorGrabMode::Confined)
                            .or_else(|_| window.set_cursor_grab(CursorGrabMode::Locked));
                        window.set_cursor_visible(false);
                        engine.mouse_captured = true;
                    } else {
                        let _ = window.set_cursor_grab(CursorGrabMode::None);
                        window.set_cursor_visible(true);
                        engine.mouse_captured = false;
                    }
                }

                WindowEvent::Resized(new_size) => {
                    (engine.window_width, engine.window_height) = logical_size_from_physical(
                        new_size.width,
                        new_size.height,
                        window.scale_factor(),
                    );
                    engine.renderer.resize(new_size.width, new_size.height);
                }

                WindowEvent::KeyboardInput { event, .. } => {
                    match route_debug_keyboard_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        &event,
                        if config.escape_quits {
                            DebugEscapeHandling::ExitOrReleaseMouseCapture {
                                mouse_captured: engine.mouse_captured,
                            }
                        } else {
                            DebugEscapeHandling::None
                        },
                    ) {
                        Debug3DKeyboardOutcome::None => {}
                        Debug3DKeyboardOutcome::ReleaseMouseCapture => {
                            let _ = window.set_cursor_grab(CursorGrabMode::None);
                            window.set_cursor_visible(true);
                            engine.mouse_captured = false;
                        }
                        Debug3DKeyboardOutcome::Exit => target.exit(),
                    }
                }

                WindowEvent::Ime(event) => {
                    route_debug_ime_event(&mut engine.input, &mut engine.debug_ui, event);
                }

                WindowEvent::MouseInput { button, state, .. } => {
                    let idx = match button {
                        MouseButton::Left => 0,
                        MouseButton::Right => 1,
                        MouseButton::Middle => 2,
                        MouseButton::Back => 3,
                        MouseButton::Forward => 4,
                        _ => return,
                    };
                    let window_size = engine.window_size();

                    if route_debug_mouse_button_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        window_size,
                        idx,
                        state,
                    ) {
                        return;
                    }

                    if !engine.mouse_captured && state == winit::event::ElementState::Pressed {
                        let _ = window
                            .set_cursor_grab(CursorGrabMode::Confined)
                            .or_else(|_| window.set_cursor_grab(CursorGrabMode::Locked));
                        window.set_cursor_visible(false);
                        engine.mouse_captured = true;
                    }
                }

                WindowEvent::MouseWheel { delta, .. } => {
                    let (dx, dy) = match delta {
                        MouseScrollDelta::LineDelta(x, y) => (x, y),
                        MouseScrollDelta::PixelDelta(pos) => {
                            let scale = window.scale_factor().max(f64::EPSILON) as f32;
                            (pos.x as f32 / scale / 40.0, pos.y as f32 / scale / 40.0)
                        }
                    };
                    let window_size = engine.window_size();
                    route_debug_scroll_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        window_size,
                        dx,
                        dy,
                    );
                }

                WindowEvent::CursorMoved { position, .. } => {
                    let (x, y) = logical_point_from_physical(
                        position.x,
                        position.y,
                        engine.window_width,
                        engine.window_height,
                        window.scale_factor(),
                    );
                    engine.input.handle_cursor_moved(x, y);
                }

                WindowEvent::RedrawRequested => {
                    engine.time.tick();
                    engine.reload_assets_if_changed();
                    engine.audio.update(engine.time.dt());
                    if let Some(pads) = &mut engine.gamepads {
                        pads.keep_slots = engine.keep_gamepads.get();
                        pads.update();
                        for (player, rumble) in engine.rumbles.take() {
                            pads.rumble(player.unwrap_or_else(|| pads.primary_index()), rumble);
                        }
                    }
                    drain_debug_commands_3d(&mut engine);

                    while engine.time.consume_fixed_step() {
                        game.fixed_update(&engine);
                    }
                    let mut frame = Frame3D::new(engine.game_size(), &engine.renderer.fonts[..]);
                    frame.set_pixel_grid(engine.renderer.canvas_pixel_grid(engine.game_size()));
                    game.update(&engine, &mut frame);

                    if game.should_exit() {
                        target.exit();
                        return;
                    }

                    game.render(&engine, &mut frame);

                    push_builtin_3d_overlays(&mut frame, &engine, show_fps);
                    engine.renderer.render_frame(&mut frame);
                    if !recovery.keep_drawing(&mut engine.renderer) {
                        gpu_lost_in_loop.set(true);
                        target.exit();
                        return;
                    }

                    engine.input.end_frame();
                }

                _ => {}
            },

            Event::AboutToWait => {
                limiter.interval = FrameLimiter::interval(engine.max_fps.get());
                request_next_frame(&window, &mut limiter);
            }

            _ => {}
        }
    })?;

    if gpu_lost.get() {
        return Err(GPU_LOST.into());
    }
    Ok(())
}

pub fn run3d_with_scenes<F>(config: EngineConfig, init: F) -> Result<(), Box<dyn std::error::Error>>
where
    F: FnOnce(&mut Engine3D, &mut Globals) -> Box<dyn Scene3D>,
{
    debug::init_logging();
    debug::set_log_capacity(config.debug_log_capacity);

    let headless = config.headless;
    let show_fps = config.show_fps;
    let fixed_dt = config.fixed_dt;
    assert!(
        config.render_width.is_some() == config.render_height.is_some(),
        "render_width and render_height must both be set or both be None"
    );
    let render_res = config
        .render_width
        .and_then(|w| config.render_height.map(|h| (w, h)));
    if let Some((rw, rh)) = render_res {
        assert!(
            rw >= 1 && rh >= 1,
            "render_width and render_height must both be >= 1"
        );
    }
    let scale_mode = config.scale_mode;

    let event_loop = EventLoop::new()?;
    let window = Arc::new(
        WindowBuilder::new()
            .with_title(&config.title)
            .with_inner_size(LogicalSize::new(config.width, config.height))
            .with_visible(!headless)
            .with_active(!config.background)
            .build(&event_loop)?,
    );
    window.set_ime_allowed(true);
    let initial_size = window.inner_size();
    let (window_width, window_height) = logical_size_from_physical(
        initial_size.width,
        initial_size.height,
        window.scale_factor(),
    );

    let present_mode = if config.vsync {
        wgpu::PresentMode::AutoVsync
    } else {
        wgpu::PresentMode::AutoNoVsync
    };
    let renderer = pollster::block_on(Renderer3D::new(
        window.clone(),
        present_mode,
        config.prefer_dx12,
    ))?;

    if config.fullscreen && !headless {
        window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
    }
    let mut limiter = FrameLimiter::new(config.max_fps);
    let gpu_lost = std::rc::Rc::new(std::cell::Cell::new(false));
    let gpu_lost_in_loop = gpu_lost.clone();
    let mut renderer = renderer;
    let mut recovery = Recovery::new(&mut renderer);

    let mut engine = Engine3D {
        window: window.clone(),
        renderer,
        assets: AssetPipeline::default(),
        audio: AudioSystem::new(config.headless),
        input: InputState::new(),
        time: TimeState::new(),
        window_width,
        window_height,
        render_resolution: render_res,
        mouse_captured: false,
        max_fps: std::cell::Cell::new(config.max_fps),
        keep_gamepads: std::cell::Cell::new(false),
        rumbles: Default::default(),
        hot_reload_enabled: config.hot_reload,
        reload_check: ReloadCheck::default(),
        debug_ui: DebugUiState::new(config.show_debug_overlay).with_hotkeys(config.debug_hotkeys),
        actions: ActionMap::new(),
        gamepads: gamepads_3d(&config, headless),
        rng: RefCell::new(Rng::from_time()),
    };
    engine.time.set_fixed_dt(fixed_dt);
    // Headless runs (captures, smoke tests, CI) advance time by a fixed step so
    // output is reproducible frame-for-frame instead of depending on wall clock.
    engine.time.set_deterministic(headless);
    if let Some((rw, rh)) = render_res {
        engine.renderer.init_offscreen(rw, rh, scale_mode);
    }

    let mut globals = Globals::new();
    let mut stack: Vec<Box<dyn Scene3D>> = Vec::new();

    let mut initial = init(&mut engine, &mut globals);
    initial.on_enter(&mut engine, &mut globals);
    stack.push(initial);

    if headless {
        loop {
            engine.time.tick();
            engine.reload_assets_if_changed();
            engine.audio.update(engine.time.dt());

            while engine.time.consume_fixed_step() {
                if let Some(scene) = stack.last_mut() {
                    scene.fixed_update(&engine, &mut globals);
                }
            }

            let mut headless_frame = Frame3D::new(engine.game_size(), &engine.renderer.fonts[..]);
            headless_frame.set_pixel_grid(engine.renderer.canvas_pixel_grid(engine.game_size()));
            let op = if let Some(scene) = stack.last_mut() {
                scene.update(&engine, &mut globals, &mut headless_frame)
            } else {
                return Ok(());
            };

            apply_scene_op_3d(&mut stack, op, &mut engine, &mut globals);

            if stack.is_empty() {
                return Ok(());
            }

            engine.input.end_frame();
        }
    }

    if !config.background {
        let _ = window
            .set_cursor_grab(CursorGrabMode::Confined)
            .or_else(|_| window.set_cursor_grab(CursorGrabMode::Locked));
        window.set_cursor_visible(false);
        engine.mouse_captured = true;
    }

    event_loop.run(move |event, target| {
        target.set_control_flow(winit::event_loop::ControlFlow::Poll);
        match event {
            Event::DeviceEvent {
                event: DeviceEvent::MouseMotion { delta: (dx, dy) },
                ..
            } => {
                if engine.mouse_captured {
                    engine.input.handle_mouse_motion(dx, dy);
                }
            }

            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => target.exit(),

                WindowEvent::Focused(focused) => {
                    if focused {
                        let _ = window
                            .set_cursor_grab(CursorGrabMode::Confined)
                            .or_else(|_| window.set_cursor_grab(CursorGrabMode::Locked));
                        window.set_cursor_visible(false);
                        engine.mouse_captured = true;
                    } else {
                        let _ = window.set_cursor_grab(CursorGrabMode::None);
                        window.set_cursor_visible(true);
                        engine.mouse_captured = false;
                    }
                }

                WindowEvent::Resized(new_size) => {
                    (engine.window_width, engine.window_height) = logical_size_from_physical(
                        new_size.width,
                        new_size.height,
                        window.scale_factor(),
                    );
                    engine.renderer.resize(new_size.width, new_size.height);
                }

                WindowEvent::KeyboardInput { event, .. } => {
                    match route_debug_keyboard_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        &event,
                        if config.escape_quits {
                            DebugEscapeHandling::ExitOrReleaseMouseCapture {
                                mouse_captured: engine.mouse_captured,
                            }
                        } else {
                            DebugEscapeHandling::None
                        },
                    ) {
                        Debug3DKeyboardOutcome::None => {}
                        Debug3DKeyboardOutcome::ReleaseMouseCapture => {
                            let _ = window.set_cursor_grab(CursorGrabMode::None);
                            window.set_cursor_visible(true);
                            engine.mouse_captured = false;
                        }
                        Debug3DKeyboardOutcome::Exit => target.exit(),
                    }
                }

                WindowEvent::Ime(event) => {
                    route_debug_ime_event(&mut engine.input, &mut engine.debug_ui, event);
                }

                WindowEvent::MouseInput { button, state, .. } => {
                    let idx = match button {
                        MouseButton::Left => 0,
                        MouseButton::Right => 1,
                        MouseButton::Middle => 2,
                        MouseButton::Back => 3,
                        MouseButton::Forward => 4,
                        _ => return,
                    };
                    let window_size = engine.window_size();

                    if route_debug_mouse_button_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        window_size,
                        idx,
                        state,
                    ) {
                        return;
                    }

                    if !engine.mouse_captured && state == winit::event::ElementState::Pressed {
                        let _ = window
                            .set_cursor_grab(CursorGrabMode::Confined)
                            .or_else(|_| window.set_cursor_grab(CursorGrabMode::Locked));
                        window.set_cursor_visible(false);
                        engine.mouse_captured = true;
                    }
                }

                WindowEvent::MouseWheel { delta, .. } => {
                    let (dx, dy) = match delta {
                        MouseScrollDelta::LineDelta(x, y) => (x, y),
                        MouseScrollDelta::PixelDelta(pos) => {
                            let scale = window.scale_factor().max(f64::EPSILON) as f32;
                            (pos.x as f32 / scale / 40.0, pos.y as f32 / scale / 40.0)
                        }
                    };
                    let window_size = engine.window_size();
                    route_debug_scroll_event(
                        &mut engine.input,
                        &mut engine.debug_ui,
                        window_size,
                        dx,
                        dy,
                    );
                }

                WindowEvent::CursorMoved { position, .. } => {
                    let (x, y) = logical_point_from_physical(
                        position.x,
                        position.y,
                        engine.window_width,
                        engine.window_height,
                        window.scale_factor(),
                    );
                    engine.input.handle_cursor_moved(x, y);
                }

                WindowEvent::RedrawRequested => {
                    engine.time.tick();
                    engine.reload_assets_if_changed();
                    engine.audio.update(engine.time.dt());
                    if let Some(pads) = &mut engine.gamepads {
                        pads.keep_slots = engine.keep_gamepads.get();
                        pads.update();
                        for (player, rumble) in engine.rumbles.take() {
                            pads.rumble(player.unwrap_or_else(|| pads.primary_index()), rumble);
                        }
                    }
                    drain_debug_commands_3d(&mut engine);

                    while engine.time.consume_fixed_step() {
                        if let Some(scene) = stack.last_mut() {
                            scene.fixed_update(&engine, &mut globals);
                        }
                    }

                    let mut frame = Frame3D::new(engine.game_size(), &engine.renderer.fonts[..]);
                    frame.set_pixel_grid(engine.renderer.canvas_pixel_grid(engine.game_size()));

                    let op = if let Some(scene) = stack.last_mut() {
                        scene.update(&engine, &mut globals, &mut frame)
                    } else {
                        target.exit();
                        return;
                    };

                    apply_scene_op_3d(&mut stack, op, &mut engine, &mut globals);

                    if stack.is_empty() {
                        target.exit();
                        return;
                    }

                    for scene in stack.iter() {
                        scene.render(&engine, &globals, &mut frame);
                    }

                    push_builtin_3d_overlays(&mut frame, &engine, show_fps);
                    engine.renderer.render_frame(&mut frame);
                    if !recovery.keep_drawing(&mut engine.renderer) {
                        gpu_lost_in_loop.set(true);
                        target.exit();
                        return;
                    }

                    engine.input.end_frame();
                }

                _ => {}
            },

            Event::AboutToWait => {
                limiter.interval = FrameLimiter::interval(engine.max_fps.get());
                request_next_frame(&window, &mut limiter);
            }

            _ => {}
        }
    })?;

    if gpu_lost.get() {
        return Err(GPU_LOST.into());
    }
    Ok(())
}

fn apply_scene_op_3d(
    stack: &mut Vec<Box<dyn Scene3D>>,
    op: SceneOp3D,
    engine: &mut Engine3D,
    globals: &mut Globals,
) {
    match op {
        SceneOp3D::Continue => {}
        SceneOp3D::Quit => {
            while let Some(mut scene) = stack.pop() {
                scene.on_exit(engine, globals);
            }
        }
        SceneOp3D::Push(mut new_scene) => {
            if let Some(current) = stack.last_mut() {
                current.on_pause(engine, globals);
            }
            new_scene.on_enter(engine, globals);
            stack.push(new_scene);
        }
        SceneOp3D::Pop => {
            if let Some(mut old) = stack.pop() {
                old.on_exit(engine, globals);
            }
            if let Some(current) = stack.last_mut() {
                current.on_resume(engine, globals);
            }
        }
        SceneOp3D::Switch(mut new_scene) => {
            if let Some(mut old) = stack.pop() {
                old.on_exit(engine, globals);
            }
            new_scene.on_enter(engine, globals);
            stack.push(new_scene);
        }
    }
}
