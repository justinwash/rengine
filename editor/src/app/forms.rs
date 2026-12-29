use super::*;
use serde_json::Value;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

#[derive(Default)]
pub(crate) struct FileBrowserFormState {
    pub(crate) filter: String,
}

/// One row of the typed-param editor: the manifest schema plus the node's
/// current value as a string (committed back to `param_<name>`).
#[derive(Clone)]
pub(crate) struct ScriptParamEntry {
    pub(crate) name: String,
    pub(crate) label: String,
    pub(crate) kind: rengine::ScriptParamKind,
    pub(crate) value: String,
    /// Allowed values when `kind` is `Enum` (drives the cycle-selector).
    pub(crate) options: Vec<String>,
    /// Whether the current value resolves, for `Asset` params (a project file
    /// exists at the value's path). Always `true` for the other kinds.
    pub(crate) valid: bool,
}

/// One row of the free-form custom-property editor (Ed1): an arbitrary
/// `key: value` pair on the node's `properties` map, e.g. `ui_color`,
/// `ui_anchor`, `ui_stretch_x` — properties with no dedicated inspector
/// widget of their own. Excludes `param_<name>` (shown under Script
/// Parameters instead). Edited by row index, not by key, so renaming a key
/// mid-edit doesn't lose the row's identity.
#[derive(Clone, Default)]
pub(crate) struct CustomPropertyEntry {
    pub(crate) key: String,
    pub(crate) value: String,
}

#[derive(Default)]
pub(crate) struct InspectorFormState {
    pub(crate) context_tab: usize,
    pub(crate) context_node: Option<u64>,
    pub(crate) scene_name: String,
    pub(crate) scene_window_width: String,
    pub(crate) scene_window_height: String,
    pub(crate) selected_node_kind: Option<SceneNodeKind>,
    pub(crate) node_name: String,
    pub(crate) node_visible: bool,
    pub(crate) node_position_x: String,
    pub(crate) node_position_y: String,
    pub(crate) node_size_width: String,
    pub(crate) node_size_height: String,
    pub(crate) transform3d: Option<[String; 9]>,
    pub(crate) script_path: String,
    /// Script choices from the project manifest: (path, display name).
    pub(crate) script_options: Vec<(String, String)>,
    /// Typed parameters for the currently attached script (from the manifest),
    /// pre-filled with the node's authored `param_<name>` values or defaults.
    pub(crate) script_params: Vec<ScriptParamEntry>,
    /// Free-form `key: value` rows on the node's `properties` map, minus
    /// `param_<name>` (shown separately above). This is Ed1: the only way to
    /// author `ui_*` and any other property with no dedicated widget.
    pub(crate) custom_properties: Vec<CustomPropertyEntry>,
    pub(crate) runtime_prefab: String,
    pub(crate) sprite_texture_path: String,
    /// What this node's `ui_repeat_items` parsed to, for `ui: "repeat"` nodes.
    /// `None` when the node isn't a repeater.
    pub(crate) repeat_items_status: Option<String>,
    pub(crate) repeat_items_status_color: Color,
    pub(crate) button_text: String,
    pub(crate) button_marker: String,
    pub(crate) button_bar_color: String,
    pub(crate) button_bar_hover: String,
    pub(crate) camera_zoom: f32,
    pub(crate) camera_show_bounds: bool,
    pub(crate) camera_use_scene_view_size: bool,
    pub(crate) camera_view_width: String,
    pub(crate) camera_view_height: String,
}

impl InspectorFormState {
    pub(crate) fn sync_from_editor(&mut self, editor: &RengineNativeEditor) {
        let tab = editor.active_scene_tab();
        self.context_tab = editor.active_scene_tab;
        self.context_node = tab.selected_node;
        self.scene_name = tab.scene.name.clone();
        self.scene_window_width = format!("{:.0}", tab.scene.view.window_size[0]);
        self.scene_window_height = format!("{:.0}", tab.scene.view.window_size[1]);

        self.script_options = editor
            .script_manifest
            .as_ref()
            .map(|m| {
                m.scripts
                    .iter()
                    .map(|s| (s.path.clone(), s.display_name().to_string()))
                    .collect()
            })
            .unwrap_or_default();

        if let Some(node_id) = tab.selected_node {
            if let Some(node) = tab.scene.node(node_id) {
                self.selected_node_kind = Some(node.kind);
                self.node_name = node.name.clone();
                self.node_visible = node.visible;
                self.node_position_x = format!("{:.0}", node.position[0]);
                self.node_position_y = format!("{:.0}", node.position[1]);
                self.node_size_width = format!("{:.0}", node.size[0]);
                self.node_size_height = format!("{:.0}", node.size[1]);
                self.transform3d = node.transform3d.map(|transform| {
                    let rows = [transform.position, transform.rotation, transform.size];
                    std::array::from_fn(|index| tidy(rows[index / 3][index % 3]).to_string())
                });
                self.script_path = node.script_path.clone();
                self.script_params = build_script_params(
                    editor.script_manifest.as_ref(),
                    &node.script_path,
                    &node.properties,
                    // Asset params resolve against the project tree: a value
                    // naming no existing file is flagged at authoring time.
                    |value| {
                        !value.is_empty()
                            && editor.resolve_stored_path(value).is_file()
                    },
                );
                self.custom_properties = build_custom_properties(&node.properties);
                self.runtime_prefab = node.runtime_prefab.clone();
                self.sprite_texture_path = node.asset_alias.clone();
                self.camera_zoom = node.camera_zoom();
                self.camera_show_bounds = node.camera_show_bounds();
                self.camera_use_scene_view_size = node.camera_use_scene_view_size();
                let camera_view_size = node.camera_view_size();
                self.camera_view_width = format!("{:.0}", camera_view_size[0]);
                self.camera_view_height = format!("{:.0}", camera_view_size[1]);
                let (status, status_color) = repeat_items_status(&node.properties);
                self.repeat_items_status = status;
                self.repeat_items_status_color = status_color;
                let prop = |key: &str| node.properties.get(key).cloned().unwrap_or_default();
                self.button_text = prop("ui_text");
                self.button_marker = prop("ui_marker");
                self.button_bar_color = prop("ui_bar_color");
                self.button_bar_hover = prop("ui_bar_color_hover");
                return;
            }
        }

        self.selected_node_kind = None;
        self.node_name.clear();
        self.script_params.clear();
        self.custom_properties.clear();
        self.node_visible = true;
        self.node_position_x.clear();
        self.node_position_y.clear();
        self.node_size_width.clear();
        self.node_size_height.clear();
        self.transform3d = None;
        self.script_path.clear();
        self.runtime_prefab.clear();
        self.sprite_texture_path.clear();
        self.camera_zoom = 1.0;
        self.camera_show_bounds = true;
        self.camera_use_scene_view_size = true;
        self.camera_view_width = "960".to_string();
        self.camera_view_height = "720".to_string();
        self.repeat_items_status = None;
        self.button_text.clear();
        self.button_marker.clear();
        self.button_bar_color.clear();
        self.button_bar_hover.clear();
    }
}

/// One line describing how this node's `ui_repeat_items` parsed, for the
/// inspector. `None` for a node that isn't a `ui: "repeat"` node at all.
///
/// Returned as text rather than enforced, because an unparseable value is
/// legitimate mid-typing and a scene may also author a `{binding}` here.
pub(crate) fn repeat_items_status(
    properties: &std::collections::HashMap<String, String>,
) -> (Option<String>, Color) {
    let dim = Color::from_rgba8(148, 162, 180, 255);
    if properties.get("ui").map(String::as_str) != Some("repeat") {
        return (None, dim);
    }

    let source = properties.get("ui_repeat_source").map(String::as_str);
    let Some(raw) = properties.get("ui_repeat_items") else {
        return match source {
            Some(name) => (
                Some(format!("Repeat: rows supplied at runtime from \"{name}\"")),
                dim,
            ),
            None => (
                Some(
                    "Repeat: no ui_repeat_items and no ui_repeat_source — this draws nothing"
                        .to_string(),
                ),
                Color::from_rgba8(200, 148, 80, 255),
            ),
        };
    };

    match parse_repeat_items_count(raw) {
        Some(count) => {
            let mut line = format!("Repeat: {count} authored row(s)");
            if let Some(name) = source {
                // Precedence is worth stating outright: at runtime the live
                // source wins, so these rows are what the editor previews and
                // what ships only if nothing supplies that name.
                line.push_str(&format!(" — overridden at runtime by \"{name}\""));
            }
            (Some(line), Color::from_rgba8(116, 196, 142, 255))
        }
        None => (
            Some("Repeat: ui_repeat_items is not a JSON array — no rows".to_string()),
            Color::from_rgba8(214, 108, 92, 255),
        ),
    }
}

/// How many rows `raw` parses to, mirroring the engine's own accepted shape
/// (a JSON array of objects). `None` when it isn't a JSON array at all.
fn parse_repeat_items_count(raw: &str) -> Option<usize> {
    let value: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    value.as_array().map(Vec::len)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GenericJsonFieldKind {
    String,
    Number,
    Bool,
    Null,
}

#[derive(Clone, Copy, Default)]
struct JsonFieldHint {
    min: Option<f32>,
    max: Option<f32>,
    step: Option<f32>,
    slider: Option<bool>,
}

#[derive(Clone)]
struct GenericJsonField {
    pointer: String,
    label: String,
    section: String,
    kind: GenericJsonFieldKind,
    text: String,
    parse_error: Option<String>,
    slider_range: Option<(f32, f32)>,
    slider_step: Option<f32>,
    text_input_id: usize,
    slider_id: usize,
    checkbox_id: usize,
}

#[derive(Default)]
pub(crate) struct GenericJsonFormState {
    loaded_path: Option<PathBuf>,
    root: Value,
    fields: Vec<GenericJsonField>,
    hints: HashMap<String, JsonFieldHint>,
    load_error: Option<String>,
    dirty: bool,
    scroll: f32,
}

impl GenericJsonFormState {
    fn clear(&mut self) {
        *self = Self::default();
    }
}

impl RengineNativeEditor {
    pub(crate) fn update_file_browser_ui(&mut self, engine: &Engine, layout: &ShellLayout) {
        if !layout.files_open {
            if self.active_text_input_owner == Some(TextInputOwner::FileBrowser) {
                self.active_text_input_owner = None;
            }
            return;
        }

        let inner = layout.files.inset(PANEL_PADDING);
        let ui_x = inner.x;
        let ui_y = inner.top() - 58.0;
        let ui_width = inner.w;

        let mut file_browser_ui = std::mem::take(&mut self.file_browser_ui);
        let mut file_browser_form = std::mem::take(&mut self.file_browser_form);
        file_browser_ui
            .set_text_input_enabled(self.text_input_enabled_for(TextInputOwner::FileBrowser));
        let mouse_pressed = engine.input().is_mouse_pressed(0);
        file_browser_ui.sync_at_with(
            engine,
            ui_x,
            ui_y,
            ui_width,
            &mut file_browser_form,
            Self::build_file_browser_ui,
            |response, state| {
                self.capture_text_input_owner(
                    TextInputOwner::FileBrowser,
                    response.focused_id,
                    response.hovered,
                    mouse_pressed,
                );
                if let Some(text) = response.text_for(FILE_FILTER_INPUT_ID) {
                    state.filter = text.to_string();
                }
            },
        );
        self.file_browser_form = file_browser_form;
        self.file_browser_ui = file_browser_ui;
    }

    fn build_file_browser_ui(ui: &mut Ui, state: &FileBrowserFormState) {
        ui.text_input(FILE_FILTER_INPUT_ID, &state.filter, "Filter files");
    }

    pub(crate) fn update_inspector_ui(&mut self, engine: &Engine, layout: &ShellLayout) {
        if !layout.inspector_open {
            if self.active_text_input_owner == Some(TextInputOwner::Inspector) {
                self.active_text_input_owner = None;
            }
            return;
        }

        if let Some(path) = self.selected_generic_json_path() {
            self.ensure_generic_json_form_loaded(&path);
            self.update_generic_json_inspector_ui(engine, layout);
            return;
        }

        if self.generic_json_form.loaded_path.is_some() {
            self.generic_json_form.clear();
        }

        self.sync_inspector_form_context();

        let ui_x = layout.inspector.x + PANEL_PADDING;
        let ui_y = inspector_form_top(layout.inspector);
        let ui_width = (layout.inspector.w - PANEL_PADDING * 2.0).max(0.0);
        let scroll_height = inspector_form_height(layout.inspector);
        let inspector_scroll = self.inspector_scroll;
        let selected_sprite_label = self
            .selected_sprite_source_path()
            .map(|path| self.display_path(&path));

        let mut inspector_ui = std::mem::take(&mut self.inspector_ui);
        let mut inspector_form = std::mem::take(&mut self.inspector_form);
        let mut kind_menu_request = None;
        let mut child_menu_request = None;
        inspector_ui.set_text_input_enabled(self.text_input_enabled_for(TextInputOwner::Inspector));
        let mouse_pressed = engine.input().is_mouse_pressed(0);
        inspector_ui.sync_at_with(
            engine,
            ui_x,
            ui_y,
            ui_width,
            &mut inspector_form,
            |ui, state| {
                Self::build_inspector_form_ui(
                    ui,
                    state,
                    selected_sprite_label.as_deref(),
                    inspector_scroll,
                    scroll_height,
                )
            },
            |response, state| {
                let request_kind_menu = response.was_activated(INSPECTOR_NODE_KIND_BUTTON_ID);
                let request_child_menu = response.was_activated(INSPECTOR_CREATE_CHILD_BUTTON_ID);
                self.capture_text_input_owner(
                    TextInputOwner::Inspector,
                    response.focused_id,
                    response.hovered,
                    mouse_pressed,
                );
                if let Some(scroll) = response.scroll_for(INSPECTOR_SCROLL_REGION_ID) {
                    self.inspector_scroll = scroll;
                }
                self.apply_inspector_form_response(response, state);
                if request_kind_menu {
                    kind_menu_request = state.context_node;
                }
                if request_child_menu {
                    child_menu_request = state.context_node;
                }
            },
        );
        self.inspector_form = inspector_form;
        self.inspector_ui = inspector_ui;

        if let Some(node_id) = kind_menu_request {
            let inner = layout.inspector.inset(PANEL_PADDING);
            self.open_kind_menu(
                Vec2::new(
                    inner.right()
                        - popup_menu_width(
                            self.node_kind_options().iter().map(|kind| kind.label()),
                        ),
                    inner.top() - 264.0,
                ),
                node_id,
            );
        }

        if let Some(node_id) = child_menu_request {
            let inner = layout.inspector.inset(PANEL_PADDING);
            let labels: Vec<String> = self
                .node_kind_options()
                .iter()
                .map(|kind| format!("Add Child {}", kind.label()))
                .collect();
            let popup_width = popup_menu_width(labels.iter().map(String::as_str));
            self.open_add_node_menu(
                Vec2::new(inner.right() - popup_width, inner.top() - 294.0),
                Some(node_id),
                None,
            );
        }
    }

    fn selected_generic_json_path(&self) -> Option<PathBuf> {
        self.selected_project_path.as_ref().and_then(|path| {
            if path.is_file()
                && ((is_json_path(path) && !is_scene_path(path)) || is_project_manifest_path(path))
            {
                Some(path.clone())
            } else {
                None
            }
        })
    }

    fn ensure_generic_json_form_loaded(&mut self, path: &Path) {
        if self
            .generic_json_form
            .loaded_path
            .as_deref()
            .is_some_and(|loaded| loaded == path)
        {
            return;
        }

        let mut form = GenericJsonFormState::default();
        form.loaded_path = Some(path.to_path_buf());

        match fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(root) => {
                    form.hints = extract_editor_hints(&root);
                    form.root = root;
                    form.fields = build_generic_json_fields(&form.root, &form.hints);
                    self.push_log(format!("Opened JSON {}", self.display_path(path)));
                }
                Err(error) => {
                    form.load_error = Some(format!("Invalid JSON: {}", error));
                    self.push_log(format!(
                        "Failed to parse {} as JSON: {}",
                        self.display_path(path),
                        error
                    ));
                }
            },
            Err(error) => {
                form.load_error = Some(format!("Read failed: {}", error));
                self.push_log(format!(
                    "Failed to read {}: {}",
                    self.display_path(path),
                    error
                ));
            }
        }

        self.generic_json_form = form;
    }

    fn update_generic_json_inspector_ui(&mut self, engine: &Engine, layout: &ShellLayout) {
        let ui_x = layout.inspector.x + PANEL_PADDING;
        let ui_y = inspector_form_top(layout.inspector);
        let ui_width = (layout.inspector.w - PANEL_PADDING * 2.0).max(0.0);
        let scroll_height = inspector_form_height(layout.inspector);

        let mut inspector_ui = std::mem::take(&mut self.inspector_ui);
        let mut generic_json_form = std::mem::take(&mut self.generic_json_form);
        inspector_ui.set_text_input_enabled(self.text_input_enabled_for(TextInputOwner::Inspector));
        let mouse_pressed = engine.input().is_mouse_pressed(0);
        inspector_ui.sync_at_with(
            engine,
            ui_x,
            ui_y,
            ui_width,
            &mut generic_json_form,
            |ui, state| Self::build_generic_json_form_ui(ui, state, scroll_height),
            |response, state| {
                self.capture_text_input_owner(
                    TextInputOwner::Inspector,
                    response.focused_id,
                    response.hovered,
                    mouse_pressed,
                );
                if let Some(scroll) = response.scroll_for(INSPECTOR_JSON_SCROLL_REGION_ID) {
                    state.scroll = scroll;
                }
                self.apply_generic_json_form_response(response, state);
            },
        );

        self.generic_json_form = generic_json_form;
        self.inspector_ui = inspector_ui;
    }

    fn build_generic_json_form_ui(ui: &mut Ui, state: &GenericJsonFormState, scroll_height: f32) {
        if scroll_height <= 0.0 {
            return;
        }

        ui.scroll(
            INSPECTOR_JSON_SCROLL_REGION_ID,
            scroll_height,
            state.scroll,
            generic_json_widget_count(state),
        );

        if let Some(path) = &state.loaded_path {
            ui.label(
                &format!("Editing JSON: {}", path.display()),
                11.0,
                Color::from_rgba8(176, 186, 202, 255),
            );
        }

        if state.dirty {
            ui.label(
                "Unsaved changes",
                11.0,
                Color::from_rgba8(248, 196, 120, 255),
            );
        }

        ui.row(2);
        ui.button(INSPECTOR_JSON_SAVE_ID, "Save JSON");
        ui.button(INSPECTOR_JSON_RELOAD_ID, "Reload JSON");
        ui.separator(8.0);

        if let Some(error) = &state.load_error {
            ui.label(error, 11.0, Color::from_rgba8(236, 140, 140, 255));
            return;
        }

        let mut last_section: Option<&str> = None;
        for field in &state.fields {
            if last_section != Some(field.section.as_str()) {
                ui.separator(8.0);
                ui.label(&field.section, 12.0, Color::from_rgba8(208, 220, 236, 255));
                last_section = Some(field.section.as_str());
            }
            ui.label(&field.label, 11.0, Color::from_rgba8(148, 162, 180, 255));

            if field.kind == GenericJsonFieldKind::Bool {
                let checked = field.text.eq_ignore_ascii_case("true");
                ui.checkbox(field.checkbox_id, "Toggle", checked);
            }

            if let Some((min, max)) = field.slider_range {
                let slider_value = field
                    .text
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .unwrap_or(min)
                    .clamp(min, max);
                ui.slider(field.slider_id, "Value", slider_value, min, max);
            }

            let placeholder = match field.kind {
                GenericJsonFieldKind::String => "text",
                GenericJsonFieldKind::Number => "number",
                GenericJsonFieldKind::Bool => "true / false",
                GenericJsonFieldKind::Null => "null",
            };
            ui.text_input(field.text_input_id, &field.text, placeholder);

            if let Some(error) = &field.parse_error {
                ui.label(error, 10.0, Color::from_rgba8(236, 140, 140, 255));
            }

            ui.separator(6.0);
        }
    }

    fn apply_generic_json_form_response(
        &mut self,
        response: UiResponse,
        state: &mut GenericJsonFormState,
    ) {
        let mut changed = false;

        if response.was_activated(INSPECTOR_JSON_RELOAD_ID) {
            if let Some(path) = state.loaded_path.clone() {
                self.ensure_generic_json_form_loaded(&path);
                *state = std::mem::take(&mut self.generic_json_form);
            }
            return;
        }

        for field in &mut state.fields {
            if response.was_toggled(field.checkbox_id) && field.kind == GenericJsonFieldKind::Bool {
                let toggled = !field.text.eq_ignore_ascii_case("true");
                field.text = if toggled {
                    "true".to_string()
                } else {
                    "false".to_string()
                };
                if set_json_pointer_scalar(&mut state.root, &field.pointer, Value::Bool(toggled)) {
                    field.parse_error = None;
                    changed = true;
                }
            }

            if let Some(value) = response.value_for(field.slider_id) {
                let value = if let Some(step) = field.slider_step {
                    if step > 0.0 {
                        (value / step).round() * step
                    } else {
                        value
                    }
                } else {
                    value
                };
                field.text = format_float_for_editor(value);
                if set_json_pointer_scalar(
                    &mut state.root,
                    &field.pointer,
                    Value::from(value as f64),
                ) {
                    field.parse_error = None;
                    changed = true;
                }
            }

            if let Some(text) = response.text_for(field.text_input_id) {
                field.text = text.to_string();
                match parse_scalar_text(&field.text, field.kind) {
                    Ok(parsed) => {
                        if set_json_pointer_scalar(&mut state.root, &field.pointer, parsed) {
                            field.parse_error = None;
                            changed = true;
                        }
                    }
                    Err(error) => {
                        field.parse_error = Some(error);
                    }
                }
            }
        }

        if changed {
            state.dirty = true;
        }

        if response.was_activated(INSPECTOR_JSON_SAVE_ID) {
            let Some(path) = state.loaded_path.clone() else {
                return;
            };
            if is_project_manifest_path(&path) {
                if let Some(cached_files) = self.project_manifest_cached_files_json() {
                    if let Some(object) = state.root.as_object_mut() {
                        object.insert("cached_files".to_string(), cached_files);
                    }
                }
            }
            match serde_json::to_string_pretty(&state.root) {
                Ok(pretty) => match fs::write(&path, pretty) {
                    Ok(()) => {
                        state.dirty = false;
                        self.push_log(format!("Saved JSON {}", self.display_path(&path)));
                    }
                    Err(error) => {
                        self.push_log(format!(
                            "Failed to save {}: {}",
                            self.display_path(&path),
                            error
                        ));
                    }
                },
                Err(error) => {
                    self.push_log(format!("Failed to serialize JSON: {}", error));
                }
            }
        }
    }

    fn build_inspector_form_ui(
        ui: &mut Ui,
        state: &InspectorFormState,
        selected_sprite_label: Option<&str>,
        scroll_offset: f32,
        scroll_height: f32,
    ) {
        if scroll_height <= 0.0 {
            return;
        }

        ui.scroll(
            INSPECTOR_SCROLL_REGION_ID,
            scroll_height,
            scroll_offset,
            inspector_form_widget_count(state, selected_sprite_label),
        );
        ui.label("Scene Name", 11.0, Color::from_rgba8(148, 162, 180, 255));
        ui.text_input(INSPECTOR_SCENE_NAME_ID, &state.scene_name, "Scene name");
        ui.label(
            "Scene View Width",
            11.0,
            Color::from_rgba8(148, 162, 180, 255),
        );
        ui.text_input(INSPECTOR_SCENE_WIDTH_ID, &state.scene_window_width, "960");
        ui.label(
            "Scene View Height",
            11.0,
            Color::from_rgba8(148, 162, 180, 255),
        );
        ui.text_input(INSPECTOR_SCENE_HEIGHT_ID, &state.scene_window_height, "720");
        ui.separator(10.0);

        if let Some(kind) = state.selected_node_kind {
            ui.label(
                &format!("Selected Node: {}", kind.label()),
                13.0,
                Color::from_rgba8(232, 236, 242, 255),
            );
            let kind_label = format!("Kind: {}", kind.label());
            ui.button(INSPECTOR_NODE_KIND_BUTTON_ID, &kind_label);
            ui.tooltip_with(&kind_label, TooltipOptions::new().with_delay(0.35));
            ui.button(INSPECTOR_CREATE_CHILD_BUTTON_ID, "Create Child Node...");
            ui.tooltip_with(
                "Create Child Node...",
                TooltipOptions::new().with_delay(0.35),
            );
            ui.label("Node Name", 11.0, Color::from_rgba8(148, 162, 180, 255));
            ui.text_input(INSPECTOR_NODE_NAME_ID, &state.node_name, "Node name");
            ui.checkbox(INSPECTOR_NODE_VISIBLE_ID, "Visible", state.node_visible);
            if let Some(fields) = &state.transform3d {
                for (row, title) in ["Position (m)", "Rotation (degrees)", "Size (m)"]
                    .into_iter()
                    .enumerate()
                {
                    ui.label(title, 11.0, Color::from_rgba8(148, 162, 180, 255));
                    ui.row(3);
                    for (column, axis) in ["x", "y", "z"].into_iter().enumerate() {
                        let index = row * 3 + column;
                        ui.text_input(
                            INSPECTOR_TRANSFORM_3D_BASE_ID + index,
                            &fields[index],
                            axis,
                        );
                    }
                }
            } else {
                ui.label("Position", 11.0, Color::from_rgba8(148, 162, 180, 255));
                ui.row(2);
                ui.text_input(INSPECTOR_NODE_POSITION_X_ID, &state.node_position_x, "x");
                ui.text_input(INSPECTOR_NODE_POSITION_Y_ID, &state.node_position_y, "y");
                ui.label("Size", 11.0, Color::from_rgba8(148, 162, 180, 255));
                ui.row(2);
                ui.text_input(
                    INSPECTOR_NODE_SIZE_WIDTH_ID,
                    &state.node_size_width,
                    "width",
                );
                ui.text_input(
                    INSPECTOR_NODE_SIZE_HEIGHT_ID,
                    &state.node_size_height,
                    "height",
                );
            }
            ui.label("Script Path", 11.0, Color::from_rgba8(148, 162, 180, 255));
            ui.text_input(
                INSPECTOR_NODE_SCRIPT_ID,
                &state.script_path,
                "scripts/example.rs",
            );

            // Script picker from scripts.manifest.json: click to attach a known
            // script (seeds its param defaults). A check marks the current one.
            for (index, (path, name)) in state.script_options.iter().enumerate() {
                let attached = state.script_path.trim() == path;
                let label = if attached {
                    format!("\u{2713} {name}")
                } else {
                    name.clone()
                };
                ui.button(INSPECTOR_SCRIPT_PICK_BASE_ID + index, &label);
            }
            if !state.script_options.is_empty() {
                ui.button(INSPECTOR_SCRIPT_CLEAR_ID, "Clear Script");
            }
            // Open the attached script's source in the OS editor (scripts are
            // compiled Rust, so editing + recompiling stays outside the editor).
            if !state.script_path.trim().is_empty() {
                ui.button(INSPECTOR_SCRIPT_OPEN_ID, "Open Script in Editor");
            }

            // Typed parameters for the attached script (manifest-declared).
            if !state.script_params.is_empty() {
                ui.label(
                    "Script Parameters",
                    11.0,
                    Color::from_rgba8(148, 162, 180, 255),
                );
                for (index, param) in state.script_params.iter().enumerate() {
                    // Asset params flag a value that names no project file by
                    // going red; every other row stays the neutral label grey.
                    let label_color = if param.kind == rengine::ScriptParamKind::Asset
                        && !param.valid
                    {
                        Color::from_rgba8(220, 84, 84, 255)
                    } else {
                        Color::from_rgba8(148, 162, 180, 255)
                    };
                    ui.label(&param.label, 11.0, label_color);
                    match param.kind {
                        rengine::ScriptParamKind::Bool => {
                            let checked = matches!(param.value.trim(), "true" | "1" | "yes");
                            ui.checkbox(INSPECTOR_SCRIPT_PARAM_CHECK_BASE_ID + index, "", checked);
                        }
                        rengine::ScriptParamKind::Enum => {
                            // A cycle-selector: the button shows the current value and
                            // advances to the next declared option on click, so only
                            // valid enum values can ever be authored.
                            let display = if param.value.trim().is_empty() {
                                "<none>"
                            } else {
                                param.value.as_str()
                            };
                            ui.button(INSPECTOR_SCRIPT_PARAM_ENUM_BASE_ID + index, display);
                        }
                        _ => {
                            ui.text_input(
                                INSPECTOR_SCRIPT_PARAM_TEXT_BASE_ID + index,
                                &param.value,
                                "",
                            );
                        }
                    }
                }
            }

            // Ed1: arbitrary key/value rows on the node's properties map — the
            // only way to author ui_* and anything else with no dedicated
            // widget above. Edited by row index so a mid-rename key doesn't
            // lose its row.
            ui.separator(8.0);
            ui.label(
                "Custom Properties",
                11.0,
                Color::from_rgba8(148, 162, 180, 255),
            );
            for (index, prop) in state.custom_properties.iter().enumerate() {
                ui.row(3);
                ui.text_input(INSPECTOR_CUSTOM_PROP_KEY_BASE_ID + index, &prop.key, "key");
                ui.text_input(
                    INSPECTOR_CUSTOM_PROP_VALUE_BASE_ID + index,
                    &prop.value,
                    "value",
                );
                ui.button(INSPECTOR_CUSTOM_PROP_DELETE_BASE_ID + index, "Delete");
            }
            ui.button(INSPECTOR_CUSTOM_PROP_ADD_ID, "Add Property");

            // A `ui: "repeat"` node's rows are authored as JSON in
            // `ui_repeat_items` (an ordinary property, edited above). That
            // parses to nothing on a typo and a repeater with no rows draws
            // nothing at all, which is indistinguishable from "the template
            // is wrong" — so say what the value actually parsed to.
            if let Some(status) = state.repeat_items_status.as_deref() {
                ui.label(status, 10.0, state.repeat_items_status_color);
            }

            ui.label(
                "Runtime Prefab",
                11.0,
                Color::from_rgba8(148, 162, 180, 255),
            );
            ui.text_input(
                INSPECTOR_NODE_PREFAB_ID,
                &state.runtime_prefab,
                "runtime prefab id",
            );

            if kind.carries_sprite() {
                ui.separator(8.0);
                ui.label(
                    "Texture Path",
                    11.0,
                    Color::from_rgba8(148, 162, 180, 255),
                );
                ui.text_input(
                    INSPECTOR_SPRITE_TEXTURE_ID,
                    &state.sprite_texture_path,
                    "assets/sprites/player.png",
                );
                ui.button(INSPECTOR_SPRITE_BROWSE_IMAGE_ID, "Browse Image...");
                ui.tooltip_with("Browse Image...", TooltipOptions::new().with_delay(0.35));
                if let Some(label) = selected_sprite_label {
                    ui.label(
                        &format!("Selected file: {}", label),
                        10.0,
                        Color::from_rgba8(120, 186, 255, 255),
                    );
                    ui.button(INSPECTOR_SPRITE_ASSIGN_SELECTED_ID, "Use Selected File");
                    ui.tooltip_with("Use Selected File", TooltipOptions::new().with_delay(0.35));
                }
                if !state.sprite_texture_path.trim().is_empty() {
                    ui.button(INSPECTOR_SPRITE_CLEAR_TEXTURE_ID, "Use Placeholder");
                    ui.tooltip_with("Use Placeholder", TooltipOptions::new().with_delay(0.35));
                }
            }

            if kind == SceneNodeKind::Button {
                // The fields that used to be spread across four hand-wired
                // sibling nodes, on the one node that is the button.
                ui.separator(8.0);
                ui.label("Button Text", 11.0, Color::from_rgba8(148, 162, 180, 255));
                ui.text_input(INSPECTOR_BUTTON_TEXT_ID, &state.button_text, "NEW GAME");
                ui.label(
                    "Marker (leading glyph)",
                    11.0,
                    Color::from_rgba8(148, 162, 180, 255),
                );
                ui.text_input(INSPECTOR_BUTTON_MARKER_ID, &state.button_marker, ">");
                ui.label(
                    "Bar Colour (idle)",
                    11.0,
                    Color::from_rgba8(148, 162, 180, 255),
                );
                ui.text_input(
                    INSPECTOR_BUTTON_BAR_COLOR_ID,
                    &state.button_bar_color,
                    "230,178,60,0",
                );
                ui.label(
                    "Bar Colour (hover)",
                    11.0,
                    Color::from_rgba8(148, 162, 180, 255),
                );
                ui.text_input(
                    INSPECTOR_BUTTON_BAR_HOVER_ID,
                    &state.button_bar_hover,
                    "230,178,60,34",
                );
                ui.label(
                    "Tip: the State toggle above the viewport previews hover.",
                    10.0,
                    Color::from_rgba8(120, 186, 255, 255),
                );
            }

            if kind == SceneNodeKind::Camera2d {
                ui.separator(8.0);
                ui.slider(
                    INSPECTOR_CAMERA_ZOOM_ID,
                    "Zoom",
                    state.camera_zoom,
                    0.1,
                    8.0,
                );
                ui.checkbox(
                    INSPECTOR_CAMERA_SHOW_BOUNDS_ID,
                    "Show Bounds",
                    state.camera_show_bounds,
                );
                ui.checkbox(
                    INSPECTOR_CAMERA_USE_SCENE_SIZE_ID,
                    "Use Scene Window Size",
                    state.camera_use_scene_view_size,
                );
                if !state.camera_use_scene_view_size {
                    ui.label(
                        "Camera View Width",
                        11.0,
                        Color::from_rgba8(148, 162, 180, 255),
                    );
                    ui.text_input(
                        INSPECTOR_CAMERA_VIEW_WIDTH_ID,
                        &state.camera_view_width,
                        "960",
                    );
                    ui.label(
                        "Camera View Height",
                        11.0,
                        Color::from_rgba8(148, 162, 180, 255),
                    );
                    ui.text_input(
                        INSPECTOR_CAMERA_VIEW_HEIGHT_ID,
                        &state.camera_view_height,
                        "720",
                    );
                }
                let preview_width = if state.camera_use_scene_view_size {
                    state.scene_window_width.as_str()
                } else {
                    state.camera_view_width.as_str()
                };
                let preview_height = if state.camera_use_scene_view_size {
                    state.scene_window_height.as_str()
                } else {
                    state.camera_view_height.as_str()
                };
                ui.label(
                    &format!("Current preview: {} x {}", preview_width, preview_height),
                    10.0,
                    Color::from_rgba8(148, 162, 180, 255),
                );
            }
        }
    }

    fn apply_inspector_form_response(
        &mut self,
        response: UiResponse,
        state: &mut InspectorFormState,
    ) {
        let selected_sprite_path = self.selected_sprite_source_path();
        let mut changed = false;
        let mut history_entry = None;
        let mut log_messages = Vec::new();
        let mut manual_sprite_texture_for_node = None;
        let mut use_selected_sprite_for_node = None;
        let mut browse_sprite_for_node = None;
        let mut clear_sprite_for_node = None;
        // Picking a script from the manifest seeds its param defaults, which
        // needs the manifest — deferred past the `tab` borrow below.
        let mut attach_script_for_node: Option<(u64, String)> = None;
        let mut open_script_path: Option<String> = None;
        let mut resync_form = false;

        {
            let tab = self.active_scene_tab_mut();
            let previous_state = SceneHistoryEntry::capture(tab);

            if let Some(text) = response.text_for(INSPECTOR_SCENE_NAME_ID) {
                state.scene_name = text.to_string();
                if tab.scene.name != state.scene_name {
                    tab.scene.name = state.scene_name.clone();
                    changed = true;
                }
            }

            if let Some(text) = response.text_for(INSPECTOR_SCENE_WIDTH_ID) {
                state.scene_window_width = text.to_string();
                if let Some(width) = parse_editor_number(&state.scene_window_width, 64.0, 4096.0) {
                    if (tab.scene.view.window_size[0] - width).abs() > f32::EPSILON {
                        tab.scene.view.window_size[0] = width;
                        changed = true;
                    }
                }
            }

            if let Some(text) = response.text_for(INSPECTOR_SCENE_HEIGHT_ID) {
                state.scene_window_height = text.to_string();
                if let Some(height) = parse_editor_number(&state.scene_window_height, 64.0, 4096.0)
                {
                    if (tab.scene.view.window_size[1] - height).abs() > f32::EPSILON {
                        tab.scene.view.window_size[1] = height;
                        changed = true;
                    }
                }
            }

            if let Some(node_id) = tab.selected_node {
                if let Some(node) = tab.scene.node_mut(node_id) {
                    if let Some(text) = response.text_for(INSPECTOR_NODE_NAME_ID) {
                        state.node_name = text.to_string();
                        if node.name != state.node_name {
                            node.name = state.node_name.clone();
                            changed = true;
                        }
                    }

                    if response.was_toggled(INSPECTOR_NODE_VISIBLE_ID) {
                        state.node_visible = !state.node_visible;
                        if node.visible != state.node_visible {
                            node.visible = state.node_visible;
                            changed = true;
                        }
                    }

                    if let (Some(fields), Some(transform)) =
                        (state.transform3d.as_mut(), node.transform3d.as_mut())
                    {
                        for (index, field) in fields.iter_mut().enumerate() {
                            let Some(text) =
                                response.text_for(INSPECTOR_TRANSFORM_3D_BASE_ID + index)
                            else {
                                continue;
                            };
                            *field = text.to_string();
                            let (row, column) = (index / 3, index % 3);
                            let value = match parse_editor_float(field) {
                                Some(value) if value.is_finite() && (row < 2 || value > 0.0) => {
                                    value
                                }
                                _ => continue,
                            };
                            let slot = match row {
                                0 => &mut transform.position[column],
                                1 => &mut transform.rotation[column],
                                _ => &mut transform.size[column],
                            };
                            if *slot != value {
                                *slot = value;
                                changed = true;
                            }
                        }
                    }

                    if let Some(text) = response.text_for(INSPECTOR_NODE_POSITION_X_ID) {
                        state.node_position_x = text.to_string();
                        if let Some(x) = parse_editor_float(&state.node_position_x) {
                            if (node.position[0] - x).abs() > f32::EPSILON {
                                node.position[0] = x;
                                changed = true;
                            }
                        }
                    }

                    if let Some(text) = response.text_for(INSPECTOR_NODE_POSITION_Y_ID) {
                        state.node_position_y = text.to_string();
                        if let Some(y) = parse_editor_float(&state.node_position_y) {
                            if (node.position[1] - y).abs() > f32::EPSILON {
                                node.position[1] = y;
                                changed = true;
                            }
                        }
                    }

                    if let Some(text) = response.text_for(INSPECTOR_NODE_SIZE_WIDTH_ID) {
                        state.node_size_width = text.to_string();
                        if let Some(width) =
                            parse_editor_number(&state.node_size_width, 16.0, 4096.0)
                        {
                            if (node.size[0] - width).abs() > f32::EPSILON {
                                node.size[0] = width;
                                changed = true;
                            }
                        }
                    }

                    if let Some(text) = response.text_for(INSPECTOR_NODE_SIZE_HEIGHT_ID) {
                        state.node_size_height = text.to_string();
                        if let Some(height) =
                            parse_editor_number(&state.node_size_height, 16.0, 4096.0)
                        {
                            if (node.size[1] - height).abs() > f32::EPSILON {
                                node.size[1] = height;
                                changed = true;
                            }
                        }
                    }

                    if let Some(text) = response.text_for(INSPECTOR_NODE_SCRIPT_ID) {
                        state.script_path = text.to_string();
                        if node.script_path != state.script_path {
                            node.script_path = state.script_path.clone();
                            changed = true;
                            resync_form = true;
                        }
                    }

                    // Script picker buttons: attach the chosen manifest script
                    // (default-seeding handled after the borrow) or clear it.
                    for index in 0..state.script_options.len() {
                        if response.was_activated(INSPECTOR_SCRIPT_PICK_BASE_ID + index) {
                            attach_script_for_node =
                                Some((node_id, state.script_options[index].0.clone()));
                        }
                    }
                    if response.was_activated(INSPECTOR_SCRIPT_CLEAR_ID)
                        && !node.script_path.is_empty()
                    {
                        node.script_path.clear();
                        changed = true;
                        resync_form = true;
                    }
                    if response.was_activated(INSPECTOR_SCRIPT_OPEN_ID)
                        && !node.script_path.trim().is_empty()
                    {
                        open_script_path = Some(node.script_path.clone());
                    }

                    // Typed param edits commit straight to `param_<name>` props
                    // (the param name comes from state, so no manifest needed).
                    for index in 0..state.script_params.len() {
                        let key = format!("param_{}", state.script_params[index].name);
                        if let Some(text) =
                            response.text_for(INSPECTOR_SCRIPT_PARAM_TEXT_BASE_ID + index)
                        {
                            state.script_params[index].value = text.to_string();
                            if node.properties.get(&key).map(String::as_str) != Some(text) {
                                node.properties.insert(key, text.to_string());
                                changed = true;
                            }
                        } else if response.was_toggled(INSPECTOR_SCRIPT_PARAM_CHECK_BASE_ID + index)
                        {
                            let now = !matches!(
                                state.script_params[index].value.trim(),
                                "true" | "1" | "yes"
                            );
                            let value = if now { "true" } else { "false" };
                            state.script_params[index].value = value.to_string();
                            node.properties.insert(key, value.to_string());
                            changed = true;
                        } else if response
                            .was_activated(INSPECTOR_SCRIPT_PARAM_ENUM_BASE_ID + index)
                        {
                            let param = &state.script_params[index];
                            let options = &param.options;
                            if !options.is_empty() {
                                let next_idx = options
                                    .iter()
                                    .position(|opt| opt == &param.value)
                                    .map(|i| (i + 1) % options.len())
                                    .unwrap_or(0);
                                let value = options[next_idx].clone();
                                state.script_params[index].value = value.clone();
                                node.properties.insert(key, value);
                                changed = true;
                            }
                        }
                    }

                    // Ed1: free-form property rows. A row's identity is its
                    // index in `state.custom_properties`, not its key, so
                    // renaming a key mid-edit is a remove-old/insert-new on
                    // `node.properties` rather than losing the row.
                    let mut deleted_row = None;
                    for index in 0..state.custom_properties.len() {
                        if response.was_activated(INSPECTOR_CUSTOM_PROP_DELETE_BASE_ID + index) {
                            deleted_row = Some(index);
                            continue;
                        }

                        let old_key = state.custom_properties[index].key.clone();
                        if let Some(text) =
                            response.text_for(INSPECTOR_CUSTOM_PROP_KEY_BASE_ID + index)
                        {
                            let new_key = text.to_string();
                            if new_key != old_key {
                                if !old_key.is_empty() {
                                    node.properties.remove(&old_key);
                                }
                                if !new_key.is_empty() {
                                    let value = state.custom_properties[index].value.clone();
                                    node.properties.insert(new_key.clone(), value);
                                }
                                changed = true;
                            }
                            state.custom_properties[index].key = new_key;
                        }

                        if let Some(text) =
                            response.text_for(INSPECTOR_CUSTOM_PROP_VALUE_BASE_ID + index)
                        {
                            state.custom_properties[index].value = text.to_string();
                            let key = &state.custom_properties[index].key;
                            if !key.is_empty()
                                && node.properties.get(key).map(String::as_str) != Some(text)
                            {
                                node.properties.insert(key.clone(), text.to_string());
                                changed = true;
                            }
                        }
                    }
                    if let Some(index) = deleted_row {
                        let removed = state.custom_properties.remove(index);
                        if !removed.key.is_empty() && node.properties.remove(&removed.key).is_some()
                        {
                            changed = true;
                        }
                    }
                    if response.was_activated(INSPECTOR_CUSTOM_PROP_ADD_ID) {
                        state.custom_properties.push(CustomPropertyEntry::default());
                    }

                    if let Some(text) = response.text_for(INSPECTOR_NODE_PREFAB_ID) {
                        state.runtime_prefab = text.to_string();
                        if node.runtime_prefab != state.runtime_prefab {
                            node.runtime_prefab = state.runtime_prefab.clone();
                            changed = true;
                        }
                    }

                    if node.kind == SceneNodeKind::Sprite {
                        if let Some(text) = response.text_for(INSPECTOR_SPRITE_TEXTURE_ID) {
                            state.sprite_texture_path = text.to_string();
                            if node.asset_alias != state.sprite_texture_path {
                                node.asset_alias = state.sprite_texture_path.clone();
                                changed = true;
                                if !state.sprite_texture_path.trim().is_empty() {
                                    manual_sprite_texture_for_node =
                                        Some((node_id, state.sprite_texture_path.clone()));
                                }
                            }
                        }

                        if response.was_activated(INSPECTOR_SPRITE_ASSIGN_SELECTED_ID) {
                            use_selected_sprite_for_node = Some(node_id);
                        }

                        if response.was_activated(INSPECTOR_SPRITE_BROWSE_IMAGE_ID) {
                            browse_sprite_for_node = Some(node_id);
                        }

                        if response.was_activated(INSPECTOR_SPRITE_CLEAR_TEXTURE_ID)
                            && !node.asset_alias.is_empty()
                        {
                            clear_sprite_for_node = Some(node_id);
                        }
                    }

                    if node.kind == SceneNodeKind::Button {
                        // Each field is an ordinary property under the hood —
                        // the typed widget just saves authors from
                        // remembering the key. An emptied field removes the
                        // property rather than storing "", so an unauthored
                        // bar stays genuinely unauthored (and so invisible).
                        for (id, key, current) in [
                            (INSPECTOR_BUTTON_TEXT_ID, "ui_text", &mut state.button_text),
                            (
                                INSPECTOR_BUTTON_MARKER_ID,
                                "ui_marker",
                                &mut state.button_marker,
                            ),
                            (
                                INSPECTOR_BUTTON_BAR_COLOR_ID,
                                "ui_bar_color",
                                &mut state.button_bar_color,
                            ),
                            (
                                INSPECTOR_BUTTON_BAR_HOVER_ID,
                                "ui_bar_color_hover",
                                &mut state.button_bar_hover,
                            ),
                        ] {
                            if let Some(text) = response.text_for(id) {
                                *current = text.to_string();
                                let trimmed = current.trim();
                                let updated = if trimmed.is_empty() {
                                    node.properties.remove(key).is_some()
                                } else {
                                    node.properties
                                        .insert(key.to_string(), trimmed.to_string())
                                        .as_deref()
                                        != Some(trimmed)
                                };
                                changed |= updated;
                            }
                        }
                    }

                    if node.kind == SceneNodeKind::Camera2d {
                        if let Some(zoom) = response.value_for(INSPECTOR_CAMERA_ZOOM_ID) {
                            let zoom = zoom.max(0.1);
                            state.camera_zoom = zoom;
                            if (node.camera_zoom() - zoom).abs() > f32::EPSILON {
                                node.set_camera_zoom(zoom);
                                changed = true;
                            }
                        }

                        if response.was_toggled(INSPECTOR_CAMERA_SHOW_BOUNDS_ID) {
                            state.camera_show_bounds = !state.camera_show_bounds;
                            if node.camera_show_bounds() != state.camera_show_bounds {
                                node.set_camera_show_bounds(state.camera_show_bounds);
                                changed = true;
                            }
                        }

                        if response.was_toggled(INSPECTOR_CAMERA_USE_SCENE_SIZE_ID) {
                            state.camera_use_scene_view_size = !state.camera_use_scene_view_size;
                            if node.camera_use_scene_view_size() != state.camera_use_scene_view_size
                            {
                                node.set_camera_use_scene_view_size(
                                    state.camera_use_scene_view_size,
                                );
                                changed = true;
                            }
                        }

                        if let Some(text) = response.text_for(INSPECTOR_CAMERA_VIEW_WIDTH_ID) {
                            state.camera_view_width = text.to_string();
                            if let Some(width) =
                                parse_editor_number(&state.camera_view_width, 64.0, 4096.0)
                            {
                                let mut view_size = node.camera_view_size();
                                if (view_size[0] - width).abs() > f32::EPSILON {
                                    view_size[0] = width;
                                    node.set_camera_view_size(view_size);
                                    changed = true;
                                }
                            }
                        }

                        if let Some(text) = response.text_for(INSPECTOR_CAMERA_VIEW_HEIGHT_ID) {
                            state.camera_view_height = text.to_string();
                            if let Some(height) =
                                parse_editor_number(&state.camera_view_height, 64.0, 4096.0)
                            {
                                let mut view_size = node.camera_view_size();
                                if (view_size[1] - height).abs() > f32::EPSILON {
                                    view_size[1] = height;
                                    node.set_camera_view_size(view_size);
                                    changed = true;
                                }
                            }
                        }
                    }
                }
            }

            if changed {
                history_entry = Some(previous_state);
                tab.mark_dirty();
            }
        }

        if let Some(history_entry) = history_entry {
            self.active_scene_tab_mut().push_undo_entry(history_entry);
        }

        if let Some((node_id, path)) = attach_script_for_node {
            if self.attach_script_to_node(node_id, path) {
                resync_form = true;
            }
        }

        if let Some(path) = open_script_path {
            self.open_script_in_os(&path);
        }

        if let Some(node_id) = use_selected_sprite_for_node {
            if let Some(path) = &selected_sprite_path {
                let texture_changed = self.set_node_sprite_texture_path(node_id, path);
                let alias_changed = self.seed_node_asset_alias_from_path(node_id, path);

                if texture_changed || alias_changed {
                    log_messages.push(format!(
                        "Assigned sprite texture from {}",
                        self.display_path(path)
                    ));
                }

                resync_form = true;
            }
        }

        if let Some((node_id, stored_path)) = manual_sprite_texture_for_node {
            let resolved_path = self.resolve_stored_path(&stored_path);
            if resolved_path.is_file() && is_supported_sprite_path(&resolved_path) {
                if self.set_node_sprite_texture_path(node_id, &resolved_path) {
                    resync_form = true;
                }
            }
        }

        if let Some(node_id) = browse_sprite_for_node {
            if self.choose_sprite_for_node(node_id).is_some() {
                resync_form = true;
            }
        }

        if let Some(node_id) = clear_sprite_for_node {
            if self.clear_node_sprite_texture_path(node_id) {
                log_messages.push("Sprite reverted to placeholder preview".to_string());
                resync_form = true;
            }
        }

        if resync_form {
            state.sync_from_editor(self);
        }

        for message in log_messages {
            self.push_log(message);
        }
    }

    /// Attach a manifest script to a node and seed any param defaults the node
    /// doesn't already carry. Reads the manifest first (immutable) then mutates
    /// the node (mutable) to keep the borrows disjoint.
    fn attach_script_to_node(&mut self, node_id: u64, path: String) -> bool {
        let defaults: Vec<(String, String)> = self
            .script_manifest
            .as_ref()
            .and_then(|m| m.script(&path))
            .map(|def| {
                def.params
                    .iter()
                    .map(|p| (format!("param_{}", p.name), p.default.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let tab = self.active_scene_tab_mut();
        let Some(node) = tab.scene.node_mut(node_id) else {
            return false;
        };
        let mut changed = node.script_path != path;
        node.script_path = path;
        for (key, default) in defaults {
            if !node.properties.contains_key(&key) {
                node.properties.insert(key, default);
                changed = true;
            }
        }
        if changed {
            tab.mark_dirty();
        }
        changed
    }
}

fn extract_editor_hints(root: &Value) -> HashMap<String, JsonFieldHint> {
    let mut hints = HashMap::new();
    let Some(meta) = root.get("__editor") else {
        return hints;
    };
    let Some(fields) = meta.get("fields") else {
        return hints;
    };
    let Some(map) = fields.as_object() else {
        return hints;
    };

    for (pointer, spec) in map {
        let Some(spec_obj) = spec.as_object() else {
            continue;
        };
        let min = spec_obj
            .get("min")
            .and_then(|v| v.as_f64())
            .map(|v| v as f32);
        let max = spec_obj
            .get("max")
            .and_then(|v| v.as_f64())
            .map(|v| v as f32);
        let step = spec_obj
            .get("step")
            .and_then(|v| v.as_f64())
            .map(|v| v as f32);
        let slider = spec_obj
            .get("widget")
            .and_then(|v| v.as_str())
            .map(|widget| widget.eq_ignore_ascii_case("slider"));
        hints.insert(
            pointer.to_string(),
            JsonFieldHint {
                min,
                max,
                step,
                slider,
            },
        );
    }

    hints
}

fn build_generic_json_fields(
    root: &Value,
    hints: &HashMap<String, JsonFieldHint>,
) -> Vec<GenericJsonField> {
    let mut fields = Vec::new();
    collect_json_fields(root, "", "", hints, &mut fields);
    fields
}

fn collect_json_fields(
    value: &Value,
    pointer: &str,
    display_path: &str,
    hints: &HashMap<String, JsonFieldHint>,
    out: &mut Vec<GenericJsonField>,
) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_unstable();
            for key in keys {
                if pointer.is_empty() && key == "__editor" {
                    continue;
                }
                let Some(child) = map.get(key) else {
                    continue;
                };
                let child_pointer = format!("{}/{}", pointer, escape_json_pointer_token(key));
                let child_display = if display_path.is_empty() {
                    key.to_string()
                } else {
                    format!("{}.{}", display_path, key)
                };
                collect_json_fields(child, &child_pointer, &child_display, hints, out);
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                let child_pointer = format!("{}/{}", pointer, index);
                let child_display = format!("{}[{}]", display_path, index);
                collect_json_fields(child, &child_pointer, &child_display, hints, out);
            }
        }
        Value::String(text) => {
            out.push(make_generic_json_field(
                pointer,
                display_path,
                GenericJsonFieldKind::String,
                text.clone(),
                hints.get(pointer).copied().unwrap_or_default(),
            ));
        }
        Value::Number(number) => {
            out.push(make_generic_json_field(
                pointer,
                display_path,
                GenericJsonFieldKind::Number,
                number.to_string(),
                hints.get(pointer).copied().unwrap_or_default(),
            ));
        }
        Value::Bool(flag) => {
            out.push(make_generic_json_field(
                pointer,
                display_path,
                GenericJsonFieldKind::Bool,
                if *flag { "true" } else { "false" }.to_string(),
                hints.get(pointer).copied().unwrap_or_default(),
            ));
        }
        Value::Null => {
            out.push(make_generic_json_field(
                pointer,
                display_path,
                GenericJsonFieldKind::Null,
                "null".to_string(),
                hints.get(pointer).copied().unwrap_or_default(),
            ));
        }
    }
}

fn make_generic_json_field(
    pointer: &str,
    display_path: &str,
    kind: GenericJsonFieldKind,
    text: String,
    hint: JsonFieldHint,
) -> GenericJsonField {
    let label = if display_path.is_empty() {
        "<root>".to_string()
    } else {
        display_path.to_string()
    };
    let section = display_path
        .rfind('.')
        .map(|idx| display_path[..idx].to_string())
        .unwrap_or_else(|| "Root".to_string());
    let hash = hash_string(pointer);
    let text_input_id = INSPECTOR_JSON_TEXT_INPUT_BASE_ID + (hash % 8_000);
    let slider_id = INSPECTOR_JSON_SLIDER_BASE_ID + (hash % 8_000);
    let checkbox_id = INSPECTOR_JSON_CHECKBOX_BASE_ID + (hash % 8_000);
    let parsed_value = text.trim().parse::<f32>().ok();

    let slider_range = if kind == GenericJsonFieldKind::Number {
        let use_slider = hint.slider.unwrap_or(true);
        if use_slider {
            if let (Some(min), Some(max)) = (hint.min, hint.max) {
                Some((min.min(max), max.max(min)))
            } else if let Some(v) = parsed_value {
                Some(guess_slider_range(v))
            } else {
                Some((-1.0, 1.0))
            }
        } else {
            None
        }
    } else {
        None
    };

    GenericJsonField {
        pointer: pointer.to_string(),
        label,
        section,
        kind,
        text,
        parse_error: None,
        slider_range,
        slider_step: hint.step,
        text_input_id,
        slider_id,
        checkbox_id,
    }
}

fn generic_json_widget_count(state: &GenericJsonFormState) -> usize {
    let mut count = 6;
    if state.load_error.is_some() {
        return count + 1;
    }
    let mut last_section: Option<&str> = None;
    for field in &state.fields {
        if last_section != Some(field.section.as_str()) {
            count += 2;
            last_section = Some(field.section.as_str());
        }
        count += 3;
        if field.kind == GenericJsonFieldKind::Bool {
            count += 1;
        }
        if field.slider_range.is_some() {
            count += 1;
        }
        if field.parse_error.is_some() {
            count += 1;
        }
    }
    count
}

fn parse_scalar_text(text: &str, kind: GenericJsonFieldKind) -> Result<Value, String> {
    match kind {
        GenericJsonFieldKind::String => Ok(Value::String(text.to_string())),
        GenericJsonFieldKind::Number => {
            let value = text
                .trim()
                .parse::<f64>()
                .map_err(|_| "Expected a number".to_string())?;
            Ok(Value::from(value))
        }
        GenericJsonFieldKind::Bool => match text.trim().to_ascii_lowercase().as_str() {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err("Expected true or false".to_string()),
        },
        GenericJsonFieldKind::Null => {
            if text.trim().eq_ignore_ascii_case("null") {
                Ok(Value::Null)
            } else {
                Err("Expected null".to_string())
            }
        }
    }
}

fn set_json_pointer_scalar(root: &mut Value, pointer: &str, value: Value) -> bool {
    if pointer.is_empty() {
        *root = value;
        return true;
    }
    if let Some(slot) = root.pointer_mut(pointer) {
        *slot = value;
        true
    } else {
        false
    }
}

fn escape_json_pointer_token(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn hash_string(value: &str) -> usize {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish() as usize
}

fn guess_slider_range(value: f32) -> (f32, f32) {
    if value.abs() <= 1.0 {
        (-1.0, 1.0)
    } else if value.abs() <= 10.0 {
        if value >= 0.0 {
            (0.0, 20.0)
        } else {
            (-20.0, 0.0)
        }
    } else {
        let span = (value.abs() * 2.0).max(10.0);
        if value >= 0.0 {
            (0.0, span)
        } else {
            (-span, 0.0)
        }
    }
}

fn format_float_for_editor(value: f32) -> String {
    if (value.round() - value).abs() < 0.000_1 {
        format!("{:.0}", value)
    } else {
        format!("{:.4}", value)
    }
}

fn inspector_form_top(panel: PanelRect) -> f32 {
    let inner = panel.inset(PANEL_PADDING);
    inner.top() - 134.0
}

fn inspector_form_height(panel: PanelRect) -> f32 {
    let inner = panel.inset(PANEL_PADDING);
    (inspector_form_top(panel) - inner.y).max(0.0)
}

/// Resolve the typed-param rows for a node's attached script from the manifest,
/// pre-filling each with the node's authored `param_<name>` value or the
/// schema default. Empty when the script isn't in the manifest.
///
/// `resolves` is the project-tree check for `Asset` params: an asset value is
/// valid only when a file actually exists where it points. The engine cannot
/// know the project at manifest time, so this is the editor's side of the
/// contract (`ScriptParamKind::Asset`).
fn build_script_params(
    manifest: Option<&rengine::ScriptManifest>,
    script_path: &str,
    properties: &HashMap<String, String>,
    resolves: impl Fn(&str) -> bool,
) -> Vec<ScriptParamEntry> {
    let Some(def) = manifest.and_then(|m| m.script(script_path.trim())) else {
        return Vec::new();
    };
    def.params
        .iter()
        .map(|p| {
            let key = format!("param_{}", p.name);
            let value = properties
                .get(&key)
                .cloned()
                .unwrap_or_else(|| p.default.clone());
            let valid = p.kind != rengine::ScriptParamKind::Asset
                || value.trim().is_empty()
                || resolves(value.trim());
            ScriptParamEntry {
                name: p.name.clone(),
                label: p.display_label().to_string(),
                kind: p.kind,
                value,
                options: p.options.clone(),
                valid,
            }
        })
        .collect()
}

/// Every property on the node except `param_<name>` (shown under Script
/// Parameters), sorted by key so row order is stable across syncs instead of
/// following `HashMap` iteration order.
fn build_custom_properties(properties: &HashMap<String, String>) -> Vec<CustomPropertyEntry> {
    let mut rows: Vec<CustomPropertyEntry> = properties
        .iter()
        .filter(|(key, _)| !key.starts_with("param_"))
        .map(|(key, value)| CustomPropertyEntry {
            key: key.clone(),
            value: value.clone(),
        })
        .collect();
    rows.sort_by(|a, b| a.key.cmp(&b.key));
    rows
}

fn inspector_form_widget_count(
    state: &InspectorFormState,
    selected_sprite_label: Option<&str>,
) -> usize {
    let mut count = 7;

    if let Some(kind) = state.selected_node_kind {
        count += 18;
        if state.transform3d.is_some() {
            count += 6;
        }

        // Script picker buttons (one per manifest script + a Clear button) and
        // two widgets (label + editor) per typed param row.
        if !state.script_options.is_empty() {
            count += state.script_options.len() + 1;
        }
        if !state.script_path.trim().is_empty() {
            count += 1;
        }
        if !state.script_params.is_empty() {
            count += 1 + state.script_params.len() * 2;
        }

        // Custom-property section: separator + label + one "Add" button,
        // plus 3 widgets (key, value, delete) per row.
        count += 2 + 1 + state.custom_properties.len() * 3;

        if kind.carries_sprite() {
            count += 6;
            if selected_sprite_label.is_some() {
                count += 2;
            }
            if !state.sprite_texture_path.trim().is_empty() {
                count += 1;
            }
        }

        if kind == SceneNodeKind::Camera2d {
            count += 5;
            if !state.camera_use_scene_view_size {
                count += 4;
            }
        }
    }

    count
}

pub(crate) fn make_file_browser_ui() -> Ui {
    make_inspector_ui()
}

pub(crate) fn is_file_browser_text_input(id: usize) -> bool {
    matches!(id, FILE_FILTER_INPUT_ID)
}

pub(crate) fn is_inspector_text_input(id: usize) -> bool {
    matches!(
        id,
        INSPECTOR_SCENE_NAME_ID
            | INSPECTOR_SCENE_WIDTH_ID
            | INSPECTOR_SCENE_HEIGHT_ID
            | INSPECTOR_NODE_NAME_ID
            | INSPECTOR_NODE_SCRIPT_ID
            | INSPECTOR_NODE_PREFAB_ID
            | INSPECTOR_NODE_POSITION_X_ID
            | INSPECTOR_NODE_POSITION_Y_ID
            | INSPECTOR_NODE_SIZE_WIDTH_ID
            | INSPECTOR_NODE_SIZE_HEIGHT_ID
            | INSPECTOR_SPRITE_TEXTURE_ID
            | INSPECTOR_BUTTON_TEXT_ID
            | INSPECTOR_BUTTON_MARKER_ID
            | INSPECTOR_BUTTON_BAR_COLOR_ID
            | INSPECTOR_BUTTON_BAR_HOVER_ID
            | INSPECTOR_CAMERA_VIEW_WIDTH_ID
            | INSPECTOR_CAMERA_VIEW_HEIGHT_ID
    ) || (INSPECTOR_TRANSFORM_3D_BASE_ID..INSPECTOR_TRANSFORM_3D_BASE_ID + 9).contains(&id)
         || (INSPECTOR_JSON_TEXT_INPUT_BASE_ID..INSPECTOR_JSON_SLIDER_BASE_ID).contains(&id)
        || (INSPECTOR_SCRIPT_PARAM_TEXT_BASE_ID..INSPECTOR_SCRIPT_PARAM_CHECK_BASE_ID).contains(&id)
        || (INSPECTOR_CUSTOM_PROP_KEY_BASE_ID..INSPECTOR_CUSTOM_PROP_DELETE_BASE_ID).contains(&id)
}

pub(crate) fn make_inspector_ui() -> Ui {
    let mut ui = Ui::default();
    let style = ui.style_mut();
    style.text_size = 12.0;
    style.spacing = 6.0;
    style.text_input_bg = Color::from_rgba8(29, 36, 44, 240);
    style.text_input_focused_bg = Color::from_rgba8(54, 84, 124, 255);
    style.text_input_text_color = Color::from_rgba8(234, 238, 242, 255);
    style.text_input_placeholder_color = Color::from_rgba8(118, 130, 146, 255);
    style.button_bg = Color::from_rgba8(38, 46, 58, 240);
    style.button_focused_bg = Color::from_rgba8(66, 116, 132, 255);
    style.button_pressed_bg = Color::from_rgba8(88, 146, 162, 255);
    style.button_text_color = Color::from_rgba8(228, 234, 240, 255);
    style.checkbox_bg = Color::from_rgba8(36, 42, 52, 255);
    style.checkbox_checked_bg = Color::from_rgba8(82, 156, 170, 255);
    style.slider_track_color = Color::from_rgba8(36, 42, 52, 255);
    style.slider_fill_color = Color::from_rgba8(88, 146, 162, 255);
    style.slider_thumb_color = Color::from_rgba8(236, 241, 246, 255);
    style.panel_bg = Color::new(0.0, 0.0, 0.0, 0.0);
    ui
}

fn parse_editor_float(text: &str) -> Option<f32> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }

    text.parse::<f32>().ok()
}

fn parse_editor_number(text: &str, min: f32, max: f32) -> Option<f32> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }

    text.parse::<f32>().ok().map(|value| value.clamp(min, max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeat_items_status_reports_rows_precedence_and_bad_json() {
        let props = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<HashMap<String, String>>()
        };

        // Not a repeater: nothing to say.
        assert!(repeat_items_status(&props(&[("ui", "rect")])).0.is_none());

        // Authored rows are counted.
        let (status, _) = repeat_items_status(&props(&[
            ("ui", "repeat"),
            ("ui_repeat_items", r#"[{"a":"1"},{"a":"2"}]"#),
        ]));
        assert!(
            status.as_deref().is_some_and(|s| s.contains("2 authored")),
            "got {status:?}"
        );

        // With a source too, the status must say the runtime overrides them —
        // otherwise the authored rows read as what ships.
        let (status, _) = repeat_items_status(&props(&[
            ("ui", "repeat"),
            ("ui_repeat_items", r#"[{"a":"1"}]"#),
            ("ui_repeat_source", "standings"),
        ]));
        assert!(
            status
                .as_deref()
                .is_some_and(|s| s.contains("overridden") && s.contains("standings")),
            "got {status:?}"
        );

        // Bad JSON is called out rather than silently drawing nothing.
        let (status, _) = repeat_items_status(&props(&[
            ("ui", "repeat"),
            ("ui_repeat_items", "not json"),
        ]));
        assert!(
            status.as_deref().is_some_and(|s| s.contains("not a JSON array")),
            "got {status:?}"
        );

        // Neither items nor source: the node draws nothing, say so.
        let (status, _) = repeat_items_status(&props(&[("ui", "repeat")]));
        assert!(
            status.as_deref().is_some_and(|s| s.contains("draws nothing")),
            "got {status:?}"
        );
    }

    #[test]
    fn build_custom_properties_excludes_params_and_sorts_by_key() {
        let mut properties = HashMap::new();
        properties.insert("ui_color".to_string(), "255,200,0".to_string());
        properties.insert("ui_anchor".to_string(), "bottom".to_string());
        // Script params have their own dedicated editor and must not double up
        // as free-form rows.
        properties.insert("param_speed".to_string(), "5".to_string());

        let rows = build_custom_properties(&properties);

        assert_eq!(
            rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
            vec!["ui_anchor", "ui_color"]
        );
        assert_eq!(rows[0].value, "bottom");
        assert_eq!(rows[1].value, "255,200,0");
    }

    #[test]
    fn build_custom_properties_is_empty_when_only_params_present() {
        let mut properties = HashMap::new();
        properties.insert("param_kind".to_string(), "Rare".to_string());

        assert!(build_custom_properties(&properties).is_empty());
    }
}
