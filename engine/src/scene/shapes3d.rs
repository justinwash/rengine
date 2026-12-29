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
}

impl BlockShape {
    pub const ALL: [BlockShape; 6] = [
        Self::Box,
        Self::Cylinder,
        Self::Ball,
        Self::Cone,
        Self::Wedge,
        Self::Gable,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Box => "box",
            Self::Cylinder => "cylinder",
            Self::Ball => "ball",
            Self::Cone => "cone",
            Self::Wedge => "wedge",
            Self::Gable => "gable",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|shape| shape.name().eq_ignore_ascii_case(name.trim()))
    }

    pub fn mesh(self) -> Mesh {
        let flat = |x: f32, y: f32| Vec2::new(x, y);
        match self {
            Self::Box => prism(&[
                flat(-0.5, -0.5),
                flat(0.5, -0.5),
                flat(0.5, 0.5),
                flat(-0.5, 0.5),
            ]),
            Self::Wedge => prism(&[flat(-0.5, -0.5), flat(0.5, -0.5), flat(-0.5, 0.5)]),
            Self::Gable => gable(),
            Self::Cylinder => round(&[(0.5, -0.5), (0.5, 0.5)]),
            Self::Cone => round(&[(0.5, -0.5), (0.0, 0.5)]),
            Self::Ball => ball(),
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
                assert!(facing.dot((a + b + c) / 3.0 - middle) > 0.0, "{shape:?}");
                let normal = Vec3::from(vertices[t[0] as usize].normal);
                assert!(facing.normalize().dot(normal) > 0.7, "{shape:?} normals");
            }
        }
    }
}
