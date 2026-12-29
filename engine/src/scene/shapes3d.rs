use std::collections::HashMap;
use std::f32::consts::TAU;

use glam::{Vec2, Vec3};

use crate::assets::Color;
use crate::renderer3d::{MeshId, Vertex3D};

const SIDES: usize = 24;
const RINGS: usize = 12;

type Mesh = (Vec<Vertex3D>, Vec<u32>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlockShape {
    #[default]
    Box,
    Cylinder,
    Ball,
    Cone,
    Wedge,
    Gable,
    Flare,
    Ring,
    /// A shaft of light, coming in at its top. Light, not something to hit.
    Beam,
    /// Smoke rising from its bottom to its top.
    Smoke,
    /// A ball of clumped leaves.
    Leaves,
    /// A box carved round at its edges and corners.
    Soft,
    /// A hollow pipe, open at both ends.
    Pipe,
}

impl BlockShape {
    pub const ALL: [BlockShape; 13] = [
        Self::Box,
        Self::Cylinder,
        Self::Ball,
        Self::Cone,
        Self::Wedge,
        Self::Gable,
        Self::Flare,
        Self::Ring,
        Self::Beam,
        Self::Smoke,
        Self::Leaves,
        Self::Soft,
        Self::Pipe,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Box => "box",
            Self::Cylinder => "cylinder",
            Self::Ball => "ball",
            Self::Cone => "cone",
            Self::Wedge => "wedge",
            Self::Gable => "gable",
            Self::Flare => "flare",
            Self::Ring => "ring",
            Self::Beam => "beam",
            Self::Smoke => "smoke",
            Self::Leaves => "leaves",
            Self::Soft => "soft",
            Self::Pipe => "pipe",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|shape| shape.name().eq_ignore_ascii_case(name.trim()))
    }

    /// Light or smoke, with nothing to touch or cast a shadow.
    pub fn is_air(self) -> bool {
        matches!(self, Self::Beam | Self::Smoke)
    }

    pub fn mesh(self) -> Mesh {
        let flat = |x: f32, y: f32| Vec2::new(x, y);
        match self {
            Self::Box | Self::Beam | Self::Smoke => prism(&[
                flat(-0.5, -0.5),
                flat(0.5, -0.5),
                flat(0.5, 0.5),
                flat(-0.5, 0.5),
            ]),
            Self::Wedge => prism(&[flat(-0.5, -0.5), flat(0.5, -0.5), flat(-0.5, 0.5)]),
            Self::Gable => gable(),
            Self::Cylinder => round(&[(0.5, -0.5), (0.5, 0.5)]),
            Self::Cone => round(&[(0.5, -0.5), (0.0, 0.5)]),
            Self::Flare => round(&[(0.5, -0.5), (0.3, 0.5)]),
            Self::Ring => ring(),
            Self::Ball => ball(),
            Self::Leaves => leaves(),
            Self::Soft => soft(),
            Self::Pipe => pipe(),
        }
    }
}

pub struct BlockMeshes([MeshId; BlockShape::ALL.len()]);

impl BlockMeshes {
    pub fn new(mut create: impl FnMut(&[Vertex3D], &[u32]) -> MeshId) -> Self {
        Self(BlockShape::ALL.map(|shape| {
            let (vertices, indices) = shape.mesh();
            create(&vertices, &indices)
        }))
    }

    pub fn get(&self, shape: BlockShape) -> MeshId {
        self.0[shape as usize]
    }
}

fn point(mesh: &mut Mesh, position: Vec3, normal: Vec3) -> u32 {
    let vertex = Vertex3D::new(position.to_array(), normal.to_array(), Color::WHITE);
    mesh.0.push(vertex);
    mesh.0.len() as u32 - 1
}

fn face(mesh: &mut Mesh, corners: &[Vec3]) {
    let normal = (corners[1] - corners[0])
        .cross(corners[2] - corners[0])
        .normalize();
    let ids: Vec<u32> = corners
        .iter()
        .map(|corner| point(mesh, *corner, normal))
        .collect();
    for i in 1..ids.len() - 1 {
        mesh.1.extend([ids[0], ids[i], ids[i + 1]]);
    }
}

fn prism(side: &[Vec2]) -> Mesh {
    let mut mesh = Mesh::default();
    let at = |p: Vec2, x: f32| Vec3::new(x, p.y, p.x);
    let near: Vec<Vec3> = side.iter().rev().map(|p| at(*p, 0.5)).collect();
    let far: Vec<Vec3> = side.iter().map(|p| at(*p, -0.5)).collect();
    face(&mut mesh, &near);
    face(&mut mesh, &far);
    for (i, a) in side.iter().enumerate() {
        let b = side[(i + 1) % side.len()];
        face(
            &mut mesh,
            &[at(*a, -0.5), at(*a, 0.5), at(b, 0.5), at(b, -0.5)],
        );
    }
    mesh
}

fn gable() -> Mesh {
    prism(&[
        Vec2::new(-0.5, -0.5),
        Vec2::new(0.5, -0.5),
        Vec2::new(0.0, 0.5),
    ])
}

fn around(side: usize) -> Vec3 {
    let (sin, cos) = (side as f32 / SIDES as f32 * TAU).sin_cos();
    Vec3::new(cos, 0.0, -sin)
}

fn round(outline: &[(f32, f32); 2]) -> Mesh {
    let mut mesh = Mesh::default();
    let [(low, bottom), (high, top)] = *outline;
    let slope = (low - high) / (top - bottom);
    let ring = |radius: f32, height: f32, side: usize| around(side) * radius + Vec3::Y * height;
    for side in 0..SIDES {
        let normal = |side: usize| (around(side) + Vec3::Y * slope).normalize();
        let next = side + 1;
        let ids = [
            (ring(low, bottom, side), normal(side)),
            (ring(low, bottom, next), normal(next)),
            (ring(high, top, next), normal(next)),
            (ring(high, top, side), normal(side)),
        ]
        .map(|(position, normal)| point(&mut mesh, position, normal));
        mesh.1.extend([ids[0], ids[1], ids[2]]);
        if high > 0.0 {
            mesh.1.extend([ids[0], ids[2], ids[3]]);
        }
    }
    let bottom_ring: Vec<Vec3> = (0..SIDES).rev().map(|s| ring(low, bottom, s)).collect();
    face(&mut mesh, &bottom_ring);
    if high > 0.0 {
        let top_ring: Vec<Vec3> = (0..SIDES).map(|s| ring(high, top, s)).collect();
        face(&mut mesh, &top_ring);
    }
    mesh
}

/// A hoop lying flat, a fifth as thick as it is wide.
fn ring() -> Mesh {
    const THICK: f32 = 0.1;
    const TURNS: usize = 12;
    let mut mesh = Mesh::default();
    for side in 0..=SIDES {
        for turn in 0..=TURNS {
            let (sin, cos) = (turn as f32 / TURNS as f32 * TAU).sin_cos();
            let position = around(side) * (0.5 - THICK + THICK * cos) + Vec3::Y * 0.5 * sin;
            let normal = (around(side) * cos / THICK + Vec3::Y * sin / 0.5).normalize();
            point(&mut mesh, position, normal);
        }
    }
    let row = TURNS as u32 + 1;
    for side in 0..SIDES as u32 {
        for turn in 0..TURNS as u32 {
            let a = side * row + turn;
            mesh.1.extend([a, a + row, a + row + 1, a, a + row + 1, a + 1]);
        }
    }
    mesh
}

fn ball() -> Mesh {
    let mut mesh = Mesh::default();
    for ring in 0..=RINGS {
        let (sin, cos) = (ring as f32 / RINGS as f32 * TAU * 0.5).sin_cos();
        for side in 0..=SIDES {
            let normal = around(side) * sin - Vec3::Y * cos;
            point(&mut mesh, normal * 0.5, normal);
        }
    }
    let row = SIDES as u32 + 1;
    for ring in 0..RINGS as u32 {
        for side in 0..SIDES as u32 {
            let a = ring * row + side;
            if ring > 0 {
                mesh.1.extend([a, a + 1, a + row]);
            }
            if ring + 1 < RINGS as u32 {
                mesh.1.extend([a + 1, a + row + 1, a + row]);
            }
        }
    }
    mesh
}

/// Rounded over the outer quarter of each side.
fn soft() -> Mesh {
    const ROUND: f32 = 0.25;
    const STEPS: usize = 4;
    let mut stops: Vec<f32> = (0..=STEPS)
        .map(|i| {
            let slant = (i as f32 / STEPS as f32 * TAU / 8.0).tan();
            0.5 - ROUND + ROUND * slant
        })
        .collect();
    stops = stops.iter().rev().map(|at| -at).chain(stops.iter().copied()).collect();
    let mut mesh = Mesh::default();
    for axis in 0..3 {
        for side in [-0.5, 0.5] {
            let first = mesh.0.len() as u32;
            for b in &stops {
                for a in &stops {
                    let mut cube = Vec3::ZERO;
                    cube[axis] = side;
                    cube[(axis + 1) % 3] = *a;
                    cube[(axis + 2) % 3] = *b;
                    let middle = cube.clamp(Vec3::splat(ROUND - 0.5), Vec3::splat(0.5 - ROUND));
                    let normal = (cube - middle).normalize();
                    point(&mut mesh, middle + normal * ROUND, normal);
                }
            }
            let row = stops.len() as u32;
            for b in 0..row - 1 {
                for a in 0..row - 1 {
                    let i = first + b * row + a;
                    let [i, n, m, o] = [i, i + 1, i + row, i + row + 1];
                    if side > 0.0 {
                        mesh.1.extend([i, n, o, i, o, m]);
                    } else {
                        mesh.1.extend([i, o, n, i, m, o]);
                    }
                }
            }
        }
    }
    mesh
}

/// Its wall is a tenth as thick as it is wide.
fn pipe() -> Mesh {
    let walls = [((0.5, -0.5), (0.5, 0.5)), ((0.5, 0.5), (0.4, 0.5)), ((0.4, 0.5), (0.4, -0.5)), ((0.4, -0.5), (0.5, -0.5))];
    let mut mesh = Mesh::default();
    for ((from, low), (to, high)) in walls {
        for side in 0..SIDES {
            let normal = |side: usize| (around(side) * (high - low) + Vec3::Y * (from - to)).normalize();
            let at = |radius: f32, height: f32, side: usize| around(side) * radius + Vec3::Y * height;
            let ids = [(from, low, side), (from, low, side + 1), (to, high, side + 1), (to, high, side)]
                .map(|(radius, height, side)| point(&mut mesh, at(radius, height, side), normal(side)));
            mesh.1.extend([ids[0], ids[1], ids[2], ids[0], ids[2], ids[3]]);
        }
    }
    mesh
}

const CLUMPS: usize = 22;

/// A ball with smaller balls pushing out of it.
fn leaves() -> Mesh {
    let clumps: Vec<Vec3> = (0..CLUMPS)
        .map(|i| {
            let up = 1.0 - 2.0 * (i as f32 + 0.5) / CLUMPS as f32;
            let turn = i as f32 * 2.399_963;
            let out = (1.0 - up * up).sqrt();
            Vec3::new(out * turn.cos(), up, out * turn.sin()) * (0.31 + 0.05 * (i as f32 * 2.7).sin())
        })
        .collect();
    let mut mesh = ball();
    for vertex in &mut mesh.0 {
        let ahead = Vec3::from(vertex.normal);
        let reach = |clump: &Vec3| {
            let along = ahead.dot(*clump);
            let left = 0.2f32.powi(2) - (clump.length_squared() - along * along);
            if left > 0.0 { along + left.sqrt() } else { 0.0 }
        };
        let far = clumps.iter().map(reach).fold(0.0, f32::max);
        vertex.position = (ahead * far).to_array();
    }
    let places = || mesh.0.iter().map(|vertex| Vec3::from(vertex.position));
    let low = places().fold(Vec3::MAX, Vec3::min);
    let high = places().fold(Vec3::MIN, Vec3::max);
    let size = high - low;
    for vertex in &mut mesh.0 {
        vertex.position = ((Vec3::from(vertex.position) - low) / size - 0.5).to_array();
    }
    // Each corner faces the way its triangles do on average. The grid repeats
    // some corners, so they are matched by where they are.
    let place = |at: [f32; 3]| at.map(|x| (x * 1e4).round() as i32);
    let mut facing: HashMap<[i32; 3], Vec3> = HashMap::new();
    for t in mesh.1.chunks_exact(3) {
        let [a, b, c] = [0, 1, 2].map(|i| mesh.0[t[i] as usize].position);
        let normal = (Vec3::from(b) - Vec3::from(a)).cross(Vec3::from(c) - Vec3::from(a));
        for corner in [a, b, c] {
            *facing.entry(place(corner)).or_default() += normal;
        }
    }
    for vertex in &mut mesh.0 {
        vertex.normal = facing[&place(vertex.position)].normalize().to_array();
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_fill_their_box_and_face_outwards() {
        for shape in BlockShape::ALL {
            assert_eq!(BlockShape::named(shape.name()), Some(shape));
            let (vertices, indices) = shape.mesh();
            let at = |i: u32| Vec3::from(vertices[i as usize].position);
            let low = vertices.iter().map(|v| Vec3::from(v.position));
            let (low, high) = low.fold((Vec3::MAX, Vec3::MIN), |(l, h), p| (l.min(p), h.max(p)));
            assert!(low.abs_diff_eq(Vec3::splat(-0.5), 1e-5), "{shape:?} {low}");
            assert!(high.abs_diff_eq(Vec3::splat(0.5), 1e-5), "{shape:?} {high}");
            let middle = vertices
                .iter()
                .map(|v| Vec3::from(v.position))
                .sum::<Vec3>()
                / vertices.len() as f32;
            for t in indices.chunks_exact(3) {
                let (a, b, c) = (at(t[0]), at(t[1]), at(t[2]));
                let facing = (b - a).cross(c - a);
                assert!(facing.length() > 1e-6, "{shape:?} has a flat triangle");
                let hollow = matches!(shape, BlockShape::Ring | BlockShape::Pipe);
                assert!(hollow || facing.dot((a + b + c) / 3.0 - middle) > 0.0, "{shape:?}");
                let normal = Vec3::from(vertices[t[0] as usize].normal);
                // A ring filling a cube is squeezed far more than one in use.
                // Leaves are smoothed over the creases between their clumps.
                let close = match shape {
                    BlockShape::Ring => 0.5,
                    BlockShape::Leaves => 0.3,
                    _ => 0.7,
                };
                assert!(facing.normalize().dot(normal) > close, "{shape:?} normals");
            }
        }
    }
}
