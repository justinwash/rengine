# Rengine Engine Roadmap

This document tracks runtime, rendering, simulation, asset, and platform work in the engine itself.

Editor and authoring-tool work now live in `ROADMAP_EDITOR.md`.

## Current Position

Rengine already has a meaningful runtime foundation:

- batched 2D sprite rendering
- immediate-mode 3D rendering
- engine entry points for 2D and 3D games
- canvas and text overlay rendering
- sprite sheets, tweening, particles, and animation state machines
- tilemaps, AABB overlap helpers, collision layers, and trigger volumes
- keyboard, mouse, and gamepad input with action mapping and rebinding hooks
- save/load support
- file-backed asset loading with manifests, sprite sheets, OBJ, glTF, audio, JSON resources, and hot reload
- scene stacks, scene lifecycle hooks, and globals for runtime state sharing
- built-in debug overlay and developer console

What still matters most on the engine side is closing the remaining runtime gaps so the editor has stable systems to target.

## Recently Completed

- asset manifests, resource loading, hot reload, and dependency-aware bundle retention
- improved 2D camera, fixed timestep hooks, RNG helpers, resolution scaling, and render targets
- richer audio controls including bus routing, fades, and crossfades
- immediate-mode UI widgets, layout containers, scroll regions, images, tooltips, styling, text input, and animation hooks
- OBJ and glTF mesh import groundwork for the 3D path
- debug overlay, console, and configurable log capacity
- scene-script host scaffolding now includes targeted dispatch helpers (by script path/editor name) and binding lookups for scene-authored event routing
- Scene2D now exposes typed scalar/tag parsing helpers plus direct lookup helpers by editor node id, editor name, and conventional tags
- headless 2D runs can now render their final frame and optionally capture it to an RGBA screenshot artifact for smoke coverage
- a mutable runtime scene graph (`SceneWorld2D`) now sits over the immutable `Scene2D` render data: live nodes addressed by stable generational `NodeHandle2D`s, built from a loaded scene with hierarchy reconstructed from editor node/parent ids, with spawn/despawn/reparent, name/id/tag/prefab lookups, composed parent transforms, and visibility-aware drawing
- scene scripts can now mutate that live world: a `SceneScriptContext2D` threads `&mut SceneWorld2D` (plus the script's own node, resolved by editor id/name) through world-aware host dispatch (`enter/update/fixed_update/input/event_world`), with default delegation from the new hooks to the existing binding-only hooks so shipping scripts keep working unchanged
- the engine now owns pointer hit-testing and input routing: `SceneWorld2D` exposes `node_bounds`/`hit_test`/`hit_test_all` (topmost-first, visibility-aware, bounds from `w`/`h` props or sprite union), and the host can route pointer events to the script on the node under the cursor (`route_input_world`) and turn press/release over the same node into an `activate` event (`route_pointer_click`), removing the duplicated render-vs-input hitbox math games hand-write
- non-fatal scene validation: `validate_editor_scene` walks an authored scene document and returns a `SceneValidationReport` collecting every issue at once (duplicate/dangling/self/cyclic node ids, sprite nodes with no source, missing `kind`, and — when an asset pack/script registry is supplied — missing asset aliases and unregistered scripts), plus `validate_scene_file`/`validate_scene_dir` project-wide sweeps and a `CURRENT_EDITOR_SCENE_VERSION` schema-version check; this is the data contract an editor validation panel and a pre-boot project check both consume
- a `feature-scene-scripts` sample now demonstrates the scene-driven stack end to end with no hand-coded hitboxes: menu buttons authored as `SceneWorld2D` nodes, picked by `hit_test`, clicked via `route_pointer_click`, with scripts mutating the live world (spawn/despawn) through `SceneScriptContext2D` — and a headless test drives the same wiring as an integration check
- runtime scene reuse: `SceneWorld2D::instantiate_scene` composes a loaded `Scene2D` into an existing world as a subtree (under an optional parent, with a placement offset, first-wins name/id lookups), and `from_scene` is now a thin wrapper over it — the primitive behind nested scenes and prefab instances
- data-driven nested scenes: a `SceneLibrary` of named scenes plus `SceneWorld2D::instantiate_scene_tree` recursively expands any node carrying a `nested_scene` alias into that referenced scene as a child subtree, with a per-path cycle guard and a depth cap so reference loops terminate and unknown aliases are skipped
- first real 2D physics beyond overlap tests: `move_and_collide` resolves an AABB against static solids axis-by-axis (flush, seam-safe contacts) reporting which faces hit, and `KinematicBody2D` integrates gravity + velocity into that mover for a minimal platformer/top-down character controller with ground/wall/ceiling detection
- a `feature-platformer` sample exercises that physics as a real character controller (run/jump/gravity against ground, platforms, and walls), with headless tests asserting it lands on a platform, leaves the ground on jump, and is blocked by a wall
- one-way (drop-through) platforms: a `Solid2D` collider (solid or one-way) plus `move_and_collide_solids` / `KinematicBody2D::step_solids` let a body jump up through a platform from below and land on it from above while never being shoved sideways or popped up; the platformer sample now includes a drop-through platform
- authoring tools (`rengine::authoring`): a level's editing as engine pieces a game or the editor builds its own editors from: a `PathTool` (drag, insert on a segment, remove), a `PaintTool` (brush cells of a `Grid`, continuous strokes, pick a value), and a `StampTool` (place, drag, turn and remove footprinted pieces). Each edits the caller's own data through a `View2D` and reports what changed, so the game decides what an edit means; `PanZoomView` is the plain view and `Pointer::from_engine` the input. The `feature-authoring` sample uses all three on a small level

## Runtime Priorities

### Scene-Driven Game Authoring Initiative

- Promote scene JSON from passive render data into an engine-native gameplay surface.
- Add typed scene instance metadata accessors so game code does not parse string maps ad hoc.
- Add a script host and registry contract that can bind `script_path` values to runtime behavior.
- Add scene-entity lookup and event routing so scripts can react to input and state changes.
- Keep this runtime-first and backend-agnostic so script execution can start with native Rust handlers and later support a VM.

### Core Runtime and Data Model

- Build a coherent object or entity model so games stop reinventing world organization from scratch.
- Add component-style composition or an equally strong runtime composition story.
- Add a general event or signal system for decoupled gameplay communication.
  **SHIPPED 2026-09-06:** `engine::signal::{Signal, Subscription}` — a
  clone-shareable broadcast bus with drop-to-unsubscribe handles, snapshot
  dispatch (re-entrant subscribe/emit safe), synchronous fan-out in
  subscription order. See `engine/src/signal.rs`. Adoption in the game's
  ad-hoc scene-action queues is the follow-up.
- Formalize script attachment metadata so scenes, prefabs, and editor-authored objects can bind to runtime behavior safely.
- Strengthen stable serialization for scenes, prefabs, resources, and references.
- Expand resource dependency tracking so the engine can answer what depends on what without guesswork.
- Add deterministic simulation helpers for rollback, replays, and stable tests.

### Asset and Content Pipeline

- Keep expanding the asset manager into a true virtualized content layer instead of a convenient loader.
- Improve error reporting, fallback behavior, and diagnostics for bad or missing assets.
- Add async or background asset loading for larger projects and loading screens.
- Strengthen build profiles for debug, release, headless, and future platform-specific variants.
- Add richer import metadata and validation hooks for editor-facing tooling.

### 2D Production Path

- Expand from simple AABB overlap into stronger 2D physics with velocity, gravity, friction, restitution, and moving platforms.
- Add tilemap layers, tile metadata, animated tiles, autotiling, and Tiled import.
- Add custom 2D materials or shader hooks without forcing renderer rewrites per project.
- Improve text further with outlines, shadows, bitmap font support, and richer style variants.
- Add better screen-space debug rendering and deeper performance counters.

### 3D Production Path

- Finish full 3D transforms with rotation and scale per draw.
- Add transform hierarchies for attachments, grouped props, and character rigs.
- Add real 3D material support with textures, normal maps, roughness, metallic, emissive, and transparency.
- Add multiple light types and shadow mapping.
- Add skeletal animation and animation blending.
- Add frustum culling and instanced rendering.
- Add 3D collision queries and a real 3D physics backend.
- Add spatial audio.
  **2026-09-06:** `EngineConfig::audio_bundles` + `Engine::bundled_audio` landed —
  in-memory (synthesised/embedded) clips register at boot with no binary asset
  files, and a `&Engine` game can resolve and play them by path (Formula R's G8
  first slice).

### Debugging and Tooling Hooks

- Keep building the debug overlay into a stronger runtime instrumentation surface.
- Add structured logging domains across renderer, assets, audio, gameplay, networking, physics, and tools.
- Add replay recording support.
- Add clearer editor-facing metadata, reflection hooks, and validation seams instead of editor-only hacks.

### Platform and Long-Term Support

- Add navigation and pathfinding support where genre needs justify it.
- Add localization and accessibility support.
- Harden web target behavior and persistence.
- Add mobile-specific hooks like touch, vibration, safe areas, and lifecycle handling.
- Explore client-server multiplayer helpers separately from rollback.
- Add mod support only once the runtime data model is stable enough to expose safely.

## Next Runtime Milestones

0. Land scene binding helpers and script host scaffolding so scene-authored behavior can run without game-specific glue.
   - Status: In progress (scene binding helpers, SceneScript2D registry/host scaffolding, targeted event routing, binding lookups, and Scene2D editor-name/id/tag lookup helpers are landed; remaining work is broader runtime ergonomics and higher-level scripting workflows).
1. Stabilize runtime serialization, IDs, and dependency tracking so the editor has trustworthy data contracts.
   - Status: In progress (non-fatal `validate_editor_scene` report, `CURRENT_EDITOR_SCENE_VERSION` schema-version hook, project-wide `validate_scene_file`/`validate_scene_dir` sweeps with cross-scene id-collision checks, stable random node ids, and a clickable editor Validation panel that selects the offending node are landed; remaining work is live/continuous validation and dependency ("used-by") tracking).
2. Add a stronger object or component model that scenes and scripts can target consistently.
   - Status: In progress (`SceneWorld2D` runtime graph with generational node handles, `SceneScriptContext2D` for live-node mutation, and engine-owned pointer hit-testing/click routing are all landed; next is stable IDs + versioned scene/prefab schemas + project-wide validation so the editor has trustworthy data contracts, then richer component/property typing).
3. Finish the missing 3D transform and material basics so imported content stops being fragile.
4. Deepen 2D content workflows with better physics and tilemap authoring support.
5. Add async asset loading and stronger diagnostics so larger projects do not stall on the main thread.

## Guiding Principle

The engine roadmap should optimize for stable, reusable runtime systems.

If a feature is primarily about authoring, workflow, docking, editing, validation UX, or play-in-editor, it belongs in `ROADMAP_EDITOR.md`.
If a feature is primarily about rendering, simulation, assets, runtime APIs, serialization contracts, or cross-platform behavior, it belongs here.
