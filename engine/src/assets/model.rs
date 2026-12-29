use std::collections::HashMap;
use std::path::Path;

use glam::{Mat3, Mat4, Quat, Vec3};
use gltf::animation::util::ReadOutputs;
use gltf::animation::Interpolation;

use super::{AssetError, Color};
use crate::renderer3d::Vertex3D;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Joint3D {
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Joint3D {
    fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.position)
    }

    fn lerp(&self, other: &Self, amount: f32) -> Self {
        Self {
            position: self.position.lerp(other.position, amount),
            rotation: self.rotation.slerp(other.rotation, amount),
            scale: self.scale.lerp(other.scale, amount),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pose3D {
    pub joints: Vec<Joint3D>,
}

impl Pose3D {
    pub fn blend(&mut self, other: &Pose3D, amount: f32) {
        for (joint, other) in self.joints.iter_mut().zip(&other.joints) {
            *joint = joint.lerp(other, amount.clamp(0.0, 1.0));
        }
    }
}

struct Node {
    name: String,
    parent: Option<usize>,
    rest: Joint3D,
}

struct Part {
    node: usize,
    skin: Option<usize>,
    vertices: Vec<Vertex3D>,
    indices: Vec<u32>,
    influences: Vec<([u16; 4], [f32; 4])>,
}

struct Skin {
    joints: Vec<(usize, Mat4)>,
}

enum Keys {
    Position(Vec<Vec3>),
    Rotation(Vec<Quat>),
    Scale(Vec<Vec3>),
}

struct Track {
    node: usize,
    times: Vec<f32>,
    keys: Keys,
    steps: bool,
}

struct Clip {
    name: String,
    seconds: f32,
    tracks: Vec<Track>,
}

pub struct Model3D {
    nodes: Vec<Node>,
    parents_first: Vec<usize>,
    parts: Vec<Part>,
    skins: Vec<Skin>,
    clips: Vec<Clip>,
}

impl Model3D {
    pub fn load_from_path(path: impl AsRef<Path>) -> Result<Self, AssetError> {
        let path = path.as_ref();
        let imported = gltf::import(path).map_err(|error| error.to_string());
        imported
            .and_then(|(document, buffers, _)| Self::read(&document, &buffers))
            .map_err(|message| AssetError::Mesh {
                path: path.to_path_buf(),
                message,
            })
    }

    pub fn from_glb(bytes: &[u8]) -> Result<Self, String> {
        let (document, buffers, _) = gltf::import_slice(bytes).map_err(|e| e.to_string())?;
        Self::read(&document, &buffers)
    }

    fn read(document: &gltf::Document, buffers: &[gltf::buffer::Data]) -> Result<Self, String> {
        let data = |buffer: gltf::Buffer| Some(&buffers[buffer.index()].0[..]);
        let mut nodes: Vec<Node> = document
            .nodes()
            .map(|node| {
                let (position, rotation, scale) = node.transform().decomposed();
                Node {
                    name: node.name().unwrap_or_default().to_string(),
                    parent: None,
                    rest: Joint3D {
                        position: position.into(),
                        rotation: Quat::from_array(rotation).normalize(),
                        scale: scale.into(),
                    },
                }
            })
            .collect();
        for node in document.nodes() {
            for child in node.children() {
                nodes[child.index()].parent = Some(node.index());
            }
        }
        let mut parents_first: Vec<usize> = (0..nodes.len())
            .filter(|&index| nodes[index].parent.is_none())
            .collect();
        let children: Vec<Vec<usize>> = document
            .nodes()
            .map(|node| node.children().map(|child| child.index()).collect())
            .collect();
        let mut next = 0;
        while next < parents_first.len() {
            parents_first.extend(&children[parents_first[next]]);
            next += 1;
        }

        let skins = document
            .skins()
            .map(|skin| {
                let reader = skin.reader(data);
                let mut binds = reader.read_inverse_bind_matrices().into_iter().flatten();
                Skin {
                    joints: skin
                        .joints()
                        .map(|joint| {
                            let bind = binds.next().map(|m| Mat4::from_cols_array_2d(&m));
                            (joint.index(), bind.unwrap_or_default())
                        })
                        .collect(),
                }
            })
            .collect();

        let mut parts = Vec::new();
        for node in document.nodes() {
            for primitive in node.mesh().iter().flat_map(|mesh| mesh.primitives()) {
                if primitive.mode() != gltf::mesh::Mode::Triangles {
                    continue;
                }
                let reader = primitive.reader(data);
                let Some(positions) = reader.read_positions() else {
                    continue;
                };
                let positions: Vec<[f32; 3]> = positions.collect();
                let indices: Vec<u32> = match reader.read_indices() {
                    Some(indices) => indices.into_u32().collect(),
                    None => (0..positions.len() as u32).collect(),
                };
                if !indices.len().is_multiple_of(3)
                    || indices.iter().any(|&i| i as usize >= positions.len())
                {
                    return Err(format!(
                        "part of '{}' is not made of whole triangles",
                        node.name().unwrap_or("unnamed")
                    ));
                }
                let normals = match reader.read_normals() {
                    Some(normals) => normals.map(Vec3::from).collect(),
                    None => smooth_normals(&positions, &indices),
                };
                let base = primitive
                    .material()
                    .pbr_metallic_roughness()
                    .base_color_factor();
                let mut colors = reader
                    .read_colors(0)
                    .map(|colors| colors.into_rgba_f32())
                    .into_iter()
                    .flatten();
                let vertices = positions
                    .iter()
                    .zip(normals)
                    .map(|(&position, normal)| {
                        let own = colors.next().unwrap_or([1.0; 4]);
                        let [r, g, b, a] = std::array::from_fn(|i| base[i] * own[i]);
                        Vertex3D::new(position, normal.to_array(), Color { r, g, b, a })
                    })
                    .collect();
                let influences = match (reader.read_joints(0), reader.read_weights(0)) {
                    (Some(joints), Some(weights)) => {
                        joints.into_u16().zip(weights.into_f32()).collect()
                    }
                    _ => Vec::new(),
                };
                parts.push(Part {
                    node: node.index(),
                    skin: node.skin().map(|skin| skin.index()),
                    vertices,
                    indices,
                    influences,
                });
            }
        }
        if parts.is_empty() {
            return Err("file did not contain any readable mesh primitives".into());
        }

        let clips = document
            .animations()
            .map(|animation| {
                let tracks: Vec<Track> = animation
                    .channels()
                    .filter_map(|channel| {
                        let reader = channel.reader(data);
                        let interpolation = channel.sampler().interpolation();
                        let mut track = Track {
                            node: channel.target().node().index(),
                            times: reader.read_inputs()?.collect(),
                            keys: match reader.read_outputs()? {
                                ReadOutputs::Translations(keys) => {
                                    Keys::Position(keys.map(Vec3::from).collect())
                                }
                                ReadOutputs::Rotations(keys) => Keys::Rotation(
                                    keys.into_f32()
                                        .map(|key| Quat::from_array(key).normalize())
                                        .collect(),
                                ),
                                ReadOutputs::Scales(keys) => {
                                    Keys::Scale(keys.map(Vec3::from).collect())
                                }
                                ReadOutputs::MorphTargetWeights(_) => return None,
                            },
                            steps: interpolation == Interpolation::Step,
                        };
                        if interpolation == Interpolation::CubicSpline {
                            track.drop_tangents();
                        }
                        (!track.times.is_empty() && track.keys.len() == track.times.len())
                            .then_some(track)
                    })
                    .collect();
                Clip {
                    name: animation.name().unwrap_or_default().to_string(),
                    seconds: tracks
                        .iter()
                        .filter_map(|track| track.times.last())
                        .fold(0.0, |longest, &time| longest.max(time)),
                    tracks,
                }
            })
            .collect();

        Ok(Self {
            nodes,
            parents_first,
            parts,
            skins,
            clips,
        })
    }

    pub fn clip_names(&self) -> impl Iterator<Item = &str> {
        self.clips.iter().map(|clip| clip.name.as_str())
    }

    pub fn clip_seconds(&self, name: &str) -> Option<f32> {
        self.clip(name).map(|clip| clip.seconds)
    }

    pub fn joint(&self, name: &str) -> Option<usize> {
        self.nodes.iter().position(|node| node.name == name)
    }

    pub fn rest(&self) -> Pose3D {
        Pose3D {
            joints: self.nodes.iter().map(|node| node.rest).collect(),
        }
    }

    pub fn pose(&self, clip: &str, seconds: f32) -> Pose3D {
        let mut pose = self.rest();
        if let Some(clip) = self.clip(clip) {
            let at = match clip.seconds > 0.0 {
                true => seconds.rem_euclid(clip.seconds),
                false => 0.0,
            };
            for track in &clip.tracks {
                track.apply(at, &mut pose.joints[track.node]);
            }
        }
        pose
    }

    pub fn places(&self, pose: &Pose3D) -> Vec<Mat4> {
        let mut places = vec![Mat4::IDENTITY; self.nodes.len()];
        for &index in &self.parents_first {
            let above = self.nodes[index]
                .parent
                .map_or(Mat4::IDENTITY, |p| places[p]);
            places[index] = above * pose.joints[index].matrix();
        }
        places
    }

    pub fn mesh(&self, pose: &Pose3D, root: Mat4) -> (Vec<Vertex3D>, Vec<u32>) {
        let places = self.places(pose);
        let mut vertices = Vec::with_capacity(self.parts.iter().map(|part| part.vertices.len()).sum());
        let mut indices = Vec::with_capacity(self.parts.iter().map(|part| part.indices.len()).sum());
        for part in &self.parts {
            let base = vertices.len() as u32;
            let skin = part.skin.filter(|_| !part.influences.is_empty());
            if let Some(skin) = skin.map(|index| &self.skins[index]) {
                let bones: Vec<(Mat4, Mat3)> = skin
                    .joints
                    .iter()
                    .map(|&(node, bind)| with_normals(root * places[node] * bind))
                    .collect();
                for (vertex, (joints, weights)) in part.vertices.iter().zip(&part.influences) {
                    let mut position = Vec3::ZERO;
                    let mut normal = Vec3::ZERO;
                    for (&joint, &weight) in joints.iter().zip(weights) {
                        // Most of a body follows one or two of its four joints.
                        if weight == 0.0 {
                            continue;
                        }
                        let Some((place, turn)) = bones.get(joint as usize) else {
                            continue;
                        };
                        position += place.transform_point3(vertex.position.into()) * weight;
                        normal += *turn * Vec3::from(vertex.normal) * weight;
                    }
                    vertices.push(moved(vertex, position, normal));
                }
            } else {
                let (place, turn) = with_normals(root * places[part.node]);
                vertices.extend(part.vertices.iter().map(|vertex| {
                    let position = place.transform_point3(vertex.position.into());
                    moved(vertex, position, turn * Vec3::from(vertex.normal))
                }));
            }
            let mirrored = skin.is_none() && (root * places[part.node]).determinant() < 0.0;
            for triangle in part.indices.chunks_exact(3) {
                let [a, b, c] = [triangle[0], triangle[1], triangle[2]].map(|i| base + i);
                indices.extend(if mirrored { [a, c, b] } else { [a, b, c] });
            }
        }
        (vertices, indices)
    }

    pub fn turn(&self, pose: &mut Pose3D, joint: usize, rotation: Quat) {
        let above = self.nodes[joint].parent.map_or(Quat::IDENTITY, |parent| {
            self.places(pose)[parent].to_scale_rotation_translation().1
        });
        let own = &mut pose.joints[joint].rotation;
        *own = (above.inverse() * rotation * above * *own).normalize();
    }

    pub fn reach(&self, pose: &mut Pose3D, limb: [usize; 3], target: Vec3, bend: Vec3) {
        let spots = |pose: &Pose3D| {
            let places = self.places(pose);
            limb.map(|joint| places[joint].w_axis.truncate())
        };
        let [start, middle, end] = spots(pose);
        let (upper, lower) = (start.distance(middle), middle.distance(end));
        let line = target - start;
        let distance = line
            .length()
            .clamp((upper - lower).abs() + 1e-4, upper + lower - 1e-4);
        let along = line.normalize_or(Vec3::Y);
        let out = (bend - along * bend.dot(along)).normalize_or(along.any_orthonormal_vector());
        let reached = (upper * upper - lower * lower + distance * distance) / (2.0 * distance);
        let height = (upper * upper - reached * reached).max(0.0).sqrt();
        let elbow = start + along * reached + out * height;
        let swing = |from: Vec3, to: Vec3| {
            Quat::from_rotation_arc(from.normalize_or(Vec3::Y), to.normalize_or(Vec3::Y))
        };
        self.turn(pose, limb[0], swing(middle - start, elbow - start));
        let [_, middle, end] = spots(pose);
        self.turn(
            pose,
            limb[1],
            swing(end - middle, start + along * distance - middle),
        );
    }

    fn clip(&self, name: &str) -> Option<&Clip> {
        self.clips.iter().find(|clip| clip.name == name)
    }
}

impl Keys {
    fn len(&self) -> usize {
        match self {
            Keys::Position(keys) | Keys::Scale(keys) => keys.len(),
            Keys::Rotation(keys) => keys.len(),
        }
    }
}

impl Track {
    fn drop_tangents(&mut self) {
        fn middles<T: Copy>(keys: &mut Vec<T>) {
            *keys = keys.chunks_exact(3).map(|key| key[1]).collect();
        }
        match &mut self.keys {
            Keys::Position(keys) | Keys::Scale(keys) => middles(keys),
            Keys::Rotation(keys) => middles(keys),
        }
    }

    fn apply(&self, at: f32, joint: &mut Joint3D) {
        let after = self.times.partition_point(|&time| time <= at);
        let from = after.saturating_sub(1);
        let to = after.min(self.times.len() - 1);
        let gap = self.times[to] - self.times[from];
        let amount = match gap > 0.0 && !self.steps {
            true => (at - self.times[from]) / gap,
            false => 0.0,
        };
        match &self.keys {
            Keys::Position(keys) => joint.position = keys[from].lerp(keys[to], amount),
            Keys::Rotation(keys) => joint.rotation = keys[from].slerp(keys[to], amount),
            Keys::Scale(keys) => joint.scale = keys[from].lerp(keys[to], amount),
        }
    }
}

fn with_normals(place: Mat4) -> (Mat4, Mat3) {
    (place, Mat3::from_mat4(place).inverse().transpose())
}

fn moved(vertex: &Vertex3D, position: Vec3, normal: Vec3) -> Vertex3D {
    Vertex3D {
        position: position.to_array(),
        normal: normal.normalize_or_zero().to_array(),
        ..*vertex
    }
}

fn smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<Vec3> {
    let key = |position: &[f32; 3]| position.map(f32::to_bits);
    let mut sums: HashMap<[u32; 3], Vec3> = HashMap::new();
    for triangle in indices.chunks_exact(3) {
        let corners = [0, 1, 2].map(|i| positions[triangle[i] as usize]);
        let [a, b, c] = corners.map(Vec3::from);
        let facing = (b - a).cross(c - a);
        for corner in &corners {
            *sums.entry(key(corner)).or_default() += facing;
        }
    }
    positions
        .iter()
        .map(|position| {
            sums.get(&key(position))
                .map_or(Vec3::Y, |sum| sum.normalize_or(Vec3::Y))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glb(json: &str, floats: &[f32], joints: &[u8]) -> Vec<u8> {
        let mut data: Vec<u8> = floats.iter().flat_map(|f| f.to_le_bytes()).collect();
        data.extend(joints);
        let mut text = json.replace("BYTES", &data.len().to_string()).into_bytes();
        text.resize(text.len().next_multiple_of(4), b' ');
        let mut file = b"glTF".to_vec();
        let word = |file: &mut Vec<u8>, value: usize| file.extend((value as u32).to_le_bytes());
        word(&mut file, 2);
        word(&mut file, 28 + text.len() + data.len());
        word(&mut file, text.len());
        file.extend(b"JSON");
        file.extend(text);
        word(&mut file, data.len());
        file.extend(b"BIN\0");
        file.extend(data);
        file
    }

    fn swinging_triangle() -> Model3D {
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let mut floats = vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, -1.0];
        floats.extend([1.0, 0.0, 0.0, 0.0].repeat(3));
        floats.extend([0.0, 1.0]);
        floats.extend([0.0, 0.0, 0.0, 1.0, 0.0, half, 0.0, half]);
        let json = r#"{"asset":{"version":"2.0"},
            "nodes":[
                {"name":"root","translation":[0,2,0],"children":[1]},
                {"name":"bone","translation":[1,0,0]},
                {"name":"skinned","mesh":0,"skin":0},
                {"name":"plain","mesh":1,"translation":[5,0,0],"scale":[2,2,2]}],
            "skins":[{"joints":[1]}],
            "materials":[{"pbrMetallicRoughness":{"baseColorFactor":[1,0.5,0,1]}}],
            "meshes":[
                {"primitives":[{"attributes":{"POSITION":0,"WEIGHTS_0":1,"JOINTS_0":4}}]},
                {"primitives":[{"attributes":{"POSITION":0},"material":0}]}],
            "animations":[{"name":"swing",
                "samplers":[{"input":2,"output":3}],
                "channels":[{"sampler":0,"target":{"node":1,"path":"rotation"}}]}],
            "buffers":[{"byteLength":BYTES}],
            "bufferViews":[
                {"buffer":0,"byteOffset":0,"byteLength":36},
                {"buffer":0,"byteOffset":36,"byteLength":48},
                {"buffer":0,"byteOffset":84,"byteLength":8},
                {"buffer":0,"byteOffset":92,"byteLength":32},
                {"buffer":0,"byteOffset":124,"byteLength":12}],
            "accessors":[
                {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,-1],"max":[1,0,0]},
                {"bufferView":1,"componentType":5126,"count":3,"type":"VEC4"},
                {"bufferView":2,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]},
                {"bufferView":3,"componentType":5126,"count":2,"type":"VEC4"},
                {"bufferView":4,"componentType":5121,"count":3,"type":"VEC4"}]}"#;
        Model3D::from_glb(&glb(json, &floats, &[0; 12])).unwrap()
    }

    fn corner(vertices: &[Vertex3D], index: usize) -> Vec3 {
        vertices[index].position.into()
    }

    #[test]
    fn parts_keep_their_place_size_and_color() {
        let model = swinging_triangle();
        let (vertices, indices) = model.mesh(&model.rest(), Mat4::IDENTITY);
        assert_eq!(indices, [0, 1, 2, 3, 4, 5]);
        assert!(corner(&vertices, 1).abs_diff_eq(Vec3::new(2.0, 2.0, 0.0), 1e-5));
        assert!(corner(&vertices, 4).abs_diff_eq(Vec3::new(7.0, 0.0, 0.0), 1e-5));
        assert_eq!(vertices[4].color, [1.0, 0.5, 0.0, 1.0]);
        assert!(Vec3::from(vertices[4].normal).abs_diff_eq(Vec3::Y, 1e-5));
    }

    #[test]
    fn clips_move_the_skin_and_loop() {
        let model = swinging_triangle();
        assert_eq!(model.clip_names().collect::<Vec<_>>(), ["swing"]);
        assert_eq!(model.clip_seconds("swing"), Some(1.0));
        let tip = |pose: &Pose3D| {
            let (vertices, _) = model.mesh(pose, Mat4::IDENTITY);
            corner(&vertices, 1) - corner(&vertices, 0)
        };
        let halfway = Quat::from_rotation_y(std::f32::consts::FRAC_PI_4) * Vec3::X;
        assert!(tip(&model.pose("swing", 0.0)).abs_diff_eq(Vec3::X, 1e-5));
        assert!(tip(&model.pose("swing", 0.5)).abs_diff_eq(halfway, 1e-5));
        assert!(tip(&model.pose("swing", 3.5)).abs_diff_eq(halfway, 1e-4));
        assert!(tip(&model.pose("no such clip", 0.5)).abs_diff_eq(Vec3::X, 1e-5));
        let mut mixed = model.rest();
        mixed.blend(&model.pose("swing", 0.999_999), 0.5);
        assert!(tip(&mixed).abs_diff_eq(halfway, 1e-3));
    }

    #[test]
    fn limbs_reach_for_a_point_and_stretch_when_it_is_too_far() {
        let node = |parent: Option<usize>| Node {
            name: String::new(),
            parent,
            rest: Joint3D {
                position: Vec3::Y * parent.map_or(0.0, |_| 2.0),
                rotation: Quat::from_rotation_y(0.4),
                scale: Vec3::splat(1.5),
            },
        };
        let arm = Model3D {
            nodes: vec![node(None), node(Some(0)), node(Some(1)), node(Some(2))],
            parents_first: vec![0, 1, 2, 3],
            parts: Vec::new(),
            skins: Vec::new(),
            clips: Vec::new(),
        };
        let hand = |pose: &Pose3D| arm.places(pose)[3].w_axis.truncate();
        let shoulder = arm.places(&arm.rest())[1].w_axis.truncate();
        let near = shoulder + Vec3::new(3.0, -1.0, 4.0);
        let mut pose = arm.rest();
        arm.reach(&mut pose, [1, 2, 3], near, Vec3::NEG_Y);
        assert!(hand(&pose).abs_diff_eq(near, 1e-3), "{}", hand(&pose));
        let elbow = arm.places(&pose)[2].w_axis.truncate();
        assert!(
            elbow.y < (shoulder.y + near.y) / 2.0,
            "the elbow should hang down"
        );

        arm.reach(
            &mut pose,
            [1, 2, 3],
            shoulder + Vec3::X * 100.0,
            Vec3::NEG_Y,
        );
        let toward = (hand(&pose) - shoulder).normalize();
        assert!(toward.abs_diff_eq(Vec3::X, 1e-2), "{toward}");
    }
}
