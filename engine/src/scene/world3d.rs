use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use glam::{EulerRot, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use super::data2d::parse_srgb_color;
use super::shapes3d::{BlockMeshes, BlockShape};
use super::{EditorSceneDocument, EditorSceneNode, EditorSceneNodeKind};
use crate::assets::{AssetError, Color};
use crate::renderer3d::{
    face_flat, Camera3D, DrawCmd3D, Frame3D, Lamp3D, Look3D, Material3D, Sky3D, Sprite3D, SpriteFacing, SpriteShape, SunShadows, Surface3D,
    Vertex3D,
};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EditorTransform3D {
    #[serde(default)]
    pub position: [f32; 3],
    #[serde(default, skip_serializing_if = "is_unrotated")]
    pub rotation: [f32; 3],
    #[serde(default = "unit_size")]
    pub size: [f32; 3],
}

fn is_unrotated(rotation: &[f32; 3]) -> bool {
    *rotation == [0.0; 3]
}

fn unit_size() -> [f32; 3] {
    [1.0; 3]
}

impl Default for EditorTransform3D {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            rotation: [0.0; 3],
            size: unit_size(),
        }
    }
}

impl EditorTransform3D {
    pub fn orientation(&self) -> Quat {
        let [pitch, yaw, roll] = self.rotation.map(f32::to_radians);
        Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll)
    }

    pub fn set_orientation(&mut self, orientation: Quat) {
        let (yaw, pitch, roll) = orientation.to_euler(EulerRot::YXZ);
        self.rotation = [pitch, yaw, roll].map(f32::to_degrees);
    }
}

pub(super) fn sorted_properties<S: serde::Serializer>(
    properties: &HashMap<String, String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    properties
        .iter()
        .collect::<BTreeMap<_, _>>()
        .serialize(serializer)
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneNode3D {
    pub id: u64,
    pub parent: Option<u64>,
    pub name: String,
    pub kind: EditorSceneNodeKind,
    pub position: Vec3,
    pub rotation: Quat,
    pub size: Vec3,
    pub visible: bool,
    pub properties: HashMap<String, String>,
}

impl SceneNode3D {
    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties.get(key).map(|value| value.trim())
    }

    pub fn number(&self, key: &str, default: f32) -> f32 {
        self.property(key)
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    }

    pub fn flag(&self, key: &str, default: bool) -> bool {
        match self.property(key) {
            Some("true" | "1" | "yes") => true,
            Some("false" | "0" | "no") => false,
            _ => default,
        }
    }

    pub fn glow(&self) -> f32 {
        self.number("glow", self.flag("glow", false) as u8 as f32)
    }

    pub fn color(&self, key: &str, default: Color) -> Color {
        parse_srgb_color(self.property(key), default)
    }

    pub fn shape(&self) -> BlockShape {
        self.property("shape")
            .and_then(BlockShape::named)
            .unwrap_or_default()
    }

    pub fn block_color(&self) -> Color {
        self.color("color", BLOCK_COLOR)
    }

    /// What the block is made of, with the numbers its material comes with
    /// where the scene doesn't set them.
    pub fn surface(&self) -> Surface3D {
        let material = self
            .property("surface")
            .and_then(Material3D::named)
            .unwrap_or_default();
        let bevel = match self.shape() {
            BlockShape::Box => self.number("bevel", self.size.abs().min_element() * 0.12),
            _ => 0.0,
        };
        let bevel = match material {
            Material3D::Water => self.number("flow", 0.0),
            _ => bevel.clamp(0.0, WIDEST_BEVEL),
        };
        let grain = match self.property("grain") {
            Some("x" | "X") => 0,
            Some("y" | "Y") => 1,
            Some("z" | "Z") => 2,
            _ => material.grain(self.size),
        };
        Surface3D {
            material,
            shine: self.number("shine", material.shine()),
            bevel,
            grain,
        }
    }

    /// Fills in where a vertex is on its face, for a block turned like this one.
    /// Both are measured from the block's middle, before it is turned.
    pub fn surface_vertex(&self, vertex: &mut Vertex3D, position: Vec3, normal: Vec3) {
        let surface = self.surface();
        let seed = (self.id % 97) as f32;
        vertex.surface = [surface.material as u32 as f32, surface.shine, surface.bevel, seed];
        vertex.flat = face_flat(position, normal, self.size, surface.grain);
    }

    pub fn block_mesh(&self) -> (Vec<Vertex3D>, Vec<u32>) {
        let (mut vertices, indices) = self.shape().mesh();
        let color = self.block_color();
        let steep = self.size.recip();
        for vertex in &mut vertices {
            let local = Vec3::from(vertex.position) * self.size;
            let facing = Vec3::from(vertex.normal) * steep;
            let (position, normal) = (self.rotation * local, self.rotation * facing);
            *vertex = Vertex3D::new(
                (self.position + position).to_array(),
                normal.normalize_or(Vec3::Y).to_array(),
                color,
            );
            self.surface_vertex(vertex, local, facing.normalize_or(Vec3::Y));
        }
        (vertices, indices)
    }

    pub fn forward(&self) -> Vec3 {
        self.rotation * Vec3::NEG_Z
    }

    pub fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.size, self.rotation, self.position)
    }

    pub fn corners(&self) -> [Vec3; 8] {
        let matrix = self.matrix();
        std::array::from_fn(|i| {
            let side = |bit: usize| if i >> bit & 1 == 1 { 0.5 } else { -0.5 };
            matrix.transform_point3(Vec3::new(side(0), side(1), side(2)))
        })
    }

    pub fn ray_hit(&self, origin: Vec3, direction: Vec3) -> Option<(f32, Vec3)> {
        let unturn = self.rotation.inverse();
        let start = unturn * (origin - self.position);
        let along = unturn * direction;
        let half = self.size.abs() * 0.5;
        let (mut near, mut far) = (0.0f32, f32::INFINITY);
        let mut normal = -along;
        for axis in 0..3 {
            if along[axis].abs() < 1e-8 {
                if start[axis].abs() > half[axis] {
                    return None;
                }
                continue;
            }
            let sign = along[axis].signum();
            let enter = (-sign * half[axis] - start[axis]) / along[axis];
            let leave = (sign * half[axis] - start[axis]) / along[axis];
            if enter > near {
                near = enter;
                normal = Vec3::ZERO;
                normal[axis] = -sign;
            }
            far = far.min(leave);
        }
        (near <= far).then(|| (near, (self.rotation * normal).normalize()))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SceneWorld3D {
    pub nodes: Vec<SceneNode3D>,
}

impl SceneWorld3D {
    pub fn load_from_path(path: impl AsRef<Path>) -> Result<Self, AssetError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|source| AssetError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_json(&text).map_err(|source| AssetError::Json {
            path: path.to_path_buf(),
            source,
        })
    }

    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str::<EditorSceneDocument>(text).map(|doc| Self::from_nodes(&doc.nodes))
    }

    pub fn from_nodes(nodes: &[EditorSceneNode]) -> Self {
        let by_id: HashMap<u64, &EditorSceneNode> =
            nodes.iter().map(|node| (node.id, node)).collect();
        let nodes = nodes
            .iter()
            .filter_map(|node| {
                let own = node.transform3d?;
                let mut position = Vec3::from(own.position);
                let mut rotation = own.orientation();
                let mut visible = node.visible;
                let mut seen = HashSet::from([node.id]);
                let mut above = node.parent;
                while let Some(parent) = above.and_then(|id| by_id.get(&id)) {
                    if !seen.insert(parent.id) {
                        break;
                    }
                    let transform = parent.transform3d.unwrap_or_default();
                    let turn = transform.orientation();
                    position = Vec3::from(transform.position) + turn * position;
                    rotation = turn * rotation;
                    visible &= parent.visible;
                    above = parent.parent;
                }
                Some(SceneNode3D {
                    id: node.id,
                    parent: node.parent,
                    name: node.name.clone(),
                    kind: node.kind,
                    position,
                    rotation,
                    size: Vec3::from(own.size),
                    visible,
                    properties: node.properties.clone(),
                })
            })
            .collect();
        Self { nodes }
    }

    pub fn node(&self, id: u64) -> Option<&SceneNode3D> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn find(&self, name: &str) -> Option<&SceneNode3D> {
        self.nodes.iter().find(|node| node.name == name)
    }

    pub fn of_kind(&self, kind: EditorSceneNodeKind) -> impl Iterator<Item = &SceneNode3D> {
        self.nodes
            .iter()
            .filter(move |node| node.kind == kind && node.visible)
    }

    pub fn camera(&self) -> Option<Camera3D> {
        let node = self.of_kind(EditorSceneNodeKind::Camera3d).next()?;
        let mut camera = Camera3D::new();
        let forward = node.forward();
        camera.position = node.position;
        camera.yaw = forward.x.atan2(-forward.z);
        camera.pitch = forward.y.clamp(-1.0, 1.0).asin();
        camera.fov_y = node.number("fov", 60.0).to_radians();
        Some(camera)
    }

    pub fn light(&self, frame: &mut Frame3D) {
        if let Some(sun) = self.of_kind(EditorSceneNodeKind::Light3d).next() {
            frame.light_dir = -sun.forward();
            frame.light_color = sun.color("color", Color::WHITE);
            frame.light_intensity = sun.number("energy", 0.8);
            frame.ambient_color = sun.color("ambient_color", Color::WHITE);
            frame.ambient_intensity = sun.number("ambient", 0.3);
            frame.ground_color = sun
                .property("ground_color")
                .map(|_| sun.color("ground_color", Color::WHITE));
            frame.clear_color = sun.color("sky", frame.clear_color);
            let plain = Look3D::default();
            frame.look = Look3D {
                bloom: sun.number("bloom", plain.bloom),
                bloom_from: sun.number("bloom_from", plain.bloom_from),
                soft_highlights: sun.flag("soft_highlights", plain.soft_highlights),
                saturation: sun.number("saturation", plain.saturation),
                contrast: sun.number("contrast", plain.contrast),
                corners: sun.number("corners", plain.corners),
                outline: frame.look.outline,
            };
            frame.sky = Sky3D {
                horizon: sun
                    .property("horizon")
                    .map(|_| sun.color("horizon", Color::WHITE)),
                haze: sun.number("haze", 0.0),
                clouds: sun.number("clouds", 0.0),
                stars: sun.number("stars", 0.0),
            };
            let radius = sun.number("shadows", 0.0);
            frame.shadows = (radius > 0.0).then_some(SunShadows {
                center: sun.position,
                radius,
            });
        }
        frame.lamps.extend(self.lamps());
    }

    pub fn lamps(&self) -> impl Iterator<Item = Lamp3D> + '_ {
        self.of_kind(EditorSceneNodeKind::Lamp3d).map(|lamp| {
            let corners = lamp.corners();
            let low = corners.iter().copied().fold(Vec3::INFINITY, Vec3::min);
            let high = corners.iter().copied().fold(Vec3::NEG_INFINITY, Vec3::max);
            Lamp3D {
                position: lamp.position,
                size: high - low,
                color: lamp.color("color", Color::WHITE),
                intensity: lamp.number("energy", 0.6),
                fade: lamp.number("fade", 0.25),
            }
        })
    }

    /// Every block with a surface.
    pub fn blocks(&self) -> impl Iterator<Item = &SceneNode3D> {
        self.of_kind(EditorSceneNodeKind::Block3d)
            .filter(|block| !block.shape().is_air())
    }

    /// The beams of light and the smoke, at this many seconds.
    pub fn air(&self, time: f32) -> Vec<Sprite3D> {
        let mut sprites = Vec::new();
        for block in self.of_kind(EditorSceneNodeKind::Block3d) {
            let (color, seed) = (block.block_color(), (block.id % 97) as f32 / 97.0);
            let along = block.rotation * Vec3::Y * block.size.y;
            match block.shape() {
                // `glow` is how bright it is.
                BlockShape::Beam => sprites.push(
                    Sprite3D::new(SpriteShape::Shaft, block.position, block.size.x * 0.5, color)
                        .facing(SpriteFacing::Along(along))
                        .brightness(block.number("glow", 0.3))
                        .seed(seed),
                ),
                BlockShape::Smoke => sprites.extend((0..SMOKE_PUFFS).map(|i| {
                    let life = (i as f32 / SMOKE_PUFFS as f32 + seed + time * SMOKE_SPEED / block.size.y.max(0.1)).fract();
                    let puff = block.position + along * (life - 0.5);
                    let radius = block.size.x * (0.22 + 0.4 * life);
                    Sprite3D::new(SpriteShape::Smoke, puff, radius, color)
                        .cover((life * 6.0).min(1.0) * block.number("glow", 0.8))
                        .life(life)
                        .seed(seed + i as f32 * 0.37)
                })),
                _ => {}
            }
        }
        sprites
    }

    pub fn mesh(&self) -> (Vec<Vertex3D>, Vec<u32>) {
        let mut all = (Vec::new(), Vec::new());
        for block in self.blocks() {
            let (vertices, indices) = block.block_mesh();
            let base = all.0.len() as u32;
            all.0.extend(vertices);
            all.1.extend(indices.into_iter().map(|index| base + index));
        }
        all
    }

    pub fn draw(&self, frame: &mut Frame3D, meshes: &BlockMeshes) {
        self.light(frame);
        let time = frame.time;
        frame.sprites.extend(self.air(time));
        for block in self.blocks() {
            frame.draw_mesh_transformed(
                DrawCmd3D::new(meshes.get(block.shape()), block.position)
                    .with_rotation(block.rotation)
                    .with_scale(block.size)
                    .with_tint(block.block_color())
                    .with_glow(block.glow())
                    .with_surface(block.surface()),
            );
        }
    }
}

const SMOKE_PUFFS: usize = 7;
/// Meters a second.
const SMOKE_SPEED: f32 = 0.7;
const WIDEST_BEVEL: f32 = 0.035;
const BLOCK_COLOR: Color = Color::rgb(0.38, 0.36, 0.32);

#[cfg(test)]
mod tests {
    use super::*;

    const SCENE: &str = r#"{"nodes":[
        {"id":1,"name":"room","kind":"Group",
         "transform3d":{"position":[10,0,0],"rotation":[0,90,0]}},
        {"id":2,"parent":1,"name":"wall","kind":"Block3d",
         "transform3d":{"position":[0,1,-4],"size":[6,2,1]},
         "properties":{"color":"255,0,0","solid":"false"}},
        {"id":3,"name":"sun","kind":"Light3d","visible":false,
         "transform3d":{"rotation":[-90,0,0]}},
        {"id":4,"name":"flat","kind":"Label"}
    ]}"#;

    #[test]
    fn children_turn_and_move_with_their_parent() {
        let world = SceneWorld3D::from_json(SCENE).unwrap();
        assert_eq!(
            world.nodes.len(),
            3,
            "a node with no 3d transform is left out"
        );
        let wall = world.find("wall").unwrap();
        assert!(wall.position.abs_diff_eq(Vec3::new(6.0, 1.0, 0.0), 1e-5));
        assert!(wall.forward().abs_diff_eq(Vec3::NEG_X, 1e-5));
        assert!(!wall.flag("solid", true));
        assert_eq!(wall.color("color", Color::WHITE), Color::RED);
        assert_eq!(world.of_kind(EditorSceneNodeKind::Light3d).count(), 0);
    }

    #[test]
    fn rays_hit_turned_boxes() {
        let world = SceneWorld3D::from_json(SCENE).unwrap();
        let wall = world.find("wall").unwrap();
        let (distance, normal) = wall
            .ray_hit(Vec3::new(0.0, 1.0, 2.5), Vec3::X)
            .expect("the turned wall is 6 deep here");
        assert!((distance - 5.5).abs() < 1e-4);
        assert!(normal.abs_diff_eq(Vec3::NEG_X, 1e-4));
        assert!(wall.ray_hit(Vec3::new(0.0, 1.0, 3.5), Vec3::X).is_none());
        assert!(wall.ray_hit(Vec3::new(9.0, 1.0, 0.0), Vec3::X).is_none());
    }

    #[test]
    fn a_parent_loop_does_not_hang() {
        let looped = r#"{"nodes":[
            {"id":1,"parent":2,"kind":"Group","transform3d":{}},
            {"id":2,"parent":1,"kind":"Group","transform3d":{}}]}"#;
        assert_eq!(SceneWorld3D::from_json(looped).unwrap().nodes.len(), 2);
    }

    #[test]
    fn saving_keeps_3d_data_and_leaves_2d_nodes_alone() {
        let doc: EditorSceneDocument = serde_json::from_str(SCENE).unwrap();
        let saved = serde_json::to_string(&doc).unwrap();
        assert_eq!(
            serde_json::from_str::<EditorSceneDocument>(&saved).unwrap(),
            doc
        );
        assert_eq!(saved.matches("transform3d").count(), 3);
        assert!(saved.contains(r#"{"color":"255,0,0","solid":"false"}"#));
    }
}
