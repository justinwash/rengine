use super::post::HDR;
use super::world::texture;
use crate::assets::Color;
use glam::{Mat4, Quat, Vec3};

const CORNERS: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpriteShape {
    /// A soft ball of light.
    Glow,
    /// A streak, thick near its top end.
    Spark,
    /// A shock wave that thins as it ages.
    Ring,
    Smoke,
    Fire,
    /// A spiky star, for muzzles and sparks.
    Flash,
    /// A beam of sunlight, coming in at its top end.
    Shaft,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SpriteFacing {
    /// Always toward the camera, rolled by an angle.
    Camera(f32),
    /// Stretched along a line of this length, and turned to be seen.
    Along(Vec3),
    /// Lying flat on whatever has this normal.
    Flat(Vec3),
}

/// A see-through picture in the world, drawn in code: light, fire or smoke.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sprite3D {
    pub shape: SpriteShape,
    pub facing: SpriteFacing,
    pub position: Vec3,
    /// From its middle to its edge.
    pub radius: f32,
    /// Past 1 it spills light around it.
    pub color: Color,
    pub brightness: f32,
    /// 0 only adds light, 1 hides what is behind it.
    pub cover: f32,
    /// From 0, new, to 1, gone.
    pub life: f32,
    /// Makes two of the same shape look different.
    pub seed: f32,
}

impl Sprite3D {
    pub fn new(shape: SpriteShape, position: Vec3, radius: f32, color: Color) -> Self {
        Self {
            shape,
            facing: SpriteFacing::Camera(0.0),
            position,
            radius,
            color,
            brightness: 1.0,
            cover: if shape == SpriteShape::Smoke { 1.0 } else { 0.0 },
            life: 0.0,
            seed: 0.0,
        }
    }

    pub fn facing(mut self, facing: SpriteFacing) -> Self {
        self.facing = facing;
        self
    }

    pub fn brightness(mut self, brightness: f32) -> Self {
        self.brightness = brightness;
        self
    }

    pub fn cover(mut self, cover: f32) -> Self {
        self.cover = cover;
        self
    }

    pub fn life(mut self, life: f32) -> Self {
        self.life = life.clamp(0.0, 1.0);
        self
    }

    pub fn seed(mut self, seed: f32) -> Self {
        self.seed = seed;
        self
    }

    /// Half its width and half its height, as lines in the world.
    fn sides(&self, eye: Vec3, turn: Quat) -> (Vec3, Vec3) {
        match self.facing {
            SpriteFacing::Camera(roll) => {
                let turn = turn * Quat::from_rotation_z(roll);
                (turn * Vec3::X * self.radius, turn * Vec3::Y * self.radius)
            }
            SpriteFacing::Along(line) => {
                let across = line.cross(eye - self.position).normalize_or(turn * Vec3::X);
                (across * self.radius, line * 0.5)
            }
            SpriteFacing::Flat(normal) => {
                let side = normal.normalize_or(Vec3::Y).any_orthonormal_vector();
                (side * self.radius, normal.normalize_or(Vec3::Y).cross(side) * self.radius)
            }
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct SpriteInstance {
    middle: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    color: [f32; 4],
}

/// Farthest first, so nearer ones cover them. `parent` places held sprites.
pub(crate) fn instances(sprites: &[Sprite3D], parent: Mat4, eye: Vec3, turn: Quat) -> Vec<SpriteInstance> {
    let parent_turn = Quat::from_mat4(&parent);
    let mut placed: Vec<Sprite3D> = sprites
        .iter()
        .map(|sprite| Sprite3D {
            position: parent.transform_point3(sprite.position),
            facing: match sprite.facing {
                SpriteFacing::Along(line) => SpriteFacing::Along(parent_turn * line),
                SpriteFacing::Flat(normal) => SpriteFacing::Flat(parent_turn * normal),
                camera => camera,
            },
            ..*sprite
        })
        .collect();
    placed.sort_by(|a, b| {
        eye.distance_squared(b.position).total_cmp(&eye.distance_squared(a.position))
    });
    placed
        .iter()
        .map(|sprite| {
            let (right, up) = sprite.sides(eye, turn);
            let bright = |part: f32| part * sprite.brightness;
            SpriteInstance {
                middle: sprite.position.extend(sprite.shape as u32 as f32).to_array(),
                right: right.extend(sprite.seed).to_array(),
                up: up.extend(sprite.life).to_array(),
                color: [bright(sprite.color.r), bright(sprite.color.g), bright(sprite.color.b), sprite.cover],
            }
        })
        .collect()
}

fn depth_entry(samples: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Depth,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: samples > 1,
        },
        count: None,
    }
}

/// How far away everything solid is.
pub(crate) fn depth_layout(device: &wgpu::Device, samples: u32) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("air3d_depth_bgl"),
        entries: &[depth_entry(samples)],
    })
}

pub(crate) struct AirPipelines {
    depth_layout: wgpu::BindGroupLayout,
    both_layout: wgpu::BindGroupLayout,
    corners: wgpu::RenderPipeline,
    pub darken: wgpu::RenderPipeline,
    pub sprites: wgpu::RenderPipeline,
    pub held_sprites: wgpu::RenderPipeline,
}

pub(crate) struct AirTextures {
    corners: wgpu::TextureView,
    pub from_depth: wgpu::BindGroup,
    pub from_both: wgpu::BindGroup,
}

impl AirPipelines {
    pub(crate) fn new(device: &wgpu::Device, camera: &wgpu::BindGroupLayout, samples: u32) -> Self {
        let source = include_str!("mesh3d.wgsl");
        // Only the uniforms and the noise: the rest would clash with this file.
        let part = |from: &str, to: &str| {
            let start = source.find(from).expect("mesh3d.wgsl lost a marker");
            &source[start..start + source[start..].find(to).expect("mesh3d.wgsl lost a marker")]
        };
        let source = [
            part("struct Lamp {", "@group(1)"),
            part("fn hash(", "// 1 where detail"),
            include_str!("air3d.wgsl"),
        ]
        .concat();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("air3d_shader"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let depth = depth_entry(samples);
        let corners = entry(
            1,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
        );
        let group = |label, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let depth_layout = depth_layout(device, samples);
        let both_layout = group("air3d_both_bgl", &[depth, corners]);

        const SPRITE: [wgpu::VertexAttribute; 4] =
            wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4];
        let buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<SpriteInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &SPRITE,
        })];
        let pipeline = |vertex, fragment, groups: &[Option<&wgpu::BindGroupLayout>], format, blend, on_world: Option<bool>| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(fragment),
                bind_group_layouts: groups,
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    buffers: if vertex == "vs_sprite" { &buffers } else { &[] },
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        // What it covers keeps its mark for the outline.
                        write_mask: if on_world.is_some() {
                            wgpu::ColorWrites::COLOR
                        } else {
                            wgpu::ColorWrites::ALL
                        },
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: on_world.map(|hidden_by_walls| wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(if hidden_by_walls {
                        wgpu::CompareFunction::Less
                    } else {
                        wgpu::CompareFunction::Always
                    }),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: if on_world.is_some() { samples } else { 1 },
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            })
        };
        let mixed = |src_factor, dst_factor| {
            let part = wgpu::BlendComponent {
                src_factor,
                dst_factor,
                operation: wgpu::BlendOperation::Add,
            };
            Some(wgpu::BlendState { color: part, alpha: part })
        };
        use wgpu::BlendFactor::{Dst, One, OneMinusSrcAlpha, Zero};
        let layered = mixed(One, OneMinusSrcAlpha);
        Self {
            corners: pipeline("vs_cover", "fs_corners", &[Some(camera), Some(&depth_layout)], CORNERS, None, None),
            darken: pipeline("vs_cover", "fs_darken", &[Some(camera), Some(&both_layout)], HDR, mixed(Dst, Zero), Some(false)),
            sprites: pipeline("vs_sprite", "fs_sprite", &[Some(camera), Some(&both_layout)], HDR, layered, Some(true)),
            held_sprites: pipeline("vs_sprite", "fs_held_sprite", &[Some(camera)], HDR, layered, Some(true)),
            depth_layout,
            both_layout,
        }
    }

    pub(crate) fn textures(
        &self,
        device: &wgpu::Device,
        depth: &wgpu::TextureView,
        size: (u32, u32),
    ) -> AirTextures {
        let half = (size.0.div_ceil(2), size.1.div_ceil(2));
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let corners = texture(device, "corners3d_texture", CORNERS, half, 1, usage);
        let group = |layout, views: &[&wgpu::TextureView]| {
            let entries: Vec<wgpu::BindGroupEntry> = (0..)
                .zip(views)
                .map(|(binding, view)| wgpu::BindGroupEntry {
                    binding,
                    resource: wgpu::BindingResource::TextureView(view),
                })
                .collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("air3d_bind_group"),
                layout,
                entries: &entries,
            })
        };
        AirTextures {
            from_depth: group(&self.depth_layout, &[depth]),
            from_both: group(&self.both_layout, &[depth, &corners]),
            corners,
        }
    }

    pub(crate) fn find_corners(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        camera: &wgpu::BindGroup,
        textures: &AirTextures,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("corners3d_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &textures.corners,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.corners);
        pass.set_bind_group(0, camera, &[]);
        pass.set_bind_group(1, &textures.from_depth, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stretched_sprite_turns_to_be_seen() {
        let line = Vec3::new(0.0, 2.0, 0.0);
        let sprite = Sprite3D::new(SpriteShape::Spark, Vec3::ZERO, 0.1, Color::WHITE)
            .facing(SpriteFacing::Along(line));
        for eye in [Vec3::X * 5.0, Vec3::Z * 5.0, Vec3::new(3.0, 1.0, -4.0)] {
            let (right, up) = sprite.sides(eye, Quat::IDENTITY);
            assert!(right.dot(eye).abs() < 1e-5 && right.dot(line).abs() < 1e-5);
            assert!((right.length() - 0.1).abs() < 1e-5 && up == line * 0.5);
        }
    }

    #[test]
    fn far_sprites_are_drawn_before_near_ones() {
        let at = |z| Sprite3D::new(SpriteShape::Smoke, Vec3::Z * z, 1.0, Color::WHITE);
        let drawn = instances(&[at(-2.0), at(-9.0), at(-5.0)], Mat4::IDENTITY, Vec3::ZERO, Quat::IDENTITY);
        let depths: Vec<f32> = drawn.iter().map(|sprite| sprite.middle[2]).collect();
        assert_eq!(depths, [-9.0, -5.0, -2.0]);
    }
}
