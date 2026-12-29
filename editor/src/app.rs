use std::collections::BTreeMap;
use crate::scene::{
    default_transform3d, SceneDocument, SceneNode, SceneNodeCameraExt, SceneNodeKind, SceneNodeKindExt,
    SceneNodeReorderDirection,
};
use rengine::*;
use rfd::FileDialog;
use std::{
    cmp::Ordering,
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
};

const MAX_ACTIVITY_LOG_LINES: usize = 96;
const TOP_BAR_HEIGHT: f32 = 58.0;
const BOTTOM_PANEL_HEIGHT: f32 = 188.0;
const FILES_PANEL_WIDTH: f32 = 268.0;
const HIERARCHY_PANEL_WIDTH: f32 = 272.0;
const INSPECTOR_PANEL_WIDTH: f32 = 316.0;
const PANEL_COLLAPSED_WIDTH: f32 = 32.0;
const PANEL_COLLAPSED_HEIGHT: f32 = 32.0;
const PANEL_GAP: f32 = 10.0;
const PANEL_PADDING: f32 = 12.0;
const PANEL_RESIZE_HANDLE_SIZE: f32 = 8.0;
const PANEL_TOGGLE_BUTTON_SIZE: f32 = 22.0;
const BUTTON_GAP: f32 = 8.0;
const BUTTON_HEIGHT: f32 = 28.0;
const SIDE_PANEL_COLLAPSED_BUTTON_HEIGHT: f32 = 28.0;
const TAB_HEIGHT: f32 = 34.0;
const LINE_HEIGHT: f32 = 20.0;
const TREE_INDENT: f32 = 14.0;
const PROJECT_BROWSER_CONTROLS_HEIGHT: f32 = 92.0;
const POPUP_MENU_MIN_WIDTH: f32 = 176.0;
const POPUP_MENU_ITEM_HEIGHT: f32 = 26.0;
const SCROLLBAR_WIDTH: f32 = 8.0;
const SCROLLBAR_MIN_HEIGHT: f32 = 28.0;
const MIN_FILES_PANEL_WIDTH: f32 = 180.0;
const MIN_HIERARCHY_PANEL_WIDTH: f32 = 188.0;
const MIN_INSPECTOR_PANEL_WIDTH: f32 = 220.0;
const MIN_BOTTOM_PANEL_HEIGHT: f32 = 124.0;
const MIN_CENTER_PANEL_WIDTH: f32 = 260.0;
const MIN_CENTER_PANEL_HEIGHT: f32 = 180.0;
const TOP_BAR_BUTTON_MIN_WIDTH: f32 = 72.0;
const SCENE_TAB_BUTTON_MIN_WIDTH: f32 = 104.0;
const BOTTOM_TAB_BUTTON_MIN_WIDTH: f32 = 112.0;
const CANVAS_TOOLTIP_DELAY: f32 = 0.35;
const CANVAS_TOOLTIP_TEXT_SIZE: f32 = 12.0;
const CANVAS_TOOLTIP_PADDING: f32 = 8.0;
const CANVAS_TOOLTIP_MAX_WIDTH: f32 = 280.0;
const CANVAS_TOOLTIP_OFFSET_X: f32 = 18.0;
const CANVAS_TOOLTIP_OFFSET_Y: f32 = 18.0;
const PROJECT_DOUBLE_CLICK_DELAY: f32 = 0.35;
const SCENE_AUTOSAVE_INTERVAL_SECONDS: f32 = 5.0;

const FILE_FILTER_INPUT_ID: usize = 10;

const INSPECTOR_SCENE_NAME_ID: usize = 100;
const INSPECTOR_SCENE_WIDTH_ID: usize = 101;
const INSPECTOR_SCENE_HEIGHT_ID: usize = 102;
const INSPECTOR_NODE_NAME_ID: usize = 110;
const INSPECTOR_NODE_VISIBLE_ID: usize = 111;
const INSPECTOR_NODE_SCRIPT_ID: usize = 112;
const INSPECTOR_NODE_PREFAB_ID: usize = 113;
const INSPECTOR_NODE_POSITION_X_ID: usize = 114;
const INSPECTOR_NODE_POSITION_Y_ID: usize = 115;
const INSPECTOR_NODE_SIZE_WIDTH_ID: usize = 116;
const INSPECTOR_NODE_SIZE_HEIGHT_ID: usize = 117;
const INSPECTOR_NODE_KIND_BUTTON_ID: usize = 118;
const INSPECTOR_CREATE_CHILD_BUTTON_ID: usize = 119;
const INSPECTOR_SPRITE_TEXTURE_ID: usize = 121;
const INSPECTOR_SPRITE_ASSIGN_SELECTED_ID: usize = 122;
const INSPECTOR_SPRITE_CLEAR_TEXTURE_ID: usize = 123;
const INSPECTOR_SPRITE_BROWSE_IMAGE_ID: usize = 124;
const INSPECTOR_BUTTON_TEXT_ID: usize = 125;
const INSPECTOR_BUTTON_MARKER_ID: usize = 126;
const INSPECTOR_BUTTON_BAR_COLOR_ID: usize = 127;
const INSPECTOR_BUTTON_BAR_HOVER_ID: usize = 128;
const INSPECTOR_CAMERA_ZOOM_ID: usize = 130;
const INSPECTOR_CAMERA_SHOW_BOUNDS_ID: usize = 131;
const INSPECTOR_CAMERA_USE_SCENE_SIZE_ID: usize = 132;
const INSPECTOR_CAMERA_VIEW_WIDTH_ID: usize = 133;
const INSPECTOR_CAMERA_VIEW_HEIGHT_ID: usize = 134;
const INSPECTOR_SCROLL_REGION_ID: usize = 140;
const INSPECTOR_TRANSFORM_3D_BASE_ID: usize = 150;
const INSPECTOR_JSON_SAVE_ID: usize = 180;
const INSPECTOR_JSON_RELOAD_ID: usize = 181;
const INSPECTOR_JSON_SCROLL_REGION_ID: usize = 182;
const INSPECTOR_JSON_TEXT_INPUT_BASE_ID: usize = 10_000;
const INSPECTOR_JSON_SLIDER_BASE_ID: usize = 20_000;
const INSPECTOR_JSON_CHECKBOX_BASE_ID: usize = 30_000;
// Script picker + typed-param widgets use these per-index bases (script index /
// param index added) so the inspector can render a variable number of them.
const INSPECTOR_SCRIPT_PICK_BASE_ID: usize = 40_000;
const INSPECTOR_SCRIPT_PARAM_TEXT_BASE_ID: usize = 41_000;
const INSPECTOR_SCRIPT_PARAM_CHECK_BASE_ID: usize = 42_000;
const INSPECTOR_SCRIPT_PARAM_ENUM_BASE_ID: usize = 44_000;
const INSPECTOR_SCRIPT_CLEAR_ID: usize = 43_000;
const INSPECTOR_SCRIPT_OPEN_ID: usize = 43_001;
// Ed1: free-form custom-property rows (key input, value input, delete button
// per row, indexed) plus one "Add Property" button.
const INSPECTOR_CUSTOM_PROP_KEY_BASE_ID: usize = 50_000;
const INSPECTOR_CUSTOM_PROP_VALUE_BASE_ID: usize = 51_000;
const INSPECTOR_CUSTOM_PROP_DELETE_BASE_ID: usize = 52_000;
const INSPECTOR_CUSTOM_PROP_ADD_ID: usize = 53_000;

/// Creatable node kinds, UI types first since those are what scenes are
/// mostly made of. `UiRoot` is absent deliberately: it is the untyped
/// legacy kind the typed ones replace, so existing documents still load it
/// but nothing new should be authored as one. `Sprite` likewise gives way
/// to `Image`.
const NODE_KIND_OPTIONS: [SceneNodeKind; 11] = [
    SceneNodeKind::Button,
    SceneNodeKind::Label,
    SceneNodeKind::Panel,
    SceneNodeKind::Image,
    SceneNodeKind::Layout,
    SceneNodeKind::List,
    SceneNodeKind::Shape,
    SceneNodeKind::Action,
    SceneNodeKind::Group,
    SceneNodeKind::Empty,
    SceneNodeKind::Camera2d,
];

const NODE_KIND_OPTIONS_3D: [SceneNodeKind; 7] = [
    SceneNodeKind::Block3d,
    SceneNodeKind::Spawn3d,
    SceneNodeKind::Volume3d,
    SceneNodeKind::Light3d,
    SceneNodeKind::Lamp3d,
    SceneNodeKind::Camera3d,
    SceneNodeKind::Group,
];

mod audio;
mod drawing;
mod filesystem;
mod forms;
mod polygon;
mod popup;
mod state;
mod viewport3d;
mod windowing;

pub(crate) use audio::*;
pub(crate) use drawing::*;
pub(crate) use filesystem::*;
pub(crate) use forms::*;
pub(crate) use popup::*;
pub(crate) use state::*;
pub(crate) use viewport3d::*;
pub(crate) use windowing::*;

pub struct RengineNativeEditor {
    workspace_root: PathBuf,
    project_browser_root: PathBuf,
    project_manifest_path: Option<PathBuf>,
    project_issue: Option<String>,
    project_name: String,
    branch_name: String,
    editor_theme: EditorTheme,
    project_tree: ProjectTreeEntry,
    scene_tabs: Vec<SceneTab>,
    active_scene_tab: usize,
    selected_project_path: Option<PathBuf>,
    collapsed_project_paths: HashSet<PathBuf>,
    activity_log: Vec<String>,
    validation_issues: Vec<ValidationLine>,
    /// Project `scripts.manifest.json` (script picker + typed params +
    /// unknown-script validation). Reloaded whenever the project tree refreshes.
    script_manifest: Option<rengine::ScriptManifest>,
    bottom_tab: BottomTab,
    project_scroll: f32,
    hierarchy_scroll: f32,
    /// The tab and node the scene tree last scrolled to.
    revealed_node: Option<(u64, u64)>,
    bottom_scroll: f32,
    file_browser_ui: Ui,
    file_browser_form: FileBrowserFormState,
    inspector_ui: Ui,
    inspector_form: InspectorFormState,
    generic_json_form: GenericJsonFormState,
    panel_layout: PanelLayoutState,
    panel_resize_drag: Option<PanelResizeDrag>,
    inspector_scroll: f32,
    canvas_tooltip_hover: Option<CanvasTooltipHoverState>,
    canvas_tooltip_targets: Vec<CanvasTooltipTarget>,
    recent_project_click: Option<ProjectEntryClickState>,
    active_text_input_owner: Option<TextInputOwner>,
    popup_menu: Option<PopupMenuState>,
    game_process: Option<Child>,
    quit_requested: bool,
    /// `ui_*` scene preview, run through the engine's own resolve/draw
    /// pipeline (Ed3) so the viewport shows what the game actually renders
    /// instead of a flat grid of node boxes. Rebuilt only when
    /// `ui_preview_key` goes stale — see `rebuild_ui_preview_if_needed`.
    ui_preview: Option<SceneWorld2D>,
    /// `(SceneTab::tab_id, edit_revision, resolved_texture_count)` — see
    /// `rebuild_ui_preview_if_needed` for why it is the tab's id and not its
    /// index, and why the texture count is part of it.
    ui_preview_key: Option<(u64, u64, usize)>,
    /// Which interaction state, if any, to preview on the selected node.
    preview_interaction_state: Option<PreviewInteraction>,
    /// Ambient bindings every `ui_preview` draw resolves against: the
    /// project's palette tokens and the font ids for its typefaces.
    ///
    /// Without these the preview draws the authored `{chalk}` literally, which
    /// `ui_color` reads as an unparseable colour and falls back to white — the
    /// "screen full of white boxes" the manifest exists to fix.
    preview_bindings: Bindings,
    /// Points placed so far by the polygon tool, in scene space.
    ///
    /// `Some` means the tool is armed and the viewport is collecting clicks;
    /// `None` means normal selection. Held on the editor rather than the tab
    /// because a half-drawn shape belongs to the gesture, not to the document —
    /// switching tabs mid-draw should abandon it, not carry it over.
    polygon_draft: Option<Vec<[f32; 2]>>,
    /// The same fonts as real ids, for measuring authored line heights.
    preview_fonts: BTreeMap<String, FontId>,
    preview_pictures: BTreeMap<String, rengine::TextureId>,
    /// Which authored animation clip the Anims tab is inspecting, and the
    /// transport state. The clip's playback time is *timeline seconds*, driven
    /// by the scrub/play controls; the preview world gets it applied each
    /// frame (`apply_animation_preview`), so the viewport shows the authored
    /// motion live.
    anim_selected_clip: Option<usize>,
    /// Playback clock (clip time, seconds) for the selected clip.
    anim_preview_time: f32,
    anim_playing: bool,
    /// Whether the pointer is currently dragging the scrub bar.
    anim_scrub_dragging: bool,
    /// Set when the transport wants the clip (re)started at t=0 on the preview
    /// world — first selection, a backward scrub, or a Play after reaching the
    /// end. Applied once, then cleared, so per-frame replays cannot drift the
    /// captured \"rest\" state.
    anim_needs_replay: bool,
    /// Which manifest `preview_bindings` came from, so a scene opened from a
    /// different project re-resolves its palette exactly once.
    preview_manifest_path: Option<PathBuf>,
    /// The Audio tab's open track and loop points (`app/audio.rs`).
    audio_editor: Option<AudioEditorState>,
    viewport3d: Viewport3D,
}

impl Game for RengineNativeEditor {
    fn new(engine: &mut Engine) -> Self {
        let startup_selection = resolve_startup_project_selection();
        let StartupProjectSelection {
            workspace_root,
            project_name,
            project_file,
            project_issue,
            mut startup_logs,
            theme,
            fonts,
            pictures,
        } = startup_selection;
        let (preview_bindings, preview_fonts) =
            build_preview_bindings(engine, &workspace_root, theme, fonts, &mut startup_logs);
        let preview_pictures =
            load_preview_pictures(engine, &workspace_root, pictures, &mut startup_logs);
        let project_tree = ProjectTreeEntry::scan(&workspace_root);
        let branch_name = read_git_branch(&workspace_root);

        let mut editor = Self {
            preview_bindings,
            polygon_draft: None,
            preview_fonts,
            preview_pictures,
            preview_manifest_path: project_file.clone(),
            workspace_root,
            project_browser_root: project_tree.path.clone(),
            project_manifest_path: project_file.clone(),
            project_issue,
            project_name,
            branch_name,
            editor_theme: EditorTheme::Slate,
            project_tree,
            scene_tabs: vec![SceneTab::untitled()],
            active_scene_tab: 0,
            selected_project_path: None,
            collapsed_project_paths: HashSet::new(),
            activity_log: Vec::new(),
            validation_issues: Vec::new(),
            script_manifest: None,
            bottom_tab: BottomTab::Activity,
            project_scroll: 0.0,
            hierarchy_scroll: 0.0,
            revealed_node: None,
            bottom_scroll: 0.0,
            file_browser_ui: make_file_browser_ui(),
            file_browser_form: FileBrowserFormState::default(),
            inspector_ui: make_inspector_ui(),
            inspector_form: InspectorFormState::default(),
            generic_json_form: GenericJsonFormState::default(),
            panel_layout: PanelLayoutState::default(),
            panel_resize_drag: None,
            inspector_scroll: 0.0,
            canvas_tooltip_hover: None,
            canvas_tooltip_targets: Vec::new(),
            recent_project_click: None,
            active_text_input_owner: None,
            popup_menu: None,
            game_process: None,
            quit_requested: false,
            ui_preview: None,
            ui_preview_key: None,
            preview_interaction_state: None,
            anim_selected_clip: None,
            anim_preview_time: 0.0,
            anim_playing: false,
            anim_scrub_dragging: false,
            anim_needs_replay: false,
            audio_editor: None,
            viewport3d: Viewport3D::new(engine),
        };

        editor.refresh_inspector_form();
        editor.reload_script_manifest();

        editor.push_log("Booted rengine-native editor shell");
        editor.push_log(format!("Project name: {}", editor.project_name));
        if let Some(project_file) = &project_file {
            editor.push_log(format!(
                "Loaded project {} from {}",
                editor.project_name,
                editor.display_path(project_file)
            ));
        }
        editor.push_log(format!(
            "Opened workspace {}",
            editor.display_path(&editor.workspace_root)
        ));
        for line in startup_logs {
            editor.push_log(line);
        }
        // Opening a scene otherwise goes through a native file dialog, which a
        // `RENGINE_PLAY_SCRIPT` run cannot drive — so a headless capture could
        // never show anything but an empty scene. Same role as `--headless`:
        // the editor's own screens stay scriptable.
        match std::env::var("RENGINE_EDITOR_SCENE") {
            Ok(path) if !path.trim().is_empty() => {
                editor.open_scene_path(PathBuf::from(path.trim()))
            }
            _ => editor.push_log("Started new empty scene"),
        }
        // Same idea for the Files panel: select a file at boot (an audio file
        // opens in the Audio tab), so its screens can be captured too.
        if let Ok(path) = std::env::var("RENGINE_EDITOR_SELECT") {
            if !path.trim().is_empty() {
                editor.selected_project_path = Some(PathBuf::from(path.trim()));
            }
        }
        editor
    }

    fn update(&mut self, engine: &Engine, _frame: &mut Frame) {
        self.poll_game_process();
        self.update_recent_project_click(engine.dt());
        self.clamp_panel_layout(engine);
        let layout = ShellLayout::new(engine, &self.panel_layout);
        self.handle_context_clicks(engine, &layout);
        self.handle_clicks(engine, &layout);
        self.handle_viewport_pan_press(engine, &layout);
        self.update_panel_resize(engine);

        self.clamp_panel_layout(engine);
        let layout = ShellLayout::new(engine, &self.panel_layout);
        self.update_scrolls(engine, &layout);
        self.request_sprite_previews(engine);
        self.update_viewport_drag(engine, &layout);
        self.update_file_browser_ui(engine, &layout);
        self.update_inspector_ui(engine, &layout);
        self.update_animation_transport(engine, &layout);
        self.update_audio_editor(engine, &layout);
        self.update_scene_autosave(engine.dt());
        self.handle_scene_history_shortcuts(engine);
        self.handle_scene_selection_shortcuts(engine);
        // The polygon tool's own keys, before anything else claims them: Enter
        // commits the shape, Esc abandons it. `P` arms it, which is the one
        // shortcut worth having on a tool you reach for repeatedly.
        // Enter and Esc belong to the armed tool even while a field has entry:
        // the gesture is the thing on screen, and abandoning it must always be
        // one key away.
        if self.polygon_tool_active() {
            let input = engine.input();
            if input.is_key_pressed(KeyCode::Enter) {
                self.finish_polygon();
            } else if input.is_key_pressed(KeyCode::Escape) {
                self.cancel_polygon();
            }
        }
        if !self.ui_has_focus() && engine.input().is_key_pressed(KeyCode::KeyF) {
            self.frame_active_scene_view();
        }

        if !self.ui_has_focus() && engine.input().is_key_pressed(KeyCode::F5) {
            self.refresh_project_tree();
        }
        if !self.ui_has_focus()
            && history_modifier_down(engine)
            && engine.input().is_key_pressed(KeyCode::KeyN)
        {
            self.new_scene();
        }
        if !self.ui_has_focus()
            && history_modifier_down(engine)
            && engine.input().is_key_pressed(KeyCode::KeyO)
        {
            self.open_scene();
        }
        if !self.ui_has_focus()
            && history_modifier_down(engine)
            && engine.input().is_key_pressed(KeyCode::KeyS)
        {
            self.save_scene();
        }
    }

    fn render(&mut self, engine: &Engine, frame: &mut Frame) {
        self.draw_shell(engine, frame);
        let canvas = frame.canvas(0);
        let layout = ShellLayout::new(engine, &self.panel_layout);
        if layout.files_open {
            canvas.push_clip(
                layout.files.x,
                layout.files.y,
                layout.files.w,
                layout.files.h,
            );
            self.file_browser_ui.render(canvas, engine);
            canvas.pop_clip();
        }
        if layout.inspector_open {
            canvas.push_clip(
                layout.inspector.x,
                layout.inspector.y,
                layout.inspector.w,
                layout.inspector.h,
            );
            self.inspector_ui.render(canvas, engine);
            canvas.pop_clip();
        }
        let mut tooltip_targets = std::mem::take(&mut self.canvas_tooltip_targets);
        self.draw_popup_menu(engine, canvas, &mut tooltip_targets);
        self.draw_canvas_tooltip(canvas, engine, &tooltip_targets);
        self.canvas_tooltip_targets = tooltip_targets;
    }

    fn should_exit(&self) -> bool {
        self.quit_requested
    }
}

impl RengineNativeEditor {
    /// True while a launched game process is still running.
    pub(crate) fn game_running(&self) -> bool {
        self.game_process.is_some()
    }

    /// Save the active scene (if it has a file and unsaved edits) and launch the
    /// project's game target. If one is already running it's killed first, so
    /// Play doubles as the fast-restart action.
    pub(crate) fn play_game(&mut self) {
        if self.active_scene_tab().scene_dirty && self.active_scene_tab().scene_path.is_some() {
            self.save_scene();
        }
        let restart = self.kill_game_process();

        // ponytail: hardcoded `cargo run` in the project root. Add a manifest
        // `run_command` override when a project needs a specific target/bin.
        match Command::new("cargo")
            .arg("run")
            .current_dir(&self.workspace_root)
            .spawn()
        {
            Ok(child) => {
                let pid = child.id();
                self.game_process = Some(child);
                self.push_log(if restart {
                    format!("Restarted game (cargo run, pid {pid})")
                } else {
                    format!("Launched game (cargo run, pid {pid})")
                });
            }
            Err(error) => self.push_log(format!("Failed to launch game: {error}")),
        }
    }

    pub(crate) fn stop_game(&mut self) {
        if self.kill_game_process() {
            self.push_log("Stopped running game".to_string());
        }
    }

    /// Kill and reap the running game process, if any. Returns whether one was
    /// running.
    fn kill_game_process(&mut self) -> bool {
        if let Some(mut child) = self.game_process.take() {
            let _ = child.kill();
            let _ = child.wait();
            true
        } else {
            false
        }
    }

    /// Detect a game that exited on its own (window closed, build failed) so the
    /// Stop button and state clear without a click.
    fn poll_game_process(&mut self) {
        let Some(child) = self.game_process.as_mut() else {
            return;
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                self.push_log(format!("Game exited ({status})"));
                self.game_process = None;
            }
            Ok(None) => {}
            Err(error) => {
                self.push_log(format!("Failed to poll game process: {error}"));
                self.game_process = None;
            }
        }
    }
}

impl Drop for RengineNativeEditor {
    fn drop(&mut self) {
        self.kill_game_process();
    }
}
