use super::*;

pub(crate) const VIEWPORT_GRID_STEP: f32 = 32.0;
const VIEWPORT_GIZMO_AXIS_LENGTH: f32 = 56.0;
const VIEWPORT_GIZMO_AXIS_THICKNESS: f32 = 10.0;
const VIEWPORT_GIZMO_CENTER_SIZE: f32 = 16.0;
const VIEWPORT_GIZMO_TIP_SIZE: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewportTranslateHandle {
    Plane,
    AxisX,
    AxisY,
}

#[derive(Clone, Copy)]
pub(crate) struct ViewportTranslateGizmo {
    pub(crate) center: Vec2,
    pub(crate) plane_rect: PanelRect,
    pub(crate) x_axis_rect: PanelRect,
    pub(crate) y_axis_rect: PanelRect,
}

impl ViewportTranslateGizmo {
    pub(crate) fn hit_test(self, point: Vec2) -> Option<ViewportTranslateHandle> {
        if self.x_axis_rect.contains(point) {
            Some(ViewportTranslateHandle::AxisX)
        } else if self.y_axis_rect.contains(point) {
            Some(ViewportTranslateHandle::AxisY)
        } else if self.plane_rect.contains(point) {
            Some(ViewportTranslateHandle::Plane)
        } else {
            None
        }
    }
}

impl RengineNativeEditor {
    pub(crate) fn draw_shell(&mut self, engine: &Engine, frame: &mut Frame) {
        let layout = ShellLayout::new(engine, &self.panel_layout);
        let colors = editor_theme_colors(self.editor_theme);
        frame.clear_color = colors.window_bg;

        // Must happen before `frame.canvas(0)` borrows the frame: this needs
        // `&mut self`, and `draw_viewport` below only gets `&self` once the
        // canvas borrow is live.
        self.rebuild_ui_preview_if_needed(engine);
        // The scene-animation player: (re)start the selected clip on the
        // preview world and sample it at the transport's clock. Same `&mut
        // self`-before-canvas constraint as the rebuild above.
        self.apply_animation_preview();

        if self.scene_is_3d() {
            self.render_world_3d(frame, layout.viewport);
        }

        let canvas = frame.canvas(0);

        draw_panel(canvas, layout.top_bar, colors.top_bar_bg);
        draw_panel(canvas, layout.files, colors.panel_bg);
        draw_panel(canvas, layout.hierarchy, colors.panel_bg);
        draw_panel(canvas, layout.inspector, colors.panel_bg);
        draw_panel(canvas, layout.center, colors.panel_bg);
        draw_panel(canvas, layout.bottom, colors.panel_bg);
        draw_panel(canvas, layout.viewport, colors.viewport_bg);
        if let Some(rect) = layout.files_resize {
            draw_resize_handle(canvas, rect);
        }
        if let Some(rect) = layout.hierarchy_resize {
            draw_resize_handle(canvas, rect);
        }
        if let Some(rect) = layout.inspector_resize {
            draw_resize_handle(canvas, rect);
        }
        if let Some(rect) = layout.bottom_resize {
            draw_resize_handle(canvas, rect);
        }

        let mut tooltip_targets = Vec::new();
        self.draw_top_bar(canvas, layout.top_bar, &mut tooltip_targets);
        self.draw_scene_tabs(canvas, layout.scene_tabs, &mut tooltip_targets);
        self.draw_project_browser(
            canvas,
            layout.files,
            layout.files_open,
            &mut tooltip_targets,
        );
        self.draw_scene_hierarchy(
            canvas,
            layout.hierarchy,
            layout.hierarchy_open,
            &mut tooltip_targets,
        );
        self.draw_inspector(
            canvas,
            layout.inspector,
            layout.inspector_open,
            &mut tooltip_targets,
        );
        self.draw_bottom_panel(
            canvas,
            layout.bottom,
            layout.bottom_tabs,
            layout.bottom_content,
            layout.bottom_open,
            &mut tooltip_targets,
        );
        self.draw_viewport(engine, canvas, layout.viewport);
        self.canvas_tooltip_targets = tooltip_targets;
    }

    /// Rebuild `self.ui_preview` from the active tab's authored JSON, but
    /// only when the tab or its content actually changed since the last
    /// build. `edit_revision` is bumped by every `mark_dirty`, so
    /// `(tab_id, edit_revision)` is a cheap staleness check — running the
    /// document through the real scene pipeline every frame would be wasted
    /// work for a viewport that isn't being edited.
    ///
    /// Keyed on `tab_id` rather than the tab *index*: opening a scene over
    /// the fresh untitled tab replaces slot 0 in place, and both the empty
    /// scene and the loaded one sit at index 0 with edit_revision 0 — an
    /// index-keyed check saw no change and kept previewing the empty scene,
    /// so an opened scene rendered as nothing but node boxes.
    fn rebuild_ui_preview_if_needed(&mut self, engine: &Engine) {
        if self.scene_is_3d() {
            self.ui_preview = None;
            self.ui_preview_key = None;
            return;
        }
        // Texture loading is async, so the pack is built first and its
        // resolved-alias count joins the key: the first build after a scene
        // opens usually resolves nothing, and without this the preview would
        // stay stuck on that texture-less build even once the sprites land.
        let assets = self.preview_asset_pack(engine);
        let key = (
            self.active_scene_tab().tab_id,
            self.active_scene_tab().edit_revision,
            self.resolved_preview_texture_count(engine),
        );
        if self.ui_preview_key == Some(key) {
            return;
        }
        let path = self
            .active_scene_tab()
            .scene_path
            .clone()
            .unwrap_or_else(|| PathBuf::from("<untitled>"));
        // A scene carries its own project's palette: it is opened by path, and
        // that path is routinely outside the directory the editor was launched
        // from. Without this, opening Formula R's race scene from the rengine
        // checkout resolved every `{chalk}` against rengine's own themeless
        // manifest and previewed as white boxes.
        self.adopt_project_for_scene(&path);
        let json = self.active_scene_tab_mut().cached_scene_json().to_string();
        self.ui_preview = build_ui_preview_world(&path, &json, &assets);
        self.ui_preview_key = Some(key);
        if let Some(world) = &mut self.ui_preview {
            let pictures = self.preview_pictures.iter();
            world.set_sprite_aliases(pictures.map(|(alias, id)| (alias.as_str(), *id)));
        }
        if self.ui_preview.is_none() {
            self.push_log(format!(
                "UI preview: could not build a preview for {} (falling back to node boxes)",
                self.display_path(&path)
            ));
        }
    }

    /// Apply the selected scene animation to the preview world at the
    /// transport's clock, so the viewport shows the authored motion live.
    ///
    /// (Re)starts the clip on the world only when the transport asks for it or
    /// when the world does not have it running — a replay every frame would
    /// re-capture each target's *current* transform as its rest state and
    /// offset values would drift. The one-shot replay restores the authored
    /// rest, then `apply_animations` writes the clip at the clocked time.
    fn apply_animation_preview(&mut self) {
        let Some(idx) = self.anim_selected_clip else {
            return;
        };
        let Some(clip) = self.active_scene_tab().scene.animations.get(idx).cloned() else {
            return;
        };
        let Some(world) = self.ui_preview.as_mut() else {
            return;
        };
        if self.anim_needs_replay || !world.is_animation_playing(&clip.id) {
            world.play_animation(&clip.id, 0.0);
            self.anim_needs_replay = false;
        }
        world.apply_animations(animation_apply_time(&clip, self.anim_preview_time));
    }

    /// The time the preview draw advances on: the animation transport's clock
    /// while a clip is selected (so the bob/sway/u-vertex animation and the
    /// scene clips share one timeline), else `0.0` — a screenshot still.
    fn animation_draw_time(&self) -> f32 {
        if self.anim_selected_clip.is_some() {
            self.anim_preview_time
        } else {
            0.0
        }
    }

    /// The textures the preview can resolve, keyed by the `asset_alias` each
    /// sprite node authored.
    ///
    /// `compile_prefabs` treats an unresolvable alias as a hard error that
    /// fails the whole scene, so before this the preview used an empty pack
    /// and *any* sprite-bearing scene previewed as nothing but node boxes.
    /// Requests anything not loaded yet, so the texture is there to preview
    /// on a later frame (loading is async).
    fn preview_asset_pack(&self, engine: &Engine) -> AssetPack {
        let mut assets = AssetPack::default();
        for node in &self.active_scene_tab().scene.nodes {
            let alias = node.asset_alias.trim();
            if alias.is_empty() {
                continue;
            }
            for candidate in preview_texture_candidates(alias) {
                for resolved in self.preview_texture_roots(&candidate) {
                    if let Some(texture) = engine.loaded_texture(&resolved) {
                        assets.add_texture(alias, texture);
                        break;
                    }
                    if resolved.is_file() && is_supported_sprite_path(&resolved) {
                        engine.request_texture(&resolved);
                        break;
                    }
                }
            }
        }
        assets
    }

    /// How many of this scene's sprite aliases currently resolve to a loaded
    /// texture. Part of the preview cache key — it changes as async texture
    /// loads land, which is what triggers the rebuild that shows them.
    fn resolved_preview_texture_count(&self, engine: &Engine) -> usize {
        self.active_scene_tab()
            .scene
            .nodes
            .iter()
            .filter(|node| {
                let alias = node.asset_alias.trim();
                !alias.is_empty()
                    && preview_texture_candidates(alias).iter().any(|candidate| {
                        self.preview_texture_roots(candidate)
                            .iter()
                            .any(|resolved| engine.loaded_texture(resolved).is_some())
                    })
            })
            .count()
    }

    /// Where a scene's `candidate` asset path might live, in priority order.
    ///
    /// The scene's own project comes first: the editor's `workspace_root` is
    /// whatever project is open, which is not necessarily the repo the scene
    /// file belongs to (rengine's editor opening a scene from a game repo is
    /// the normal case), and a scene's assets sit beside the scene.
    fn preview_texture_roots(&self, candidate: &str) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(scene_dir) = self
            .active_scene_tab()
            .scene_path
            .as_deref()
            .and_then(Path::parent)
        {
            // `scenes/foo.scene.json` -> try the project root beside `scenes/`
            // before the directory itself, since assets are conventionally a
            // sibling of the scenes directory rather than inside it.
            if let Some(project_root) = scene_dir.parent() {
                roots.push(project_root.join(candidate));
            }
            roots.push(scene_dir.join(candidate));
        }
        roots.push(self.resolve_stored_path(candidate));
        roots
    }

    fn draw_top_bar(
        &self,
        canvas: &mut Canvas,
        rect: PanelRect,
        tooltip_targets: &mut Vec<CanvasTooltipTarget>,
    ) {
        let colors = editor_theme_colors(self.editor_theme);
        let window_buttons = self.top_bar_window_buttons(rect);
        for (label, button_rect) in self.top_bar_menu_buttons(rect) {
            draw_button(canvas, button_rect, label, false, true, tooltip_targets);
        }
        for (label, button_rect) in &window_buttons {
            draw_button(canvas, *button_rect, label, false, true, tooltip_targets);
        }

        let scene_label = self.active_scene_tab().tab_label();
        let scene_path = self
            .active_scene_tab()
            .scene_path
            .as_ref()
            .map(|path| self.display_path(path))
            .unwrap_or_else(|| "unsaved scene".to_string());
        let header_row = PanelRect::new(rect.x, rect.y + 28.0, rect.w, 18.0);
        let meta_row = PanelRect::new(rect.x, rect.y + 8.0, rect.w, 18.0);

        let branch_size = 11.0;
        let branch_label = self.branch_name.as_str();
        let (branch_width, _) = canvas.measure_text(branch_label, branch_size);
        let right_block_x = window_buttons
            .first()
            .map(|(_, rect)| rect.x - 10.0)
            .unwrap_or(rect.right() - PANEL_PADDING);
        let branch_rect = PanelRect::new(
            right_block_x - (branch_width + 18.0),
            rect.y + 6.0,
            branch_width + 18.0,
            22.0,
        );

        // Constrain the scene title so it does not overlap the right-side
        // window buttons (Refresh / Quit).
        canvas.text_aligned(
            right_block_x - 10.0,
            text_baseline_in_rect(canvas, header_row, 16.0),
            &scene_label,
            16.0,
            colors.title_text,
            TextAlign::Right,
        );

        canvas.rect(
            branch_rect.x,
            branch_rect.y,
            branch_rect.w,
            branch_rect.h,
            colors.badge_bg,
        );
        draw_outline(canvas, branch_rect, colors.badge_border);
        canvas.text_aligned(
            branch_rect.x + branch_rect.w * 0.5,
            text_baseline_in_rect(canvas, branch_rect, branch_size),
            branch_label,
            branch_size,
            colors.badge_text,
            TextAlign::Center,
        );
        canvas.text_aligned(
            branch_rect.x - 10.0,
            text_baseline_in_rect(canvas, meta_row, 12.0),
            &scene_path,
            12.0,
            colors.meta_text,
            TextAlign::Right,
        );
    }

    fn draw_scene_tabs(
        &self,
        canvas: &mut Canvas,
        rect: PanelRect,
        tooltip_targets: &mut Vec<CanvasTooltipTarget>,
    ) {
        for (index, button_rect) in self.scene_tab_buttons(rect) {
            draw_button(
                canvas,
                button_rect,
                &self.scene_tabs[index].tab_label(),
                self.active_scene_tab == index,
                true,
                tooltip_targets,
            );
        }
    }

    fn draw_project_browser(
        &self,
        canvas: &mut Canvas,
        panel: PanelRect,
        open: bool,
        tooltip_targets: &mut Vec<CanvasTooltipTarget>,
    ) {
        let toggle_rect = panel_toggle_rect(panel);
        draw_button(
            canvas,
            toggle_rect,
            panel_toggle_label(DockPanelKind::Files, open),
            false,
            true,
            tooltip_targets,
        );

        if !open {
            return;
        }

        let inner = panel.inset(PANEL_PADDING);
        for (label, rect) in project_browser_nav_buttons(panel) {
            draw_button(canvas, rect, label, false, true, tooltip_targets);
        }
        draw_fitted_text_left(
            canvas,
            PanelRect::new(
                inner.x,
                inner.top() - 24.0,
                (toggle_rect.x - inner.x - 8.0).max(0.0),
                20.0,
            ),
            "Files",
            18.0,
            Color::WHITE,
            tooltip_targets,
        );
        draw_fitted_text_left(
            canvas,
            project_browser_root_label_rect(panel),
            &self.project_browser_root_label(),
            11.0,
            Color::from_rgba8(148, 162, 180, 255),
            tooltip_targets,
        );

        if let Some(issue) = &self.project_issue {
            draw_fitted_text_left(
                canvas,
                project_browser_issue_label_rect(panel),
                issue,
                10.0,
                Color::from_rgba8(236, 140, 140, 255),
                tooltip_targets,
            );
            for (label, rect) in project_browser_recovery_buttons(panel) {
                draw_button(canvas, rect, label, false, true, tooltip_targets);
            }
        }

        let filter = self.file_browser_form.filter.trim().to_ascii_lowercase();
        let list_rect = project_browser_list_rect(panel);
        canvas.line(
            list_rect.x,
            list_rect.top(),
            list_rect.right(),
            list_rect.top(),
            1.0,
            Color::from_rgba8(40, 50, 62, 255),
        );
        let lines =
            flattened_project_tree(&self.project_tree, &self.collapsed_project_paths, &filter);
        canvas.push_clip(list_rect.x, list_rect.y, list_rect.w, list_rect.h);
        if !filter.is_empty() && !project_tree_matches_filter(&self.project_tree, &filter) {
            draw_list_text(
                list_rect.x,
                list_line_rect(list_rect, 0, self.project_scroll),
                canvas,
                "No files match the current filter.",
                12.0,
                Color::from_rgba8(148, 162, 180, 255),
            );
        } else {
            for (index, line) in lines.iter().enumerate() {
                let line_rect = list_line_rect(list_rect, index, self.project_scroll);
                if line_rect.y > list_rect.top() || line_rect.top() < list_rect.y {
                    continue;
                }

                let selected = self
                    .selected_project_path
                    .as_ref()
                    .is_some_and(|path| path == &line.entry.path);
                if selected {
                    canvas.rect(
                        line_rect.x,
                        line_rect.y,
                        (line_rect.w - SCROLLBAR_WIDTH - 4.0).max(0.0),
                        line_rect.h,
                        Color::from_rgba8(44, 82, 122, 220),
                    );
                }

                let toggle_x = line_rect.x + 6.0 + line.depth as f32 * TREE_INDENT;
                let marker = if line.entry.is_dir {
                    if line.entry.children.is_empty() {
                        "-"
                    } else if line.is_collapsed {
                        "+"
                    } else {
                        "-"
                    }
                } else {
                    "-"
                };
                let marker_color = if line.entry.is_dir {
                    Color::from_rgba8(214, 220, 232, 255)
                } else {
                    Color::from_rgba8(120, 130, 142, 255)
                };
                draw_list_text(toggle_x, line_rect, canvas, marker, 12.0, marker_color);
                draw_list_text(
                    toggle_x + 14.0,
                    line_rect,
                    canvas,
                    &line.entry.name,
                    12.0,
                    if line.entry.is_dir {
                        Color::from_rgba8(214, 220, 232, 255)
                    } else {
                        Color::from_rgba8(168, 178, 194, 255)
                    },
                );
            }
        }
        canvas.pop_clip();
        draw_scrollbar(canvas, list_rect, lines.len(), self.project_scroll);
    }

    fn draw_scene_hierarchy(
        &self,
        canvas: &mut Canvas,
        panel: PanelRect,
        open: bool,
        tooltip_targets: &mut Vec<CanvasTooltipTarget>,
    ) {
        let toggle_rect = panel_toggle_rect(panel);
        draw_button(
            canvas,
            toggle_rect,
            panel_toggle_label(DockPanelKind::Hierarchy, open),
            false,
            true,
            tooltip_targets,
        );

        if !open {
            return;
        }

        let inner = panel.inset(PANEL_PADDING);
        let header_rect = scene_hierarchy_header_rect(panel);
        if !self.active_scene_tab().has_selection() {
            canvas.rect(
                header_rect.x,
                header_rect.y,
                (toggle_rect.x - header_rect.x - 8.0).max(0.0),
                header_rect.h,
                Color::from_rgba8(44, 82, 122, 168),
            );
        }
        draw_fitted_text_left(
            canvas,
            PanelRect::new(
                inner.x,
                inner.top() - 24.0,
                (toggle_rect.x - inner.x - 8.0).max(0.0),
                20.0,
            ),
            "Scene",
            18.0,
            Color::WHITE,
            tooltip_targets,
        );

        canvas.text(
            inner.x,
            inner.top() - 38.0,
            &format!("{} node(s)", self.active_scene_tab().scene.nodes.len()),
            12.0,
            Color::from_rgba8(148, 162, 180, 255),
        );

        let has_selection = self.active_scene_tab().has_selection();
        for (label, rect, enabled) in hierarchy_action_buttons(panel, has_selection) {
            draw_button(canvas, rect, label, false, enabled, tooltip_targets);
        }

        let list_rect = scene_hierarchy_list_rect(panel);
        canvas.line(
            list_rect.x,
            list_rect.top(),
            list_rect.right(),
            list_rect.top(),
            1.0,
            Color::from_rgba8(40, 50, 62, 255),
        );
        let lines = self.scene_node_lines();
        canvas.push_clip(list_rect.x, list_rect.y, list_rect.w, list_rect.h);
        if lines.is_empty() {
            draw_list_text(
                list_rect.x,
                list_line_rect(list_rect, 0, self.hierarchy_scroll),
                canvas,
                "Scene is empty.",
                12.0,
                Color::from_rgba8(148, 162, 180, 255),
            );
        } else {
            for (index, line) in lines.iter().enumerate() {
                let line_rect = list_line_rect(list_rect, index, self.hierarchy_scroll);
                if line_rect.y > list_rect.top() || line_rect.top() < list_rect.y {
                    continue;
                }

                if self.active_scene_tab().is_node_selected(line.node_id) {
                    canvas.rect(
                        line_rect.x,
                        line_rect.y,
                        (line_rect.w - SCROLLBAR_WIDTH - 4.0).max(0.0),
                        line_rect.h,
                        if self.active_scene_tab().selected_node == Some(line.node_id) {
                            Color::from_rgba8(44, 82, 122, 220)
                        } else {
                            Color::from_rgba8(36, 64, 96, 180)
                        },
                    );
                }

                let toggle_x = line_rect.x + 6.0 + line.depth as f32 * TREE_INDENT;
                let marker = if line.has_children {
                    if line.is_collapsed {
                        "+"
                    } else {
                        "-"
                    }
                } else {
                    "-"
                };
                let marker_color = if line.has_children {
                    Color::from_rgba8(214, 220, 232, 255)
                } else {
                    Color::from_rgba8(120, 130, 142, 255)
                };
                draw_list_text(toggle_x, line_rect, canvas, marker, 12.0, marker_color);
                draw_list_text(
                    toggle_x + 14.0,
                    line_rect,
                    canvas,
                    &line.label,
                    12.0,
                    Color::from_rgba8(214, 220, 232, 255),
                );
            }
        }
        canvas.pop_clip();
        draw_scrollbar(canvas, list_rect, lines.len(), self.hierarchy_scroll);
    }

    fn draw_inspector(
        &self,
        canvas: &mut Canvas,
        panel: PanelRect,
        open: bool,
        tooltip_targets: &mut Vec<CanvasTooltipTarget>,
    ) {
        let toggle_rect = panel_toggle_rect(panel);
        draw_button(
            canvas,
            toggle_rect,
            panel_toggle_label(DockPanelKind::Inspector, open),
            false,
            true,
            tooltip_targets,
        );

        if !open {
            return;
        }

        let inner = panel.inset(PANEL_PADDING);
        draw_fitted_text_left(
            canvas,
            PanelRect::new(
                inner.x,
                inner.top() - 24.0,
                (toggle_rect.x - inner.x - 8.0).max(0.0),
                20.0,
            ),
            "Properties",
            18.0,
            Color::WHITE,
            tooltip_targets,
        );

        canvas.text(
            inner.x,
            inner.top() - 40.0,
            &format!("Scene: {}", self.active_scene_tab().display_name()),
            12.0,
            Color::from_rgba8(214, 220, 232, 255),
        );
        canvas.text(
            inner.x,
            inner.top() - 58.0,
            &format!(
                "Window: {:.0} x {:.0}",
                self.active_scene_tab().scene.view.window_size[0],
                self.active_scene_tab().scene.view.window_size[1]
            ),
            12.0,
            Color::from_rgba8(148, 162, 180, 255),
        );

        let details_top = inner.top() - 94.0;
        if let Some(node_id) = self.active_scene_tab().selected_node {
            if let Some(node) = self.active_scene_tab().scene.node(node_id) {
                let selection_count = self.active_scene_tab().selection_count();
                let mut lines = vec![format!("Selected node {}", node.id)];
                if selection_count > 1 {
                    lines.push(format!("{} nodes selected", selection_count));
                }
                lines.push(if node.transform3d.is_some() {
                    node.kind.label().to_string()
                } else {
                    format!(
                    "{}   pos {:.0}, {:.0}   size {:.0} x {:.0}",
                    node.kind.label(),
                    node.position[0],
                    node.position[1],
                    node.size[0],
                    node.size[1]
                )
                });

                for (index, line) in lines.iter().enumerate() {
                    canvas.text(
                        inner.x,
                        details_top - index as f32 * 18.0,
                        line,
                        12.0,
                        if index == 0 {
                            Color::from_rgba8(236, 241, 246, 255)
                        } else {
                            Color::from_rgba8(176, 186, 202, 255)
                        },
                    );
                }
            }
        } else {
            canvas.text(
                inner.x,
                details_top,
                "Scene properties",
                12.0,
                Color::from_rgba8(148, 162, 180, 255),
            );
        }
    }

    fn draw_bottom_panel(
        &mut self,
        canvas: &mut Canvas,
        panel: PanelRect,
        tabs_rect: PanelRect,
        content_rect: PanelRect,
        open: bool,
        tooltip_targets: &mut Vec<CanvasTooltipTarget>,
    ) {
        draw_button(
            canvas,
            panel_toggle_rect(panel),
            panel_toggle_label(DockPanelKind::Bottom, open),
            false,
            true,
            tooltip_targets,
        );

        if !open {
            return;
        }

        for (tab, rect) in self.bottom_tab_buttons(tabs_rect) {
            draw_button(
                canvas,
                rect,
                tab.label(),
                self.bottom_tab == tab,
                true,
                tooltip_targets,
            );
        }

        canvas.push_clip(
            content_rect.x,
            content_rect.y,
            content_rect.w,
            content_rect.h,
        );

        match self.bottom_tab {
            BottomTab::Activity => {
                for (index, line) in self.activity_log.iter().rev().enumerate() {
                    let line_rect = list_line_rect(content_rect, index, self.bottom_scroll);
                    if line_rect.y > content_rect.top() || line_rect.top() < content_rect.y {
                        continue;
                    }
                    draw_list_text(
                        line_rect.x,
                        line_rect,
                        canvas,
                        line,
                        12.0,
                        Color::from_rgba8(176, 186, 202, 255),
                    );
                }
            }
            BottomTab::Validation => {
                if self.validation_issues.is_empty() {
                    let line_rect = list_line_rect(content_rect, 0, self.bottom_scroll);
                    draw_list_text(
                        line_rect.x,
                        line_rect,
                        canvas,
                        "No validation issues in the active scene.",
                        12.0,
                        Color::from_rgba8(120, 196, 140, 255),
                    );
                }
                for (index, issue) in self.validation_issues.iter().enumerate() {
                    let line_rect = list_line_rect(content_rect, index, self.bottom_scroll);
                    if line_rect.y > content_rect.top() || line_rect.top() < content_rect.y {
                        continue;
                    }
                    let color = if issue.is_error {
                        Color::from_rgba8(224, 108, 108, 255)
                    } else {
                        Color::from_rgba8(224, 184, 108, 255)
                    };
                    draw_list_text(line_rect.x, line_rect, canvas, &issue.text, 12.0, color);
                }
            }
            BottomTab::SceneJson => {
                let bottom_scroll = self.bottom_scroll;
                let scene_json = self.scene_json_preview_text();
                for (index, line) in scene_json.lines().enumerate() {
                    let line_rect = list_line_rect(content_rect, index, bottom_scroll);
                    if line_rect.y > content_rect.top() || line_rect.top() < content_rect.y {
                        continue;
                    }
                    draw_list_text(
                        line_rect.x,
                        line_rect,
                        canvas,
                        line,
                        12.0,
                        Color::from_rgba8(176, 186, 202, 255),
                    );
                }
            }
            BottomTab::Anims => self.draw_anims_tab(canvas, content_rect, tooltip_targets),
            BottomTab::Audio => self.draw_audio_tab(canvas, content_rect, tooltip_targets),
        }

        canvas.pop_clip();
        let line_count = match self.bottom_tab {
            BottomTab::Activity => self.activity_log.len(),
            BottomTab::Validation => self.validation_issues.len().max(1),
            BottomTab::SceneJson => self.scene_json_preview_line_count(),
            BottomTab::Anims => self.anims_tab_line_count(),
            BottomTab::Audio => 1,
        };
        draw_scrollbar(canvas, content_rect, line_count, self.bottom_scroll);
    }

    /// The Anims tab: transport on top (Play/Pause, time readout, scrub bar),
    /// then one row per clip (click to select), then the selected clip's
    /// tracks as display-only lines. The viewport previews the selected clip
    /// live via `apply_animation_preview`.
    fn draw_anims_tab(
        &self,
        canvas: &mut Canvas,
        content_rect: PanelRect,
        tooltip_targets: &mut Vec<CanvasTooltipTarget>,
    ) {
        let clips = self.active_scene_tab().scene.animations.clone();
        if clips.is_empty() {
            draw_list_text(
                content_rect.x + PANEL_PADDING,
                PanelRect::new(content_rect.x, content_rect.y, content_rect.w, LINE_HEIGHT),
                canvas,
                "No animation clips in this scene.",
                12.0,
                Color::from_rgba8(120, 196, 140, 255),
            );
            return;
        }

        let (play, scrub, list) = anims_transport_layout(content_rect);
        let dark = Color::from_rgba8(32, 40, 50, 255);
        let amber = Color::from_rgba8(230, 178, 86, 255);
        let steel = Color::from_rgba8(148, 162, 180, 255);
        let selected_clip = self.anim_selected_clip.and_then(|i| clips.get(i));

        draw_button(
            canvas,
            play,
            if self.anim_playing { "Pause" } else { "Play" },
            self.anim_playing,
            true,
            tooltip_targets,
        );

        // The transport draws whether or not a clip is selected, so the Play
        // button always has visible state to answer to: an empty track with a
        // "nothing selected" readout is feedback, not silence.
        let time_label = match selected_clip {
            Some(clip) => format!(
                "{:.2}s / {:.2}s   {}",
                self.anim_preview_time,
                clip.duration,
                if clip.looping { "LOOP" } else { "ONCE" },
            ),
            None => "no clip selected — click a clip, or Play picks the first".to_string(),
        };
        canvas.text(play.right() + 12.0, content_rect.y + 14.0, &time_label, 12.0, steel);

        // The scrub bar: a track with a filled lead (empty until a clip runs).
        canvas.rect(scrub.x, scrub.y, scrub.w, scrub.h, dark);
        if let Some(clip) = selected_clip {
            if clip.duration > 0.0 {
                let frac = (self.anim_preview_time / clip.duration).clamp(0.0, 1.0);
                canvas.rect(scrub.x, scrub.y, scrub.w * frac, scrub.h, amber);
            }
        }

        for (i, clip) in clips.iter().enumerate() {
            let line_rect = list_line_rect(list, i, self.bottom_scroll);
            if line_rect.y > content_rect.top() || line_rect.top() < content_rect.y {
                continue;
            }
            if Some(i) == self.anim_selected_clip {
                canvas.rect(
                    line_rect.x,
                    line_rect.y,
                    line_rect.w,
                    line_rect.h,
                    Color::from_rgba8(45, 60, 78, 255),
                );
            }
            draw_list_text(
                line_rect.x + PANEL_PADDING,
                line_rect,
                canvas,
                &anim_clip_label(clip),
                12.0,
                if Some(i) == self.anim_selected_clip {
                    amber
                } else {
                    steel
                },
            );
        }

        if let Some(clip) = selected_clip {
            let track_start = clips.len();
            for (j, track) in clip.tracks.iter().enumerate() {
                let line_rect = list_line_rect(list, track_start + j, self.bottom_scroll);
                if line_rect.y > content_rect.top() || line_rect.top() < content_rect.y {
                    continue;
                }
                let label = format!(
                    "   → {}  ·  {}  ·  {} kf",
                    track.target,
                    track.property.label(),
                    track.keyframes.len()
                );
                draw_list_text(line_rect.x + PANEL_PADDING, line_rect, canvas, &label, 11.0, steel);
            }
        }
    }

    /// Lines the Anims tab scrolls: the clips plus the selected clip's tracks.
    pub(crate) fn anims_tab_line_count(&self) -> usize {
        let clips = self.active_scene_tab().scene.animations.clone();
        if clips.is_empty() {
            return 1;
        }
        let tracks = self
            .anim_selected_clip
            .and_then(|i| clips.get(i))
            .map_or(0, |c| c.tracks.len());
        clips.len() + tracks
    }

    /// The active tab's zoom: its explicit one, or the fit for this panel.
    pub(crate) fn viewport_zoom(&self, viewport: PanelRect) -> f32 {
        let tab = self.active_scene_tab();
        viewport_zoom_for(tab.viewport_zoom, tab.scene.view.window_size, viewport)
    }

    fn draw_viewport(&self, engine: &Engine, canvas: &mut Canvas, viewport: PanelRect) {
        if self.scene_is_3d() {
            self.draw_viewport_3d(engine, canvas, viewport);
            return;
        }
        let pan = self.active_scene_tab().viewport_pan;
        let zoom = self.viewport_zoom(viewport);
        let selection_bounds = scene_nodes_bounds(
            self.active_scene_tab()
                .scene
                .nodes
                .iter()
                .filter(|node| self.active_scene_tab().is_node_selected(node.id)),
        );
        let selection_gizmo =
            selection_bounds.map(|bounds| selection_translate_gizmo(bounds, viewport, pan, zoom));
        canvas.push_clip(viewport.x, viewport.y, viewport.w, viewport.h);
        draw_grid(canvas, viewport, pan);

        // Ed3: run the authored `ui_*` tree through the engine's own
        // resolve/draw pipeline so the viewport shows what the game actually
        // renders, under the node boxes/gizmos/guides drawn below. The root
        // reference rect is the scene's design resolution centred on the
        // scene origin — the same point `viewport_node_rect` anchors node
        // boxes to, via `scene_to_screen`.
        if let Some(world) = &self.ui_preview {
            let size = self.active_scene_tab().scene.view.window_size;
            let center = scene_to_screen_zoomed([0.0, 0.0], viewport, pan, zoom);
            let root = (
                center.x - size[0] * 0.5,
                center.y - size[1] * 0.5,
                size[0],
                size[1],
            );
            // ponytail: time = 0.0 — a live clock would make ui_bob_*/
            // ui_sway_* authored nodes judder while just sitting in the
            // editor. A play/pause preview clock is separate work.
            // `{key}` placeholders resolve against the project manifest's
            // palette and fonts (`preview_bindings`). A project without a
            // manifest binds nothing and they stay literal, which still
            // degrades safely — see resolve_ui_rect's unwrap_or(0.0) and the
            // ui_visible literal check in data2d.rs.
            //
            // Interaction state: a node's hover/focus colours (ui_color_hover,
            // ui_color_focus) are otherwise invisible while authoring, since
            // the base colour is often deliberately transparent — a selection
            // bar authored as alpha-0 base + amber hover looks like nothing at
            // all in the viewport. Applying the toggle to the *selected* node
            // makes those states inspectable without running the game.
            let preview_state_handle = self
                .preview_interaction_state
                .and_then(|_| self.active_scene_tab().selected_node)
                .and_then(|id| world.find_by_editor_id(id));
            world.set_hovered(
                preview_state_handle
                    .filter(|_| self.preview_interaction_state == Some(PreviewInteraction::Hover)),
            );
            world.set_focus(
                preview_state_handle
                    .filter(|_| self.preview_interaction_state == Some(PreviewInteraction::Focus)),
            );

            // Line heights are font metrics, so they can only be measured once
            // there is a canvas — hence per-draw rather than at load.
            let mut bindings = self.preview_bindings.clone();
            bind_authored_line_heights(world, canvas, &self.preview_fonts, &mut bindings);
            let draw_time = self.animation_draw_time();
            canvas.push_scale(center.x, center.y, zoom);
            world.draw_to_canvas_in_with_bindings(canvas, root, draw_time, &bindings);

            // Leave no interaction state behind: hit-testing reads the same
            // world, and a node stuck "hovered" would misreport next frame.
            world.set_hovered(None);
            world.set_focus(None);
            draw_outline(
                canvas,
                PanelRect::new(root.0, root.1, root.2, root.3),
                Color::from_rgba8(90, 118, 138, 160),
            );
            canvas.pop_scale();
        }

        // The polygon being drawn: the outline so far, and a dot per point.
        // Without it the tool is invisible — you would be clicking into a
        // viewport that gives no sign it is collecting anything.
        if let Some(draft) = self.polygon_draft.as_ref() {
            let screen: Vec<(f32, f32)> = draft
                .iter()
                .map(|p| {
                    let v = scene_to_screen_zoomed(*p, viewport, pan, zoom);
                    (v.x, v.y)
                })
                .collect();
            let ink = Color::from_rgba8(232, 168, 72, 235);
            if screen.len() >= 2 {
                canvas.polyline(&screen, 2.0, ink);
                // Close the loop faintly, so the shape reads as the area it
                // will become rather than as an open path.
                if screen.len() >= 3 {
                    let (a, b) = (screen[screen.len() - 1], screen[0]);
                    canvas.line(a.0, a.1, b.0, b.1, 1.0, Color::from_rgba8(232, 168, 72, 110));
                }
            }
            for (x, y) in &screen {
                canvas.rect(x - 3.0, y - 3.0, 6.0, 6.0, ink);
            }
        }

        if let Some(bounds) = selection_bounds {
            let selection_rect = scene_bounds_rect(bounds, viewport, pan, zoom);
            let selection_center = selection_rect.center();
            let guide_color = if self.active_scene_tab().viewport_drag.is_some() {
                Color::from_rgba8(132, 212, 224, 180)
            } else {
                Color::from_rgba8(88, 156, 176, 140)
            };
            canvas.line(
                selection_center.x,
                viewport.y,
                selection_center.x,
                viewport.top(),
                1.0,
                guide_color,
            );
            canvas.line(
                viewport.x,
                selection_center.y,
                viewport.right(),
                selection_center.y,
                1.0,
                guide_color,
            );
            canvas.rect(
                selection_center.x - 2.0,
                selection_center.y - 2.0,
                4.0,
                4.0,
                guide_color,
            );
            if self.active_scene_tab().selection_count() > 1 {
                draw_outline(canvas, selection_rect, Color::from_rgba8(88, 168, 186, 180));
            }
        }

        for node in self
            .active_scene_tab()
            .scene
            .nodes
            .iter()
            .filter(|node| node.visible)
        {
            if node.kind == SceneNodeKind::Camera2d && node.camera_show_bounds() {
                let preview_size = if node.camera_use_scene_view_size() {
                    self.active_scene_tab().scene.view.window_size
                } else {
                    node.camera_view_size()
                };
                let camera_zoom = node.camera_zoom().max(0.1);
                let rect = viewport_node_rect(
                    viewport,
                    node.position,
                    [
                        preview_size[0] / camera_zoom,
                        preview_size[1] / camera_zoom,
                    ],
                    pan,
                    zoom,
                );
                canvas.rect(
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    Color::new(0.2, 0.48, 0.52, 0.12),
                );
                draw_outline(
                    canvas,
                    rect,
                    if self.active_scene_tab().selected_node == Some(node.id) {
                        Color::from_rgba8(107, 210, 214, 255)
                    } else if self.active_scene_tab().is_node_selected(node.id) {
                        Color::from_rgba8(94, 170, 192, 255)
                    } else {
                        Color::from_rgba8(72, 163, 166, 255)
                    },
                );
            }
        }

        for node in self
            .active_scene_tab()
            .scene
            .nodes
            .iter()
            .filter(|node| node.visible)
        {
            let rect = self.node_viewport_rect(node, viewport, pan);
            let sprite_texture = if node.kind == SceneNodeKind::Sprite {
                self.sprite_preview_texture(engine, node)
            } else {
                None
            };
            // A ui_* node is already drawn by the real preview above; painting
            // its opaque box/labels on top would just hide it again. Skip
            // fill and labels for it, but keep the selection outline — that's
            // the one thing the preview draw can't show.
            let ui_authored = self.ui_preview.is_some() && is_ui_authored_node(node);

            if !ui_authored {
                if let Some(texture) = sprite_texture {
                    canvas.rect(
                        rect.x,
                        rect.y,
                        rect.w,
                        rect.h,
                        Color::from_rgba8(20, 26, 32, 255),
                    );
                    canvas.image(texture, rect.x, rect.y, rect.w, rect.h);
                } else {
                    canvas.rect(rect.x, rect.y, rect.w, rect.h, node_fill_color(node.kind));
                }
            }

            draw_outline(
                canvas,
                rect,
                if self.active_scene_tab().selected_node == Some(node.id) {
                    Color::from_rgba8(247, 214, 93, 255)
                } else if self.active_scene_tab().is_node_selected(node.id) {
                    Color::from_rgba8(116, 196, 210, 255)
                } else {
                    Color::from_rgba8(36, 44, 52, 255)
                },
            );

            if ui_authored {
                // Preview already drew this node; nothing more to paint.
            } else if sprite_texture.is_none() {
                canvas.text_aligned(
                    rect.x + rect.w * 0.5,
                    text_baseline_in_rect(
                        canvas,
                        PanelRect::new(rect.x, rect.y + rect.h * 0.5, rect.w, rect.h * 0.5),
                        12.0,
                    ),
                    node.kind.short_label(),
                    12.0,
                    Color::WHITE,
                    TextAlign::Center,
                );
                canvas.text_aligned(
                    rect.x + rect.w * 0.5,
                    text_baseline_in_rect(
                        canvas,
                        PanelRect::new(rect.x, rect.y, rect.w, rect.h * 0.5),
                        11.0,
                    ),
                    &node.name,
                    11.0,
                    Color::from_rgba8(224, 229, 236, 255),
                    TextAlign::Center,
                );
            } else if self.active_scene_tab().is_node_selected(node.id) && rect.h >= 18.0 {
                let label_rect = PanelRect::new(rect.x, rect.y, rect.w, 18.0);
                canvas.rect(
                    label_rect.x,
                    label_rect.y,
                    label_rect.w,
                    label_rect.h,
                    Color::new(0.02, 0.03, 0.05, 0.7),
                );
                canvas.text_aligned(
                    label_rect.x + label_rect.w * 0.5,
                    text_baseline_in_rect(canvas, label_rect, 11.0),
                    &node.name,
                    11.0,
                    if self.active_scene_tab().selected_node == Some(node.id) {
                        Color::from_rgba8(238, 242, 246, 255)
                    } else {
                        Color::from_rgba8(214, 226, 236, 255)
                    },
                    TextAlign::Center,
                );
            }
        }

        if self.active_scene_tab().scene.nodes.is_empty() {
            canvas.text_aligned(
                viewport.center().x,
                text_baseline_in_rect(
                    canvas,
                    PanelRect::new(viewport.x, viewport.center().y - 16.0, viewport.w, 32.0),
                    20.0,
                ),
                "Empty scene",
                20.0,
                Color::from_rgba8(214, 220, 232, 255),
                TextAlign::Center,
            );
        }

        if let Some(gizmo) = selection_gizmo {
            let hovered_handle = gizmo.hit_test(engine.mouse_screen_pos());
            let active_handle =
                self.active_scene_tab()
                    .viewport_drag
                    .as_ref()
                    .map(|drag| match drag.constraint {
                        ViewportDragConstraint::Free => ViewportTranslateHandle::Plane,
                        ViewportDragConstraint::AxisX => ViewportTranslateHandle::AxisX,
                        ViewportDragConstraint::AxisY => ViewportTranslateHandle::AxisY,
                    });

            let x_color = viewport_gizmo_handle_color(
                active_handle == Some(ViewportTranslateHandle::AxisX),
                hovered_handle == Some(ViewportTranslateHandle::AxisX),
                Color::from_rgba8(224, 112, 92, 255),
            );
            let y_color = viewport_gizmo_handle_color(
                active_handle == Some(ViewportTranslateHandle::AxisY),
                hovered_handle == Some(ViewportTranslateHandle::AxisY),
                Color::from_rgba8(116, 204, 126, 255),
            );
            let plane_color = viewport_gizmo_handle_color(
                active_handle == Some(ViewportTranslateHandle::Plane),
                hovered_handle == Some(ViewportTranslateHandle::Plane),
                Color::from_rgba8(92, 188, 214, 255),
            );

            canvas.line(
                gizmo.center.x,
                gizmo.center.y,
                gizmo.x_axis_rect.right(),
                gizmo.center.y,
                2.0,
                x_color,
            );
            canvas.line(
                gizmo.center.x,
                gizmo.center.y,
                gizmo.center.x,
                gizmo.y_axis_rect.top(),
                2.0,
                y_color,
            );
            canvas.rect(
                gizmo.x_axis_rect.right() - VIEWPORT_GIZMO_TIP_SIZE,
                gizmo.center.y - VIEWPORT_GIZMO_TIP_SIZE * 0.5,
                VIEWPORT_GIZMO_TIP_SIZE,
                VIEWPORT_GIZMO_TIP_SIZE,
                x_color,
            );
            canvas.rect(
                gizmo.center.x - VIEWPORT_GIZMO_TIP_SIZE * 0.5,
                gizmo.y_axis_rect.top() - VIEWPORT_GIZMO_TIP_SIZE,
                VIEWPORT_GIZMO_TIP_SIZE,
                VIEWPORT_GIZMO_TIP_SIZE,
                y_color,
            );
            canvas.rect(
                gizmo.plane_rect.x,
                gizmo.plane_rect.y,
                gizmo.plane_rect.w,
                gizmo.plane_rect.h,
                Color::new(plane_color.r, plane_color.g, plane_color.b, 0.28),
            );
            draw_outline(canvas, gizmo.plane_rect, plane_color);
        }

        if self.active_scene_tab().viewport_drag.is_some() {
            let drag_label = match self.active_scene_tab().viewport_drag.as_ref() {
                Some(ViewportDrag {
                    constraint: ViewportDragConstraint::AxisX,
                    ..
                }) => "Move X",
                Some(ViewportDrag {
                    constraint: ViewportDragConstraint::AxisY,
                    ..
                }) => "Move Y",
                _ => "Move XY",
            };
            let snap_label = if viewport_snap_enabled(engine) {
                format!(
                    "{}  Snap {:.0}px  Shift: free move",
                    drag_label, VIEWPORT_GRID_STEP
                )
            } else {
                format!(
                    "{}  Free move  Release Shift for {:.0}px snap",
                    drag_label, VIEWPORT_GRID_STEP
                )
            };
            canvas.text(
                viewport.x + 12.0,
                viewport.y + 18.0,
                &snap_label,
                11.0,
                Color::from_rgba8(168, 186, 202, 255),
            );
        }

        if let Some(box_selection) = self.active_scene_tab().viewport_box_selection.as_ref() {
            let rect = PanelRect::new(
                box_selection
                    .pointer_origin
                    .x
                    .min(box_selection.pointer_current.x),
                box_selection
                    .pointer_origin
                    .y
                    .min(box_selection.pointer_current.y),
                (box_selection.pointer_current.x - box_selection.pointer_origin.x).abs(),
                (box_selection.pointer_current.y - box_selection.pointer_origin.y).abs(),
            );
            if rect.w > 0.0 || rect.h > 0.0 {
                canvas.rect(
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    Color::from_rgba8(82, 146, 188, 48),
                );
                draw_outline(canvas, rect, Color::from_rgba8(116, 196, 210, 255));
            }
        }

        canvas.pop_clip();

        // Viewport toolbar overlay — drawn outside the clip so it's always visible
        let toolbar_rect = viewport_toolbar_rect(viewport);
        canvas.rect(
            toolbar_rect.x,
            toolbar_rect.y,
            toolbar_rect.w,
            toolbar_rect.h,
            Color::from_rgba8(18, 22, 28, 210),
        );
        canvas.line(
            toolbar_rect.x,
            toolbar_rect.y,
            toolbar_rect.right(),
            toolbar_rect.y,
            1.0,
            Color::from_rgba8(48, 56, 70, 255),
        );
        let mut tooltip_targets_toolbar = Vec::new();
        for (label, rect) in viewport_toolbar_buttons(viewport, self.preview_interaction_state) {
            draw_button(
                canvas,
                rect,
                label,
                false,
                true,
                &mut tooltip_targets_toolbar,
            );
        }

        let snap_on = viewport_snap_enabled(engine);
        let snap_label = if snap_on {
            "Snap: On"
        } else {
            "Snap: Off (Shift)"
        };
        let snap_color = if snap_on {
            Color::from_rgba8(116, 196, 142, 200)
        } else {
            Color::from_rgba8(200, 148, 80, 200)
        };
        canvas.text_aligned(
            toolbar_rect.right() - PANEL_PADDING,
            text_baseline_in_rect(canvas, toolbar_rect, 11.0),
            snap_label,
            11.0,
            snap_color,
            TextAlign::Right,
        );
    }

    pub(crate) fn draw_popup_menu(
        &self,
        engine: &Engine,
        canvas: &mut Canvas,
        tooltip_targets: &mut Vec<CanvasTooltipTarget>,
    ) {
        let Some(menu) = self.popup_menu.as_ref() else {
            return;
        };

        let actions = self.popup_menu_actions(&menu.kind);
        let labels: Vec<String> = actions
            .iter()
            .map(|action| self.popup_action_label(action))
            .collect();
        let window_rect = editor_window_rect(engine);
        let rect = popup_menu_rect(
            menu,
            labels.len(),
            popup_menu_width(labels.iter().map(String::as_str)),
            window_rect,
        );
        draw_panel(canvas, rect, Color::from_rgba8(22, 28, 35, 252));
        draw_outline(canvas, rect, Color::from_rgba8(72, 88, 102, 255));

        for (index, (action, label)) in actions.iter().zip(labels.iter()).enumerate() {
            let item_rect = popup_menu_item_rect(rect, index);
            draw_button(
                canvas,
                item_rect,
                label,
                self.popup_action_active(action),
                true,
                tooltip_targets,
            );
        }
    }

    pub(crate) fn draw_canvas_tooltip(
        &mut self,
        canvas: &mut Canvas,
        engine: &Engine,
        tooltip_targets: &[CanvasTooltipTarget],
    ) {
        let mouse = engine.mouse_screen_pos();
        let hovered = tooltip_targets
            .iter()
            .rev()
            .find(|target| target.rect.contains(mouse));

        if let Some(target) = hovered {
            match &mut self.canvas_tooltip_hover {
                Some(state) if state.key == target.key => {
                    state.elapsed += engine.dt();
                }
                Some(state) => {
                    state.key = target.key.clone();
                    state.elapsed = 0.0;
                }
                None => {
                    self.canvas_tooltip_hover = Some(CanvasTooltipHoverState {
                        key: target.key.clone(),
                        elapsed: 0.0,
                    });
                }
            }
        } else {
            self.canvas_tooltip_hover = None;
            return;
        }

        let Some(state) = &self.canvas_tooltip_hover else {
            return;
        };
        if state.elapsed < CANVAS_TOOLTIP_DELAY {
            return;
        }

        let Some(target) = hovered else {
            return;
        };

        let atlas = engine.font_atlas();
        let lines = wrap_text(
            &target.text,
            CANVAS_TOOLTIP_TEXT_SIZE,
            CANVAS_TOOLTIP_MAX_WIDTH - CANVAS_TOOLTIP_PADDING * 2.0,
            atlas,
        );
        let line_height = canvas.line_height(CANVAS_TOOLTIP_TEXT_SIZE);
        let content_width = lines
            .iter()
            .map(|line| canvas.measure_text(line, CANVAS_TOOLTIP_TEXT_SIZE).0)
            .fold(0.0, f32::max);
        let tooltip_width = content_width + CANVAS_TOOLTIP_PADDING * 2.0;
        let tooltip_height = line_height * lines.len() as f32 + CANVAS_TOOLTIP_PADDING * 2.0;
        let (window_width, window_height) = engine.window_size();
        let hw = window_width as f32 * 0.5;
        let hh = window_height as f32 * 0.5;
        let x = (mouse.x + CANVAS_TOOLTIP_OFFSET_X).clamp(-hw + 8.0, hw - tooltip_width - 8.0);
        let y = (mouse.y + CANVAS_TOOLTIP_OFFSET_Y).clamp(-hh + 8.0, hh - tooltip_height - 8.0);
        let tooltip_rect = PanelRect::new(x, y, tooltip_width, tooltip_height);

        canvas.rect(
            tooltip_rect.x,
            tooltip_rect.y,
            tooltip_rect.w,
            tooltip_rect.h,
            Color::from_rgba8(12, 14, 22, 235),
        );
        draw_outline(canvas, tooltip_rect, Color::from_rgba8(58, 72, 88, 255));

        let mut line_y = tooltip_rect.top() - CANVAS_TOOLTIP_PADDING - line_height;
        for line in lines {
            canvas.text(
                tooltip_rect.x + CANVAS_TOOLTIP_PADDING,
                line_y + line_height,
                &line,
                CANVAS_TOOLTIP_TEXT_SIZE,
                Color::from_rgba8(235, 235, 245, 255),
            );
            line_y -= line_height;
        }
    }

    /// The on-screen box for `node`: the real resolved `ui_*` rect from the
    /// current `ui_preview` world when there is one, else the authored
    /// `position`/`size` box. Single source for both drawing (selection
    /// outlines) and hit-testing (click-to-select, box-select) so they never
    /// disagree.
    ///
    /// `resolved_rect` is only populated by a draw, and `ui_preview` is
    /// rebuilt/drawn once per frame in `draw_viewport` — a caller in
    /// `update` (hit-testing) therefore reads the *previous* frame's rects,
    /// and the very first frame after a scene loads has none at all, so the
    /// fallback runs. That one-frame lag matches the runtime's own
    /// hit-testing and is not a bug to chase here.
    //
    // ponytail: the translate gizmo and "frame selection" (scene_nodes_bounds
    // / scene_bounds_center / selection_translate_gizmo /
    // frame_active_scene_view) still read authored position/size directly,
    // not this method — defensible, since the gizmo sits at the authored
    // position, which is the thing you actually drag, but it means the
    // gizmo can appear offset from a stretched/anchored ui node's outline.
    // Upgrade path: derive selection bounds from the same resolved rects.
    pub(crate) fn node_viewport_rect(
        &self,
        node: &SceneNode,
        viewport: PanelRect,
        pan: Vec2,
    ) -> PanelRect {
        let resolved = self.ui_preview.as_ref().and_then(|world| {
            let handle = world.find_by_editor_id(node.id)?;
            world.resolved_rect(handle)
        });
        node_viewport_rect_from(resolved, node, viewport, pan, self.viewport_zoom(viewport))
    }
}

fn draw_panel(canvas: &mut Canvas, rect: PanelRect, color: Color) {
    canvas.rect(rect.x, rect.y, rect.w, rect.h, color);
}

fn text_baseline_in_rect(canvas: &Canvas, rect: PanelRect, size: f32) -> f32 {
    rect.y + (rect.h + canvas.line_height(size)) * 0.5
}

fn fit_text_to_width(canvas: &Canvas, text: &str, size: f32, max_width: f32) -> (String, bool) {
    if max_width <= 0.0 {
        return (String::new(), !text.is_empty());
    }

    if canvas.measure_text(text, size).0 <= max_width {
        return (text.to_string(), false);
    }

    let ellipsis = "...";
    if canvas.measure_text(ellipsis, size).0 >= max_width {
        return (ellipsis.to_string(), true);
    }

    let mut end = text.len();
    loop {
        let candidate = format!("{}{}", &text[..end], ellipsis);
        if canvas.measure_text(&candidate, size).0 <= max_width {
            return (candidate, true);
        }

        if end == 0 {
            return (ellipsis.to_string(), true);
        }

        end = text[..end]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
            .unwrap_or(0);
    }
}

fn draw_fitted_text_left(
    canvas: &mut Canvas,
    rect: PanelRect,
    text: &str,
    size: f32,
    color: Color,
    tooltip_targets: &mut Vec<CanvasTooltipTarget>,
) {
    let (fitted, trimmed) = fit_text_to_width(canvas, text, size, rect.w.max(0.0));
    canvas.push_clip(rect.x, rect.y, rect.w.max(0.0), rect.h.max(0.0));
    canvas.text(
        rect.x,
        text_baseline_in_rect(canvas, rect, size),
        &fitted,
        size,
        color,
    );
    canvas.pop_clip();
    if trimmed {
        tooltip_targets.push(CanvasTooltipTarget::new(rect, text));
    }
}

pub(crate) fn draw_list_text(
    x: f32,
    rect: PanelRect,
    canvas: &mut Canvas,
    text: &str,
    size: f32,
    color: Color,
) {
    canvas.text(
        x,
        text_baseline_in_rect(canvas, rect, size),
        text,
        size,
        color,
    );
}

fn draw_scrollbar(canvas: &mut Canvas, rect: PanelRect, line_count: usize, scroll: f32) {
    let max_scroll = scroll_max_for_lines(line_count, rect);
    if max_scroll <= f32::EPSILON {
        return;
    }

    let content_height = line_count as f32 * LINE_HEIGHT;
    let track_rect = PanelRect::new(
        rect.right() - SCROLLBAR_WIDTH,
        rect.y,
        SCROLLBAR_WIDTH,
        rect.h,
    );
    let thumb_height = (rect.h * (rect.h / content_height)).clamp(SCROLLBAR_MIN_HEIGHT, rect.h);
    let thumb_travel = (rect.h - thumb_height).max(0.0);
    let thumb_ratio = (scroll / max_scroll).clamp(0.0, 1.0);
    let thumb_top = rect.top() - thumb_travel * thumb_ratio;
    let thumb_rect = PanelRect::new(
        track_rect.x + 1.0,
        thumb_top - thumb_height,
        track_rect.w - 2.0,
        thumb_height,
    );

    canvas.rect(
        track_rect.x,
        track_rect.y,
        track_rect.w,
        track_rect.h,
        Color::from_rgba8(17, 22, 27, 210),
    );
    canvas.rect(
        thumb_rect.x,
        thumb_rect.y,
        thumb_rect.w,
        thumb_rect.h,
        Color::from_rgba8(90, 112, 132, 230),
    );
}

/// The Anims tab's transport geometry: the Play/Pause button, the scrub bar,
/// and the clip/track list below. Drawn and click-tested against the same
/// rects so a hover and a press can never disagree about what they hit.
pub(crate) fn anims_transport_layout(content: PanelRect) -> (PanelRect, PanelRect, PanelRect) {
    let play = PanelRect::new(content.x + PANEL_PADDING, content.y + 6.0, 64.0, 22.0);
    let scrub = PanelRect::new(
        content.x + PANEL_PADDING,
        content.y + 42.0,
        (content.w - PANEL_PADDING * 2.0).max(40.0),
        10.0,
    );
    let list_top = scrub.top() + 10.0;
    let list = PanelRect::new(
        content.x,
        list_top,
        content.w,
        (content.top() - list_top).max(0.0),
    );
    (play, scrub, list)
}

/// Just the scrub bar, for the drag transport (which does not care about the
/// button or the list).
pub(crate) fn anims_scrub_bar(content: PanelRect) -> PanelRect {
    anims_transport_layout(content).1
}

/// One line per clip in the Anims list.
fn anim_clip_label(clip: &rengine::SceneAnimClip) -> String {
    if clip.looping {
        format!("{}  ·  {:.2}s  ·  loop", clip.id, clip.duration)
    } else {
        format!("{}  ·  {:.2}s", clip.id, clip.duration)
    }
}

/// The time at which to sample a clip in the editor: holding a finished
/// non-looping clip a hair before its end keeps the last keyframe pose on
/// screen instead of triggering the engine's finish-and-restore. A replay
/// (Play after reaching the end, or a backward scrub) restarts from t=0.
pub(crate) fn animation_apply_time(clip: &rengine::SceneAnimClip, time: f32) -> f32 {
    if !clip.looping && clip.duration > 0.0 && time >= clip.duration {
        (clip.duration - 0.001).max(0.0)
    } else {
        time
    }
}

pub(crate) fn draw_button(
    canvas: &mut Canvas,
    rect: PanelRect,
    label: &str,
    active: bool,
    enabled: bool,
    tooltip_targets: &mut Vec<CanvasTooltipTarget>,
) {
    let bg = if !enabled {
        Color::from_rgba8(38, 44, 52, 180)
    } else if active {
        Color::from_rgba8(66, 116, 132, 255)
    } else {
        Color::from_rgba8(36, 44, 54, 240)
    };
    let fg = if enabled {
        Color::from_rgba8(232, 236, 239, 255)
    } else {
        Color::from_rgba8(120, 130, 142, 255)
    };

    canvas.rect(rect.x, rect.y, rect.w, rect.h, bg);
    draw_outline(
        canvas,
        rect,
        if active {
            Color::from_rgba8(120, 190, 204, 255)
        } else {
            Color::from_rgba8(26, 32, 38, 255)
        },
    );
    let (fitted_label, trimmed) = if label.chars().count() <= 1 {
        (label.to_string(), false)
    } else {
        fit_text_to_width(canvas, label, 12.0, (rect.w - 12.0).max(0.0))
    };
    canvas.push_clip(rect.x + 4.0, rect.y, (rect.w - 8.0).max(0.0), rect.h);
    canvas.text_aligned(
        rect.x + rect.w * 0.5,
        text_baseline_in_rect(canvas, rect, 12.0),
        &fitted_label,
        12.0,
        fg,
        TextAlign::Center,
    );
    canvas.pop_clip();
    if trimmed {
        tooltip_targets.push(CanvasTooltipTarget::new(rect, label));
    }
}

fn draw_resize_handle(canvas: &mut Canvas, rect: PanelRect) {
    let color = Color::from_rgba8(62, 78, 92, 220);
    if rect.w >= rect.h {
        canvas.rect(rect.x, rect.y + rect.h * 0.5 - 0.5, rect.w, 1.0, color);
    } else {
        canvas.rect(rect.x + rect.w * 0.5 - 0.5, rect.y, 1.0, rect.h, color);
    }
}

fn draw_outline(canvas: &mut Canvas, rect: PanelRect, color: Color) {
    canvas.line(rect.x, rect.y, rect.x + rect.w, rect.y, 1.0, color);
    canvas.line(
        rect.x + rect.w,
        rect.y,
        rect.x + rect.w,
        rect.y + rect.h,
        1.0,
        color,
    );
    canvas.line(
        rect.x + rect.w,
        rect.y + rect.h,
        rect.x,
        rect.y + rect.h,
        1.0,
        color,
    );
    canvas.line(rect.x, rect.y + rect.h, rect.x, rect.y, 1.0, color);
}

#[derive(Clone, Copy)]
struct EditorThemeColors {
    window_bg: Color,
    top_bar_bg: Color,
    panel_bg: Color,
    viewport_bg: Color,
    title_text: Color,
    meta_text: Color,
    badge_bg: Color,
    badge_border: Color,
    badge_text: Color,
}

fn editor_theme_colors(theme: EditorTheme) -> EditorThemeColors {
    match theme {
        EditorTheme::Slate => EditorThemeColors {
            window_bg: Color::from_rgba8(14, 19, 24, 255),
            top_bar_bg: Color::from_rgba8(20, 26, 33, 255),
            panel_bg: Color::from_rgba8(21, 26, 33, 255),
            viewport_bg: Color::from_rgba8(17, 22, 28, 255),
            title_text: Color::from_rgba8(214, 222, 232, 255),
            meta_text: Color::from_rgba8(132, 144, 160, 255),
            badge_bg: Color::from_rgba8(28, 38, 48, 255),
            badge_border: Color::from_rgba8(56, 74, 90, 255),
            badge_text: Color::from_rgba8(170, 192, 212, 255),
        },
        EditorTheme::Graphite => EditorThemeColors {
            window_bg: Color::from_rgba8(20, 20, 20, 255),
            top_bar_bg: Color::from_rgba8(32, 31, 30, 255),
            panel_bg: Color::from_rgba8(38, 36, 34, 255),
            viewport_bg: Color::from_rgba8(27, 26, 25, 255),
            title_text: Color::from_rgba8(234, 226, 214, 255),
            meta_text: Color::from_rgba8(188, 170, 148, 255),
            badge_bg: Color::from_rgba8(53, 48, 42, 255),
            badge_border: Color::from_rgba8(118, 102, 82, 255),
            badge_text: Color::from_rgba8(236, 208, 168, 255),
        },
        EditorTheme::Ember => EditorThemeColors {
            window_bg: Color::from_rgba8(24, 13, 14, 255),
            top_bar_bg: Color::from_rgba8(44, 18, 20, 255),
            panel_bg: Color::from_rgba8(52, 23, 24, 255),
            viewport_bg: Color::from_rgba8(34, 14, 17, 255),
            title_text: Color::from_rgba8(255, 223, 196, 255),
            meta_text: Color::from_rgba8(224, 170, 146, 255),
            badge_bg: Color::from_rgba8(68, 26, 26, 255),
            badge_border: Color::from_rgba8(164, 78, 60, 255),
            badge_text: Color::from_rgba8(255, 210, 154, 255),
        },
    }
}

fn draw_grid(canvas: &mut Canvas, viewport: PanelRect, pan: Vec2) {
    let center = viewport.center() + pan;
    let step = VIEWPORT_GRID_STEP;
    let minor = Color::from_rgba8(28, 34, 42, 255);
    let major = Color::from_rgba8(53, 68, 79, 255);

    let mut x = center.x;
    while x <= viewport.right() {
        canvas.line(x, viewport.y, x, viewport.top(), 1.0, minor);
        x += step;
    }
    let mut x = center.x - step;
    while x >= viewport.x {
        canvas.line(x, viewport.y, x, viewport.top(), 1.0, minor);
        x -= step;
    }

    let mut y = center.y;
    while y <= viewport.top() {
        canvas.line(viewport.x, y, viewport.right(), y, 1.0, minor);
        y += step;
    }
    let mut y = center.y - step;
    while y >= viewport.y {
        canvas.line(viewport.x, y, viewport.right(), y, 1.0, minor);
        y -= step;
    }

    canvas.line(center.x, viewport.y, center.x, viewport.top(), 1.0, major);
    canvas.line(viewport.x, center.y, viewport.right(), center.y, 1.0, major);
}

pub(crate) fn viewport_snap_enabled(engine: &Engine) -> bool {
    let input = engine.input();
    !input.is_key_down(KeyCode::ShiftLeft) && !input.is_key_down(KeyCode::ShiftRight)
}

pub(crate) fn scene_nodes_bounds<'a>(
    nodes: impl IntoIterator<Item = &'a SceneNode>,
) -> Option<[f32; 4]> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut saw_node = false;

    for node in nodes {
        saw_node = true;
        min_x = min_x.min(node.position[0] - node.size[0] * 0.5);
        min_y = min_y.min(node.position[1] - node.size[1] * 0.5);
        max_x = max_x.max(node.position[0] + node.size[0] * 0.5);
        max_y = max_y.max(node.position[1] + node.size[1] * 0.5);
    }

    saw_node.then_some([min_x, min_y, max_x, max_y])
}

pub(crate) fn scene_bounds_center(bounds: [f32; 4]) -> [f32; 2] {
    [(bounds[0] + bounds[2]) * 0.5, (bounds[1] + bounds[3]) * 0.5]
}

pub(crate) fn selection_translate_gizmo(
    bounds: [f32; 4],
    viewport: PanelRect,
    pan: Vec2,
    zoom: f32,
) -> ViewportTranslateGizmo {
    // The gizmo's own handles stay a fixed screen size: a drag handle that
    // shrinks with the scene becomes unclickable at fit zoom, which is the
    // zoom the editor now opens at.
    let center = scene_to_screen_zoomed(scene_bounds_center(bounds), viewport, pan, zoom);
    ViewportTranslateGizmo {
        center,
        plane_rect: PanelRect::new(
            center.x - VIEWPORT_GIZMO_CENTER_SIZE * 0.5,
            center.y - VIEWPORT_GIZMO_CENTER_SIZE * 0.5,
            VIEWPORT_GIZMO_CENTER_SIZE,
            VIEWPORT_GIZMO_CENTER_SIZE,
        ),
        x_axis_rect: PanelRect::new(
            center.x + VIEWPORT_GIZMO_CENTER_SIZE * 0.5,
            center.y - VIEWPORT_GIZMO_AXIS_THICKNESS * 0.5,
            VIEWPORT_GIZMO_AXIS_LENGTH,
            VIEWPORT_GIZMO_AXIS_THICKNESS,
        ),
        y_axis_rect: PanelRect::new(
            center.x - VIEWPORT_GIZMO_AXIS_THICKNESS * 0.5,
            center.y + VIEWPORT_GIZMO_CENTER_SIZE * 0.5,
            VIEWPORT_GIZMO_AXIS_THICKNESS,
            VIEWPORT_GIZMO_AXIS_LENGTH,
        ),
    }
}

fn scene_bounds_rect(bounds: [f32; 4], viewport: PanelRect, pan: Vec2, zoom: f32) -> PanelRect {
    let bottom_left = scene_to_screen_zoomed([bounds[0], bounds[1]], viewport, pan, zoom);
    let top_right = scene_to_screen_zoomed([bounds[2], bounds[3]], viewport, pan, zoom);
    PanelRect::new(
        bottom_left.x,
        bottom_left.y,
        (top_right.x - bottom_left.x).max(0.0),
        (top_right.y - bottom_left.y).max(0.0),
    )
}

fn viewport_gizmo_handle_color(active: bool, hovered: bool, base: Color) -> Color {
    if active {
        Color::from_rgba8(246, 246, 246, 255)
    } else if hovered {
        Color::new(base.r, base.g, base.b, 0.9)
    } else {
        base
    }
}

fn viewport_node_rect(
    viewport: PanelRect,
    position: [f32; 2],
    size: [f32; 2],
    pan: Vec2,
    zoom: f32,
) -> PanelRect {
    // The box outlines what the node *covers*, so it scales with the scene —
    // unlike a gizmo handle, which is a control and stays screen-sized.
    let center = scene_to_screen_zoomed(position, viewport, pan, zoom);
    PanelRect::new(
        center.x - size[0] * 0.5 * zoom,
        center.y - size[1] * 0.5 * zoom,
        size[0] * zoom,
        size[1] * zoom,
    )
}

/// Testable seam for [`RengineNativeEditor::node_viewport_rect`]: which rect
/// wins, given whatever the preview world resolved for this node.
/// `resolved_rect` and `PanelRect` are both `{x, y, w/width, h/height}` with
/// `y` the bottom edge, y-up, and both already in editor canvas coordinates
/// (see `draw_viewport`'s `root`) — so the conversion is field-for-field,
/// no offset or flip.
///
/// Takes the already-looked-up `Option<Rect>` rather than the world itself so
/// both branches are reachable from a unit test: populating a real
/// `resolved_rect` needs a draw, and `Canvas::new` is `pub(crate)` to the
/// engine crate.
fn node_viewport_rect_from(
    resolved: Option<Rect>,
    node: &SceneNode,
    viewport: PanelRect,
    pan: Vec2,
    zoom: f32,
) -> PanelRect {
    match resolved {
        // Already screen space: the preview drew this node into the zoomed
        // reference rect, so scaling it again would double-apply the zoom.
        Some(rect) => PanelRect::new(rect.x, rect.y, rect.width, rect.height),
        None => viewport_node_rect(viewport, node.position, node.size, pan, zoom),
    }
}

/// Screen pixels per scene unit for a scene of `size` in `viewport`.
///
/// An explicit zoom wins; otherwise the scene is fitted with a small margin so
/// its edges are visible rather than flush against the panel. Never scales
/// *up*: a small scene shown at 3x would be a lie about how it renders, and
/// the pixel art would resample.
pub(crate) fn viewport_zoom_for(
    explicit: Option<f32>,
    size: [f32; 2],
    viewport: PanelRect,
) -> f32 {
    if let Some(zoom) = explicit {
        return zoom.clamp(VIEWPORT_ZOOM_MIN, VIEWPORT_ZOOM_MAX);
    }
    if size[0] <= 0.0 || size[1] <= 0.0 {
        return 1.0;
    }
    let fit = (viewport.w / size[0]).min(viewport.h / size[1]) * VIEWPORT_FIT_MARGIN;
    fit.min(1.0).clamp(VIEWPORT_ZOOM_MIN, VIEWPORT_ZOOM_MAX)
}

/// Leave a little air around a fitted scene so its own border reads as an edge
/// rather than as the panel's.
const VIEWPORT_FIT_MARGIN: f32 = 0.94;
const VIEWPORT_ZOOM_MIN: f32 = 0.05;
const VIEWPORT_ZOOM_MAX: f32 = 8.0;

/// Scene space -> screen space, through the viewport's pan and zoom.
///
/// Pan is in *screen* pixels (it is how far the user dragged), so it is not
/// scaled; the scene position is. Getting that backwards makes the view drift
/// away from the cursor as you zoom.
pub(crate) fn scene_to_screen_zoomed(
    position: [f32; 2],
    viewport: PanelRect,
    pan: Vec2,
    zoom: f32,
) -> Vec2 {
    Vec2::new(
        viewport.x + viewport.w * 0.5 + pan.x + position[0] * zoom,
        viewport.y + viewport.h * 0.5 + pan.y + position[1] * zoom,
    )
}

/// The exact inverse of [`scene_to_screen_zoomed`] — a click has to land on the
/// node the user sees under the cursor, at any zoom.
pub(crate) fn screen_to_scene_zoomed(
    position: Vec2,
    viewport: PanelRect,
    pan: Vec2,
    zoom: f32,
) -> [f32; 2] {
    let zoom = if zoom.abs() < f32::EPSILON { 1.0 } else { zoom };
    [
        (position.x - (viewport.x + viewport.w * 0.5 + pan.x)) / zoom,
        (position.y - (viewport.y + viewport.h * 0.5 + pan.y)) / zoom,
    ]
}

/// Build the Ed3 `ui_*` preview world for a scene document's authored JSON,
/// running it through the exact same pipeline the game uses at runtime
/// (`Scene2D::from_json_str` -> `SceneWorld2D::from_scene`) instead of
/// reimplementing layout in the editor. `None` on any parse/compile error —
/// the caller falls back to the flat node boxes rather than an empty
/// viewport. `path` only labels errors; it need not exist on disk.
//
fn build_ui_preview_world(path: &Path, json: &str, assets: &AssetPack) -> Option<SceneWorld2D> {
    // An alias the editor can't resolve is a hard error in `compile_prefabs`,
    // which would fail the *whole* scene — one unresolvable sprite would blank
    // an otherwise fine screen. Retry without the sprite nodes so everything
    // else still previews; those nodes fall back to their placeholder boxes.
    let scene = match Scene2D::from_json_str(path, json, assets) {
        Ok(scene) => scene,
        Err(_) => Scene2D::from_json_str(path, &json_without_sprite_aliases(json), assets).ok()?,
    };
    let mut world = SceneWorld2D::from_scene(&scene);
    // Materialize `ui: "repeat"` nodes from their authored `ui_repeat_items`.
    // Passing no sources means every repeater falls back to its own authored
    // rows — which is exactly what the editor should show, since the live
    // collections a running game would supply don't exist here.
    world.sync_repeaters(&RepeaterSources::new());
    Some(world)
}

/// The same document with every sprite node demoted to `Empty` and its
/// `asset_alias` cleared, so it compiles with no texture lookups at all.
///
/// The fallback for a scene naming an asset this editor can't find. Clearing
/// the alias alone isn't enough: a `Sprite` node with an empty alias is its
/// own compile error ("missing an asset alias"), so the kind has to go too.
/// Those nodes then draw as ordinary placeholder boxes while the rest of the
/// scene previews normally.
fn json_without_sprite_aliases(json: &str) -> String {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(json) else {
        return json.to_string();
    };
    if let Some(nodes) = value.get_mut("nodes").and_then(|v| v.as_array_mut()) {
        for node in nodes {
            let is_sprite = node.get("kind").and_then(|k| k.as_str()) == Some("Sprite");
            if let Some(alias) = node.get_mut("asset_alias") {
                *alias = serde_json::Value::String(String::new());
            }
            if is_sprite {
                node["kind"] = serde_json::Value::String("Empty".to_string());
            }
        }
    }
    value.to_string()
}

/// Workspace-relative paths an `asset_alias` might name, most specific first.
///
/// An alias is either already a path (`assets/sprites/car.png`, what the
/// sprite inspector writes) or a bare asset name (`car_side`, what a game
/// loading through its own asset naming uses). The bare form is tried under
/// the conventional sprite directories with each supported extension, so a
/// scene authored either way previews.
fn preview_texture_candidates(alias: &str) -> Vec<String> {
    if Path::new(alias).extension().is_some() {
        return vec![alias.to_string()];
    }
    const DIRS: [&str; 3] = ["assets/sprites", "assets", ""];
    const EXTS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
    let mut out = Vec::with_capacity(DIRS.len() * EXTS.len());
    for dir in DIRS {
        for ext in EXTS {
            out.push(if dir.is_empty() {
                format!("{alias}.{ext}")
            } else {
                format!("{dir}/{alias}.{ext}")
            });
        }
    }
    out
}

/// Whether the `ui_preview` draw already painted this node, so the viewport
/// must not paint its opaque placeholder box on top.
///
/// Any `ui_*` key counts, not just a bare `ui`. A layout container carries
/// only `ui_stretch_x`/`ui_w`/`ui_anchor` and paints nothing of its own, but
/// it still resolves a rect in the preview — and its placeholder box would
/// cover every child the preview drew inside it. Checking for a bare `ui`
/// alone hid whole authored screens behind a grid of boxes.
fn is_ui_authored_node(node: &SceneNode) -> bool {
    node.properties
        .keys()
        .any(|key| key == "ui" || key.starts_with("ui_"))
}

fn node_fill_color(kind: SceneNodeKind) -> Color {
    match kind {
        SceneNodeKind::Group => Color::from_rgba8(67, 79, 89, 255),
        SceneNodeKind::Empty => Color::from_rgba8(92, 103, 112, 255),
        SceneNodeKind::Camera2d => Color::from_rgba8(53, 125, 132, 255),
        SceneNodeKind::Sprite | SceneNodeKind::Image => Color::from_rgba8(64, 114, 176, 255),
        SceneNodeKind::Trigger => Color::from_rgba8(176, 125, 58, 255),
        SceneNodeKind::UiRoot => Color::from_rgba8(70, 142, 104, 255),
        // Interactive types read warm, structural ones cool, so the
        // hierarchy's shape is legible at a glance.
        SceneNodeKind::Button => Color::from_rgba8(150, 116, 62, 255),
        SceneNodeKind::Action
        | SceneNodeKind::Block3d
        | SceneNodeKind::Spawn3d
        | SceneNodeKind::Volume3d
        | SceneNodeKind::Light3d
        | SceneNodeKind::Lamp3d
        | SceneNodeKind::Camera3d => Color::from_rgba8(132, 96, 108, 255),
        SceneNodeKind::Label => Color::from_rgba8(88, 126, 118, 255),
        SceneNodeKind::Panel => Color::from_rgba8(70, 96, 118, 255),
        SceneNodeKind::Layout => Color::from_rgba8(74, 84, 96, 255),
        SceneNodeKind::List => Color::from_rgba8(96, 92, 132, 255),
        SceneNodeKind::Shape => Color::from_rgba8(84, 110, 96, 255),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_node(id: u64, position: [f32; 2], size: [f32; 2]) -> SceneNode {
        SceneNode {
            id,
            parent: None,
            name: format!("Node {id}"),
            kind: SceneNodeKind::Empty,
            position,
            size,
            visible: true,
            script_path: String::new(),
            runtime_prefab: String::new(),
            asset_alias: String::new(),
            transform3d: None,
            properties: std::collections::HashMap::new(),
        }
    }

    #[test]
    fn replacing_a_tab_in_place_gives_the_preview_a_fresh_cache_key() {
        // The bug: opening a scene over the fresh untitled tab replaces slot
        // 0 in place, so both the empty scene and the loaded one were
        // (index 0, edit_revision 0). The index-keyed staleness check saw no
        // change, kept the empty scene's preview, and the opened scene drew
        // as nothing but node boxes. tab_id has to distinguish them.
        let untitled = crate::app::state::SceneTab::untitled();
        let mut loaded_doc = SceneDocument::new("title");
        loaded_doc.add_node(SceneNodeKind::UiRoot, None);
        let loaded = crate::app::state::SceneTab::new(loaded_doc, None);

        assert_eq!(untitled.edit_revision, loaded.edit_revision);
        assert_ne!(
            untitled.tab_id, loaded.tab_id,
            "a replacement tab must not reuse the previous tab's cache key"
        );
    }

    #[test]
    fn layout_only_nodes_count_as_preview_drawn() {
        // The bug: `contains_key("ui")` treated a layout container as
        // *not* preview-drawn, so its opaque placeholder box painted over
        // every child the preview had already drawn inside it — a whole
        // authored screen showed up as a grid of boxes.
        let mut layout_container = test_node(1, [0.0, 0.0], [88.0, 56.0]);
        layout_container
            .properties
            .insert("ui_stretch_x".to_string(), "true".to_string());
        layout_container
            .properties
            .insert("ui_w".to_string(), "600.0".to_string());
        assert!(
            is_ui_authored_node(&layout_container),
            "a ui_*-only layout container is drawn by the preview"
        );

        let mut painter = test_node(2, [0.0, 0.0], [88.0, 56.0]);
        painter
            .properties
            .insert("ui".to_string(), "rect".to_string());
        assert!(is_ui_authored_node(&painter));

        // A node with no ui_* authoring at all still gets its placeholder
        // box — that's the only way it's visible in the viewport.
        let mut plain = test_node(3, [0.0, 0.0], [88.0, 56.0]);
        plain
            .properties
            .insert("clear_r".to_string(), "14".to_string());
        assert!(!is_ui_authored_node(&plain));
    }

    #[test]
    fn build_ui_preview_world_reconstructs_parent_child_from_editor_ids() {
        // Ed3: hand-written editor-document JSON (a parent `ui` node and a
        // child), matching the `EditorSceneNodeDef` schema in
        // engine/src/scene/data2d.rs. If the editor->Scene2D->SceneWorld2D
        // conversion breaks, either the build fails or the hierarchy/
        // properties below stop matching.
        let json = r#"{
            "nodes": [
                {
                    "id": 1,
                    "parent": null,
                    "name": "panel",
                    "kind": "UiRoot",
                    "position": [0.0, 0.0],
                    "size": [100.0, 100.0],
                    "visible": true,
                    "script_path": "",
                    "runtime_prefab": "",
                    "asset_alias": "",
                    "properties": {
                        "ui": "rect",
                        "ui_stretch_x": "true",
                        "ui_stretch_y": "true"
                    }
                },
                {
                    "id": 2,
                    "parent": 1,
                    "name": "label",
                    "kind": "Empty",
                    "position": [0.0, 0.0],
                    "size": [10.0, 10.0],
                    "visible": true,
                    "script_path": "",
                    "runtime_prefab": "",
                    "asset_alias": "",
                    "properties": {
                        "ui": "text",
                        "ui_text": "hi"
                    }
                }
            ]
        }"#;

        let world = build_ui_preview_world(Path::new("<test>"), json, &AssetPack::default())
            .expect("hand-written editor document should build a preview world");
        assert_eq!(world.len(), 2);

        let root = world.find_by_editor_id(1).expect("root node present");
        let child = world.find_by_editor_id(2).expect("child node present");
        assert_eq!(world.children(root), vec![child]);
        assert_eq!(world.get(child).unwrap().property("ui_text"), Some("hi"));
    }

    #[test]
    fn build_ui_preview_world_returns_none_for_invalid_json() {
        assert!(
            build_ui_preview_world(Path::new("<test>"), "not json", &AssetPack::default())
                .is_none()
        );
    }

    #[test]
    fn node_viewport_rect_from_falls_back_to_authored_size_without_a_resolved_rect() {
        // The bug this fixes: a ui_* node's box on screen is whatever
        // resolve_ui_rect computed from ui_w/ui_h, not the editor's
        // position/size fields (those are vestigial for a ui_* node) --
        // node_viewport_rect_from should prefer `resolved_rect` over `size`
        // whenever one is available.
        //
        // `resolved_rect` is only populated by a draw pass (see
        // node_viewport_rect's doc comment), and `Canvas::new` is
        // `pub(crate)` to the engine crate -- unreachable from here, unlike
        // engine-internal tests such as data2d.rs's ui_polyline test. So
        // this asserts the other half of that contract instead: with a real
        // preview world that has *not* been drawn yet (the exact one-frame
        // state `viewport_node_rects` sees after a scene loads), there is no
        // resolved rect for the node and node_viewport_rect_from falls back
        // to the authored `size` box untouched.
        let json = r#"{
            "nodes": [
                {
                    "id": 1,
                    "parent": null,
                    "name": "panel",
                    "kind": "UiRoot",
                    "position": [0.0, 0.0],
                    "size": [999.0, 999.0],
                    "visible": true,
                    "script_path": "",
                    "runtime_prefab": "",
                    "asset_alias": "",
                    "properties": {
                        "ui": "rect",
                        "ui_w": "40",
                        "ui_h": "20"
                    }
                }
            ]
        }"#;
        let world = build_ui_preview_world(Path::new("<test>"), json, &AssetPack::default())
            .expect("hand-written editor document should build a preview world");
        let handle = world.find_by_editor_id(1).expect("node present");
        assert!(
            world.resolved_rect(handle).is_none(),
            "no draw has happened yet"
        );

        let viewport = PanelRect::new(0.0, 0.0, 200.0, 200.0);
        let node = test_node(1, [0.0, 0.0], [999.0, 999.0]);

        // Resolved rect present: it wins outright, field for field, and the
        // authored 999x999 `size` box is ignored. This is the branch the fix
        // exists for — an outline or click target on the `size` box lands
        // nowhere near where the preview drew the node.
        let resolved = Rect::new(12.0, -34.0, 40.0, 20.0);
        let rect = node_viewport_rect_from(Some(resolved), &node, viewport, Vec2::ZERO, 1.0);
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (12.0, -34.0, 40.0, 20.0));

        // Nothing resolved (first frame after a load, or the scene failed to
        // compile): fall back to the authored box rather than a zero rect.
        let fallback = node_viewport_rect_from(None, &node, viewport, Vec2::ZERO, 1.0);
        assert_eq!((fallback.w, fallback.h), (999.0, 999.0));
    }

    /// The invariant every click depends on: screen->scene->screen is identity
    /// at any zoom. If these two drift apart, the node under the cursor and the
    /// node that gets selected are different nodes, and the error grows with
    /// distance from the viewport centre — which reads as "selection is fine in
    /// the middle, wrong at the edges".
    #[test]
    fn scene_and_screen_transforms_invert_each_other_at_any_zoom() {
        let viewport = PanelRect::new(40.0, 15.0, 509.0, 540.0);
        let pan = Vec2::new(-23.0, 71.0);
        for zoom in [0.25, 0.398, 1.0, 2.5] {
            for point in [[0.0, 0.0], [-640.0, -400.0], [640.0, 400.0], [113.0, -47.0]] {
                let screen = scene_to_screen_zoomed(point, viewport, pan, zoom);
                let back = screen_to_scene_zoomed(screen, viewport, pan, zoom);
                assert!(
                    (back[0] - point[0]).abs() < 1e-2 && (back[1] - point[1]).abs() < 1e-2,
                    "zoom {zoom}: {point:?} -> {screen:?} -> {back:?}"
                );
            }
        }
    }

    /// Zoom 1.0 must be the identity the editor always had: viewport centre
    /// plus pan plus the scene position, unscaled. Every pre-zoom hit-test
    /// assumed exactly this.
    #[test]
    fn zoom_of_one_is_the_original_transform() {
        let viewport = PanelRect::new(0.0, 0.0, 200.0, 200.0);
        let pan = Vec2::new(7.0, -3.0);
        let got = scene_to_screen_zoomed([64.0, -32.0], viewport, pan, 1.0);
        assert_eq!(got, Vec2::new(100.0 + 7.0 + 64.0, 100.0 - 3.0 - 32.0));
    }

    /// A degenerate zoom must not divide by zero and send every click to
    /// infinity — it falls back to 1.0.
    #[test]
    fn a_zero_zoom_does_not_produce_infinities() {
        let viewport = PanelRect::new(0.0, 0.0, 200.0, 200.0);
        let back = screen_to_scene_zoomed(Vec2::new(150.0, 120.0), viewport, Vec2::ZERO, 0.0);
        assert!(back[0].is_finite() && back[1].is_finite(), "{back:?}");
    }

    /// The bug this whole feature exists for: a 1280x800 scene in the editor's
    /// real viewport showed its middle 40% at 1:1, so Formula R's timing tower
    /// and pit wall were drawn correctly and entirely off-panel.
    #[test]
    fn a_large_scene_is_fitted_to_the_viewport() {
        let viewport = PanelRect::new(583.0, 155.0, 509.0, 540.0);
        let zoom = viewport_zoom_for(None, [1280.0, 800.0], viewport);
        assert!(zoom < 1.0, "a scene wider than the panel must shrink: {zoom}");
        assert!(
            1280.0 * zoom <= viewport.w && 800.0 * zoom <= viewport.h,
            "the whole scene must fit: {}x{} in {}x{}",
            1280.0 * zoom, 800.0 * zoom, viewport.w, viewport.h
        );
    }

    /// Never scales *up*. A small scene blown up to fill the panel would
    /// misrepresent how it renders, and the pixel art would resample.
    #[test]
    fn a_small_scene_is_not_magnified() {
        let viewport = PanelRect::new(0.0, 0.0, 1600.0, 1200.0);
        assert_eq!(viewport_zoom_for(None, [320.0, 200.0], viewport), 1.0);
    }

    /// An explicit zoom wins: once the user has zoomed, the fit must not
    /// silently reclaim the view on the next redraw.
    #[test]
    fn an_explicit_zoom_overrides_the_fit() {
        let viewport = PanelRect::new(0.0, 0.0, 509.0, 540.0);
        assert_eq!(viewport_zoom_for(Some(2.0), [1280.0, 800.0], viewport), 2.0);
    }

    /// A degenerate scene size must not produce a zero or NaN zoom, which
    /// would collapse every node to a point or blank the viewport.
    #[test]
    fn a_degenerate_scene_size_falls_back_to_one() {
        let viewport = PanelRect::new(0.0, 0.0, 509.0, 540.0);
        assert_eq!(viewport_zoom_for(None, [0.0, 0.0], viewport), 1.0);
        let clamped = viewport_zoom_for(Some(9999.0), [1280.0, 800.0], viewport);
        assert!(clamped.is_finite() && clamped <= 8.0, "{clamped}");
    }

    /// A fitted scene must sit centred in the panel, not drift toward one
    /// corner. The reference rect the preview resolves against is what the
    /// user sees as "the screen", so if it is off-centre the whole document is.
    #[test]
    fn a_fitted_scene_is_centred_in_the_viewport() {
        let viewport = PanelRect::new(583.0, 155.0, 509.0, 540.0);
        let size = [1280.0, 800.0];
        let zoom = viewport_zoom_for(None, size, viewport);
        let center = scene_to_screen_zoomed([0.0, 0.0], viewport, Vec2::ZERO, zoom);
        let root = (
            center.x - size[0] * 0.5 * zoom,
            center.y - size[1] * 0.5 * zoom,
            size[0] * zoom,
            size[1] * zoom,
        );
        let margin_x = (viewport.w - root.2) * 0.5;
        let margin_y = (viewport.h - root.3) * 0.5;
        assert!(
            (root.0 - (viewport.x + margin_x)).abs() < 0.5,
            "left margin {} vs {}", root.0 - viewport.x, margin_x
        );
        assert!(
            (root.1 - (viewport.y + margin_y)).abs() < 0.5,
            "bottom margin {} vs {}", root.1 - viewport.y, margin_y
        );
        assert!(
            root.0 >= viewport.x && root.0 + root.2 <= viewport.right(),
            "scene overflows horizontally: {root:?} in panel x {}..{}",
            viewport.x,
            viewport.right()
        );
    }

    #[test]
    fn scene_nodes_bounds_uses_node_extents() {
        let nodes = vec![
            test_node(1, [10.0, 20.0], [20.0, 10.0]),
            test_node(2, [70.0, 40.0], [10.0, 30.0]),
        ];

        assert_eq!(
            scene_nodes_bounds(nodes.iter()),
            Some([0.0, 15.0, 75.0, 55.0])
        );
    }

    #[test]
    fn scene_nodes_bounds_returns_none_for_empty_input() {
        assert_eq!(scene_nodes_bounds(std::iter::empty()), None);
    }

    #[test]
    fn selection_translate_gizmo_hits_expected_handles() {
        let gizmo = selection_translate_gizmo(
            [0.0, 0.0, 48.0, 48.0],
            PanelRect::new(-100.0, -100.0, 200.0, 200.0),
            Vec2::ZERO,
            1.0,
        );

        assert_eq!(
            gizmo.hit_test(gizmo.plane_rect.center()),
            Some(ViewportTranslateHandle::Plane)
        );
        assert_eq!(
            gizmo.hit_test(gizmo.x_axis_rect.center()),
            Some(ViewportTranslateHandle::AxisX)
        );
        assert_eq!(
            gizmo.hit_test(gizmo.y_axis_rect.center()),
            Some(ViewportTranslateHandle::AxisY)
        );
    }
}


    #[test]
    fn the_anims_transport_holds_a_finished_once_clip_before_its_end() {
        let once = rengine::SceneAnimClip { id: "once".into(), duration: 2.0, looping: false, tracks: vec![] };
        let looping = rengine::SceneAnimClip { id: "loop".into(), duration: 2.0, looping: true, tracks: vec![] };
        assert_eq!(animation_apply_time(&once, 1.0), 1.0);
        let held = animation_apply_time(&once, 2.0);
        assert!(held < 2.0 && held >= 1.999, "holds before the end: {held}");
        assert_eq!(animation_apply_time(&once, 5.0), held);
        assert_eq!(animation_apply_time(&looping, 5.0), 5.0, "looping passes the clock through");
    }

    #[test]
    fn the_anims_layout_stacks_controls_then_list() {
        let content = PanelRect::new(100.0, 200.0, 400.0, 150.0);
        let (play, scrub, list) = anims_transport_layout(content);
        assert!(play.top() <= scrub.y, "Play/Pause sits above the scrub bar");
        assert!(scrub.top() < list.y, "the list starts below the scrub bar");
        assert_eq!(list.x, content.x);
        let thin = anims_scrub_bar(PanelRect::new(0.0, 0.0, 30.0, 60.0));
        assert!(thin.w > 0.0);
    }

    #[test]
    fn the_clip_label_tags_looping_clips() {
        assert!(anim_clip_label(&rengine::SceneAnimClip { id: "bounce".into(), duration: 1.2, looping: true, tracks: vec![] }).contains("loop"));
        assert!(!anim_clip_label(&rengine::SceneAnimClip { id: "once".into(), duration: 1.2, looping: false, tracks: vec![] }).contains("loop"));
    }
#[cfg(test)]
mod bounce_preview_tests {
    use super::*;

    /// The Anims tab previews a sprite-bearing scene by building it through the
    /// real pipeline (`build_ui_preview_world`). Without a texture pack in a
    /// unit test the sprite alias cannot resolve and the build falls back to
    /// stripping sprite aliases — but the world must still build and keep the
    /// named nodes, because a scene that only animates a sprite must preview
    /// the node it targets even before its texture lands.
    #[test]
    fn build_ui_preview_world_builds_a_sprite_scene_and_keeps_its_nodes() {
        let json = r#"{
            "name": "demo",
            "version": 1,
            "view": { "window_size": [512.0, 320.0] },
            "animations": [{
                "id": "bounce",
                "duration": 1.0,
                "loop": true,
                "tracks": [{ "target": "ball", "property": "offset_y",
                    "keyframes": [ { "t": 0.0, "value": 0.0, "ease": "out_cubic" },
                                   { "t": 0.5, "value": 80.0, "ease": "linear" } ] }]
            }],
            "nodes": [
                { "id": 1, "parent": null, "name": "root", "kind": "Layout",
                  "position": [0.0, 0.0], "size": [512.0, 320.0], "visible": true,
                  "script_path": "", "runtime_prefab": "ui_node", "asset_alias": "",
                  "properties": { "ui": "rect", "ui_color": "0,0,0,0",
                                  "ui_stretch_x": "true", "ui_stretch_y": "true" } },
                { "id": 2, "parent": 1, "name": "ball", "kind": "Image",
                  "position": [0.0, 0.0], "size": [24.0, 24.0], "visible": true,
                  "script_path": "", "runtime_prefab": "ui_node", "asset_alias": "ball",
                  "properties": { "ui": "image", "ui_anchor_frac_x": "0.5", "ui_origin_x": "0.5" } }
            ]
        }"#;
        let world = build_ui_preview_world(Path::new("<inline>"), json, &AssetPack::default())
            .expect("the preview world builds even without its texture");
        assert!(
            world.find_by_name("ball").is_some(),
            "the preview world must contain the animated node"
        );
        assert!(
            world.animations().iter().any(|c| c.id == "bounce"),
            "the preview world must carry the scene's clips"
        );
    }
}
