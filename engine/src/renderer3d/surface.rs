use glam::{Vec2, Vec3};

/// What something is made of. The renderer draws the pattern itself, so none of
/// these need a texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Material3D {
    #[default]
    Plain,
    Wood,
    Planks,
    Stone,
    Masonry,
    Plaster,
    Tiles,
    Tatami,
    Metal,
    Cloth,
    Paper,
    Grass,
    Roof,
    Water,
    Earth,
    Thatch,
    /// Metal with rows of waves cut into it.
    Engraved,
    /// Metal with the dents of the hammer left in.
    Hammered,
    /// Cord wound crosswise, like the grip of a sword.
    Wrap,
}

impl Material3D {
    pub const ALL: [Self; 19] = [
        Self::Plain,
        Self::Wood,
        Self::Planks,
        Self::Stone,
        Self::Masonry,
        Self::Plaster,
        Self::Tiles,
        Self::Tatami,
        Self::Metal,
        Self::Cloth,
        Self::Paper,
        Self::Grass,
        Self::Roof,
        Self::Water,
        Self::Earth,
        Self::Thatch,
        Self::Engraved,
        Self::Hammered,
        Self::Wrap,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Wood => "wood",
            Self::Planks => "planks",
            Self::Stone => "stone",
            Self::Masonry => "masonry",
            Self::Plaster => "plaster",
            Self::Tiles => "tiles",
            Self::Tatami => "tatami",
            Self::Metal => "metal",
            Self::Cloth => "cloth",
            Self::Paper => "paper",
            Self::Grass => "grass",
            Self::Roof => "roof",
            Self::Water => "water",
            Self::Earth => "earth",
            Self::Thatch => "thatch",
            Self::Engraved => "engraved",
            Self::Hammered => "hammered",
            Self::Wrap => "wrap",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|material| material.name().eq_ignore_ascii_case(name.trim()))
    }

    /// From 0, dull, to 1, polished.
    pub fn shine(self) -> f32 {
        match self {
            Self::Water => 0.95,
            Self::Metal | Self::Engraved | Self::Hammered => 0.7,
            Self::Tiles => 0.65,
            Self::Planks => 0.45,
            Self::Roof => 0.4,
            Self::Wood => 0.3,
            Self::Masonry | Self::Stone => 0.2,
            Self::Plain => 0.15,
            Self::Tatami | Self::Paper | Self::Plaster | Self::Wrap => 0.1,
            Self::Cloth | Self::Grass | Self::Earth | Self::Thatch => 0.0,
        }
    }

    /// Courses and boards that lie flat on a wall however tall it is.
    fn level(self) -> bool {
        matches!(self, Self::Planks | Self::Masonry | Self::Tiles | Self::Roof | Self::Thatch)
    }

    /// The axis the pattern runs along: X, Y or Z as 0, 1 or 2.
    pub fn grain(self, size: Vec3) -> usize {
        let size = size.abs();
        if size.x >= size.z && (size.x >= size.y || self.level()) {
            0
        } else if size.z >= size.y || self.level() {
            2
        } else {
            1
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Surface3D {
    pub material: Material3D,
    pub shine: f32,
    /// How wide the rounded edges are, in meters. For water, how many meters it
    /// flows toward +X in a second.
    pub bevel: f32,
    pub grain: usize,
}

impl Surface3D {
    pub(super) fn to_array(self) -> [f32; 4] {
        [
            self.material as u32 as f32,
            self.shine,
            self.bevel,
            self.grain as f32,
        ]
    }
}

/// Which two axes a face with this normal is laid out on, grain first.
pub(crate) fn face_axes(normal: Vec3, grain: usize) -> [usize; 2] {
    let n = normal.abs();
    let facing = if n.y >= n.x && n.y >= n.z {
        1
    } else if n.x >= n.z {
        0
    } else {
        2
    };
    if facing == grain {
        [(grain + 1) % 3, (grain + 2) % 3]
    } else {
        [grain, 3 - facing - grain]
    }
}

/// The `flat` of a vertex: where it is on its face, and half the face's size.
pub(crate) fn flat(position: Vec3, normal: Vec3, size: Vec3, grain: usize) -> [f32; 4] {
    let [u, v] = face_axes(normal, grain);
    let at = Vec2::new(position[u], position[v]);
    [at.x, at.y, size[u].abs() * 0.5, size[v].abs() * 0.5]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_run_along_the_grain_on_every_side() {
        let beam = Vec3::new(0.2, 0.2, 6.0);
        assert_eq!(Material3D::Wood.grain(beam), 2);
        assert_eq!(face_axes(Vec3::Y, 2), [2, 0]);
        assert_eq!(face_axes(Vec3::X, 2), [2, 1]);
        assert_eq!(face_axes(Vec3::Z, 2), [0, 1], "the sawn end");
        let post = Vec3::new(0.2, 4.0, 0.2);
        assert_eq!(Material3D::Wood.grain(post), 1);
        assert_eq!(Material3D::Masonry.grain(post), 0, "courses lie flat");
        assert_eq!(flat(Vec3::new(0.1, 1.0, 0.1), Vec3::X, post, 1), [1.0, 0.1, 2.0, 0.1]);
    }

    #[test]
    fn every_material_can_be_named_in_a_scene() {
        for (at, material) in Material3D::ALL.into_iter().enumerate() {
            assert_eq!(material as usize, at);
            assert_eq!(Material3D::named(material.name()), Some(material));
        }
    }
}
