use super::air::{self, AirPipelines, AirTextures, SpriteInstance};
use super::mesh::{MeshId, Vertex3D as V3};
use super::post::{PostPipelines, PostTextures, HDR};
use super::{DrawCmd3D, Frame3D, Lamp3D, Material3D, RawPart, SunShadows, Surface3D, MAX_FOOT_SHADOWS, MAX_LAMPS};
use crate::assets::Color;
use glam::{Mat4, Quat, Vec3};
use std::sync::LazyLock;

const INITIAL_VERTICES: usize = 4096;
const INITIAL_INDICES: usize = 8192;
const INITIAL_INSTANCES: usize = 256;
const SAMPLES: u32 = 4;
const SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth16Unorm;

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    model: [[f32; 4]; 4],
    rotation: [f32; 4],
    tint: [f32; 4],
    glow: [f32; 2],
    surface: [f32; 4],
}

impl Instance {
    fn new(model: Mat4, rotation: Quat, tint: Color, glow: [f32; 2], surface: Surface3D) -> Self {
        Self {
            model: model.to_cols_array_2d(),
            rotation: rotation.to_array(),
            tint: tint.to_array(),
            glow,
            surface: surface.to_array(),
        }
    }

    fn desc() -> wgpu::VertexBufferLayout<'static> {
        const ATTRIBUTES: [wgpu::VertexAttribute; 8] = wgpu::vertex_attr_array![
            3 => Float32x4,
            4 => Float32x4,
            5 => Float32x4,
            6 => Float32x4,
            7 => Float32x4,
            8 => Float32x4,
            9 => Float32x2,
            12 => Float32x4,
        ];
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &ATTRIBUTES,
        }
    }
}

struct Batch {
    mesh: usize,
    glow: f32,
    /// All of it is water, whatever its mesh says.
    water: bool,
    instances: std::ops::Range<u32>,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct LampUniform {
    position: [f32; 4],
    half: [f32; 4],
    color: [f32; 4],
}

impl LampUniform {
    fn new(lamp: &Lamp3D) -> Self {
        let half = lamp.size.abs() * 0.5;
        let reach = (half.max_element() * 0.6).max(0.01);
        let color = lamp.color;
        Self {
            position: lamp.position.extend(reach).to_array(),
            half: half.extend(lamp.fade.max(0.001)).to_array(),
            color: [color.r, color.g, color.b, lamp.intensity],
        }
    }
}

fn shadow_projection(shadows: &SunShadows, light_dir: Vec3) -> Mat4 {
    let toward_sun = light_dir.normalize_or(Vec3::Y);
    let up = if toward_sun.y.abs() > 0.99 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    let r = shadows.radius;
    let eye = shadows.center + toward_sun * r;
    Mat4::orthographic_rh(-r, r, -r, r, 0.0, r * 2.0) * Mat4::look_at_rh(eye, shadows.center, up)
}

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
    shadow_proj: [[f32; 4]; 4],
    world_from_clip: [[f32; 4]; 4],
    light_dir: [f32; 4],
    light_color: [f32; 4],
    ambient: [f32; 4],
    ground: [f32; 4],
    settings: [f32; 4],
    eye: [f32; 4],
    sky: [f32; 4],
    horizon: [f32; 4],
    lamps: [LampUniform; MAX_LAMPS],
    foot_shadows: [[f32; 4]; MAX_FOOT_SHADOWS],
    /// Whether materials are drawn in relief, then three spare.
    detail: [f32; 4],
}

impl Uniforms {
    fn new(frame: &Frame3D, view_proj: Mat4) -> Self {
        let (light, ambient) = (frame.light_color, frame.ambient_color);
        let sky = frame.clear_color;
        let horizon = frame.sky.horizon.unwrap_or(sky);
        let ground = frame.ground_color.unwrap_or(ambient);
        let mut lamps = [LampUniform::new(&Lamp3D {
            position: Vec3::ZERO,
            size: Vec3::ZERO,
            color: Color::BLACK,
            intensity: 0.0,
            fade: 0.0,
        }); MAX_LAMPS];
        for (slot, lamp) in lamps.iter_mut().zip(&frame.lamps) {
            *slot = LampUniform::new(lamp);
        }
        let mut foot_shadows = [[0.0; 4]; MAX_FOOT_SHADOWS];
        for (slot, shadow) in foot_shadows.iter_mut().zip(&frame.foot_shadows) {
            *slot = shadow.position.extend(shadow.radius).to_array();
        }
        let shadow_size = frame.detail.shadow_side() as f32;
        let (shadow_proj, step, lift) = match &frame.shadows {
            Some(shadows) => (
                shadow_projection(shadows, frame.light_dir),
                1.0 / shadow_size,
                shadows.radius * 5.0 / shadow_size,
            ),
            None => (Mat4::IDENTITY, 0.0, 0.0),
        };
        Self {
            view_proj: view_proj.to_cols_array_2d(),
            shadow_proj: shadow_proj.to_cols_array_2d(),
            world_from_clip: view_proj.inverse().to_cols_array_2d(),
            light_dir: frame.light_dir.extend(frame.look.corners.clamp(0.0, 1.0)).to_array(),
            light_color: [light.r, light.g, light.b, frame.light_intensity],
            ambient: [ambient.r, ambient.g, ambient.b, frame.ambient_intensity],
            ground: [ground.r, ground.g, ground.b, frame.sky.stars],
            settings: [
                step,
                lift,
                frame.lamps.len().min(MAX_LAMPS) as f32,
                frame.foot_shadows.len().min(MAX_FOOT_SHADOWS) as f32,
            ],
            eye: frame.camera.position.extend(frame.time).to_array(),
            sky: [sky.r, sky.g, sky.b, frame.sky.haze.max(0.0)],
            horizon: [horizon.r, horizon.g, horizon.b, frame.sky.clouds],
            lamps,
            foot_shadows,
            detail: [f32::from(u8::from(frame.detail.relief)), 0.0, 0.0, 0.0],
        }
    }
}

struct GpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    /// The water comes after this many indices.
    solid_count: u32,
}

/// The same triangles with the water ones last, and where those start.
fn water_last(vertices: &[V3], indices: &[u32]) -> (Vec<u32>, u32) {
    let water = |triangle: &&[u32]| vertices[triangle[0] as usize].surface[0] == Material3D::Water as u32 as f32;
    let (water, solid): (Vec<&[u32]>, Vec<&[u32]>) = indices.chunks(3).partition(water);
    let mut sorted = solid.concat();
    let start = sorted.len() as u32;
    sorted.extend(water.concat());
    (sorted, start)
}

impl GpuMesh {
    fn new(device: &wgpu::Device, vertices: &[V3], indices: &[u32]) -> Self {
        let (indices, solid_count) = water_last(vertices, indices);
        let buffer = |label, contents: &[u8], usage| {
            use wgpu::util::DeviceExt;
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        Self {
            vertices: buffer(
                "mesh_vertices_3d",
                bytemuck::cast_slice(vertices),
                wgpu::BufferUsages::VERTEX,
            ),
            indices: buffer(
                "mesh_indices_3d",
                bytemuck::cast_slice(&indices),
                wgpu::BufferUsages::INDEX,
            ),
            index_count: indices.len() as u32,
            solid_count,
        }
    }
}

struct StreamBuffer {
    buffer: wgpu::Buffer,
    label: &'static str,
    usage: wgpu::BufferUsages,
}

impl StreamBuffer {
    fn new(
        device: &wgpu::Device,
        label: &'static str,
        size: usize,
        usage: wgpu::BufferUsages,
    ) -> Self {
        let usage = usage | wgpu::BufferUsages::COPY_DST;
        Self {
            buffer: Self::allocate(device, label, size as u64, usage),
            label,
            usage,
        }
    }

    fn allocate(
        device: &wgpu::Device,
        label: &str,
        size: u64,
        usage: wgpu::BufferUsages,
    ) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        })
    }

    fn write(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let needed = bytes.len() as u64;
        if needed > self.buffer.size() {
            self.buffer =
                Self::allocate(device, self.label, needed.next_power_of_two(), self.usage);
        }
        queue.write_buffer(&self.buffer, 0, bytes);
    }
}

struct CameraBinding {
    buffer: StreamBuffer,
    bind_group: wgpu::BindGroup,
}

impl CameraBinding {
    fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, label: &'static str) -> Self {
        let buffer = StreamBuffer::new(
            device,
            label,
            std::mem::size_of::<Uniforms>(),
            wgpu::BufferUsages::UNIFORM,
        );
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.buffer.as_entire_binding(),
            }],
        });
        Self { buffer, bind_group }
    }
}

pub(crate) struct WorldView {
    camera: CameraBinding,
    viewmodel: CameraBinding,
    vertices: StreamBuffer,
    indices: StreamBuffer,
    instances: StreamBuffer,
    sprites: StreamBuffer,
    screen: ScreenTextures,
    shadow: ShadowMap,
    size: (u32, u32),
    /// The size of `screen`, which is smaller when the detail is turned down,
    /// and the size it is enlarged to.
    drawn: ((u32, u32), (u32, u32)),
}

struct ScreenTextures {
    post: PostTextures,
    air: AirTextures,
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
}

impl ScreenTextures {
    fn new(device: &wgpu::Device, post: &PostPipelines, air: &AirPipelines, size: (u32, u32), shown: (u32, u32)) -> Self {
        let screen = |label, format| {
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
            texture(device, label, format, size, SAMPLES, usage)
        };
        let depth = screen("depth_texture", wgpu::TextureFormat::Depth32Float);
        Self {
            air: air.textures(device, &depth, size),
            post: post.textures(device, size, shown),
            color: screen("world_color_texture", HDR),
            depth,
        }
    }
}

struct ShadowMap {
    depth: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    size: u32,
}

impl ShadowMap {
    fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, size: u32) -> Self {
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let depth = texture(
            device,
            "shadow_texture",
            SHADOW_FORMAT,
            (size, size),
            1,
            usage,
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow_bind_group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        Self {
            depth,
            bind_group,
            size,
        }
    }
}

pub(super) fn texture(
    device: &wgpu::Device,
    label: &str,
    format: wgpu::TextureFormat,
    (width, height): (u32, u32),
    sample_count: u32,
    usage: wgpu::TextureUsages,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

type Later<T> = LazyLock<T, Box<dyn FnOnce() -> T + Send>>;

pub(crate) struct WorldRenderer {
    pipeline: Later<wgpu::RenderPipeline>,
    water_pipeline: Later<wgpu::RenderPipeline>,
    sky_pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    camera_layout: wgpu::BindGroupLayout,
    shadow_layout: wgpu::BindGroupLayout,
    post: PostPipelines,
    air: AirPipelines,
    meshes: Vec<GpuMesh>,
}

impl Drop for WorldRenderer {
    fn drop(&mut self) {
        LazyLock::force(&self.pipeline);
        LazyLock::force(&self.water_pipeline);
    }
}

impl WorldRenderer {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh3d_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("mesh3d.wgsl").into()),
        });

        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("uniform_bgl_3d"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow_bgl_3d"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh3d_pipeline_layout"),
            bind_group_layouts: &[Some(&camera_layout), Some(&shadow_layout)],
            immediate_size: 0,
        });
        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("shadow3d_pipeline_layout"),
                bind_group_layouts: &[Some(&camera_layout)],
                immediate_size: 0,
            });

        let depth_layout = air::depth_layout(device, SAMPLES);
        let water_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("water3d_pipeline_layout"),
            bind_group_layouts: &[Some(&camera_layout), Some(&shadow_layout), Some(&depth_layout)],
            immediate_size: 0,
        });
        // Water lets some of what is behind it through, and leaves its mark for
        // the outline alone.
        let see_through = wgpu::ColorTargetState {
            format: HDR,
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::COLOR,
        };
        let compile = |label: &'static str, fragment: &'static str, layout: &wgpu::PipelineLayout, target: wgpu::ColorTargetState, solid: bool| {
            let (device, shader, layout) = (device.clone(), shader.clone(), layout.clone());
            let compiling = std::thread::spawn(move || {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_main"),
                        buffers: &[Some(V3::desc()), Some(Instance::desc())],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some(fragment),
                        targets: &[Some(target)],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        strip_index_format: None,
                        front_face: wgpu::FrontFace::Ccw,
                        cull_mode: Some(wgpu::Face::Back),
                        polygon_mode: wgpu::PolygonMode::Fill,
                        unclipped_depth: false,
                        conservative: false,
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: Some(solid),
                        depth_compare: Some(wgpu::CompareFunction::Less),
                        stencil: wgpu::StencilState::default(),
                        bias: wgpu::DepthBiasState::default(),
                    }),
                    multisample: wgpu::MultisampleState {
                        count: SAMPLES,
                        mask: !0,
                        alpha_to_coverage_enabled: false,
                    },
                    multiview_mask: None,
                    cache: None,
                })
            });
            let wait = move || compiling.join().expect("compiling the mesh shader");
            Later::<wgpu::RenderPipeline>::new(Box::new(wait))
        };
        let opaque = wgpu::ColorTargetState {
            format: HDR,
            blend: Some(wgpu::BlendState::REPLACE),
            write_mask: wgpu::ColorWrites::ALL,
        };
        let pipeline = compile("mesh3d_pipeline", "fs_main", &pipeline_layout, opaque, true);
        let water_pipeline = compile("water3d_pipeline", "fs_water", &water_layout, see_through, false);

        let air = std::thread::spawn({
            let (device, camera_layout) = (device.clone(), camera_layout.clone());
            move || AirPipelines::new(&device, &camera_layout, SAMPLES)
        });
        let post = PostPipelines::new(device, format);

        let sky_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sky3d_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_sky"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_sky"),
                targets: &[Some(HDR.into())],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: SAMPLES,
                ..Default::default()
            },
            multiview_mask: None,
            cache: None,
        });

        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow3d_pipeline"),
            layout: Some(&shadow_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_shadow"),
                buffers: &[Some(V3::desc()), Some(Instance::desc())],
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: SHADOW_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Self {
            air: air.join().expect("compiling the air shaders"),
            pipeline,
            water_pipeline,
            sky_pipeline,
            shadow_pipeline,
            camera_layout,
            shadow_layout,
            post,
            meshes: Vec::new(),
        }
    }

    pub(crate) fn view(&self, device: &wgpu::Device, width: u32, height: u32) -> WorldView {
        let size = (width.max(1), height.max(1));
        WorldView {
            camera: CameraBinding::new(device, &self.camera_layout, "uniform_buffer_3d"),
            viewmodel: CameraBinding::new(
                device,
                &self.camera_layout,
                "viewmodel_uniform_buffer_3d",
            ),
            vertices: StreamBuffer::new(
                device,
                "vertex_buffer_3d",
                INITIAL_VERTICES * std::mem::size_of::<V3>(),
                wgpu::BufferUsages::VERTEX,
            ),
            indices: StreamBuffer::new(
                device,
                "index_buffer_3d",
                INITIAL_INDICES * std::mem::size_of::<u32>(),
                wgpu::BufferUsages::INDEX,
            ),
            instances: StreamBuffer::new(
                device,
                "instance_buffer_3d",
                INITIAL_INSTANCES * std::mem::size_of::<Instance>(),
                wgpu::BufferUsages::VERTEX,
            ),
            sprites: StreamBuffer::new(
                device,
                "sprite_buffer_3d",
                INITIAL_INSTANCES * std::mem::size_of::<SpriteInstance>(),
                wgpu::BufferUsages::VERTEX,
            ),
            screen: ScreenTextures::new(device, &self.post, &self.air, size, size),
            shadow: ShadowMap::new(device, &self.shadow_layout, 1),
            size,
            drawn: (size, size),
        }
    }

    pub(crate) fn resize(
        &self,
        view: &mut WorldView,
        width: u32,
        height: u32,
    ) -> bool {
        let size = (width.max(1), height.max(1));
        let changed = size != view.size;
        if changed {
            view.size = size;
        }
        changed
    }

    pub(crate) fn create_mesh(
        &mut self,
        device: &wgpu::Device,
        vertices: &[V3],
        indices: &[u32],
    ) -> MeshId {
        let id = MeshId(self.meshes.len());
        self.meshes.push(GpuMesh::new(device, vertices, indices));
        id
    }

    pub(crate) fn replace_mesh(
        &mut self,
        device: &wgpu::Device,
        id: MeshId,
        vertices: &[V3],
        indices: &[u32],
    ) {
        self.meshes[id.0] = GpuMesh::new(device, vertices, indices);
    }

    pub(crate) fn replace_meshes(
        &mut self,
        device: &wgpu::Device,
        new_meshes: &mut Vec<(MeshId, Vec<V3>, Vec<u32>)>,
    ) {
        for (id, vertices, indices) in new_meshes.drain(..) {
            self.replace_mesh(device, id, &vertices, &indices);
        }
    }

    /// `place` is the part of `target` to draw in, as pixels from its left and
    /// top, then a width and height. It must be as big as `view`.
    pub(crate) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &mut WorldView,
        frame: &Frame3D,
        target: &wgpu::TextureView,
        place: Option<[f32; 4]>,
    ) {
        let drawn = (frame.detail.scaled(view.size), view.size);
        if view.drawn != drawn {
            view.screen = ScreenTextures::new(device, &self.post, &self.air, drawn.0, drawn.1);
            view.drawn = drawn;
        }
        let aspect = view.size.0 as f32 / view.size.1 as f32;

        let mut instances: Vec<Instance> = frame
            .raw_parts
            .iter()
            .map(|part| {
                Instance::new(
                    Mat4::IDENTITY,
                    Quat::IDENTITY,
                    outlined(Color::WHITE, part.outlined),
                    [part.glow, part.rim],
                    Surface3D::default(),
                )
            })
            .collect();
        let world = self.batch(&frame.draws, Mat4::IDENTITY, &mut instances);
        let world_from_view = frame.camera.view_matrix().inverse();
        let viewmodel = self.batch(&frame.viewmodel.draws, world_from_view, &mut instances);

        view.vertices
            .write(device, queue, bytemuck::cast_slice(&frame.raw_verts));
        view.indices
            .write(device, queue, bytemuck::cast_slice(&frame.raw_idxs));
        view.instances
            .write(device, queue, bytemuck::cast_slice(&instances));

        let eye = frame.camera.position;
        let turn = Quat::from_mat4(&world_from_view);
        let mut sprites = air::instances(&frame.sprites, Mat4::IDENTITY, eye, turn);
        let in_world = sprites.len() as u32;
        sprites.extend(air::instances(&frame.viewmodel.sprites, world_from_view, eye, turn));
        let all = sprites.len() as u32;
        view.sprites.write(device, queue, bytemuck::cast_slice(&sprites));
        let has_viewmodel = !viewmodel.is_empty() || all > in_world;
        let has_water = world.iter().any(|batch| !self.water(batch).is_empty());
        let has_air = frame.look.corners > 0.0 || in_world > 0 || has_water;

        let uniforms = Uniforms::new(frame, frame.camera.view_projection(aspect));
        view.camera
            .buffer
            .write(device, queue, bytemuck::bytes_of(&uniforms));

        let shadow_size = if frame.shadows.is_some() {
            frame.detail.shadow_side()
        } else {
            1
        };
        if view.shadow.size != shadow_size {
            view.shadow = ShadowMap::new(device, &self.shadow_layout, shadow_size);
        }
        if frame.shadows.is_some() {
            let mut pass = self.shadow_pass(encoder, view);
            draw_raw(&mut pass, view, &frame.raw_parts);
            self.draw_batches(&mut pass, world.iter().filter(|batch| batch.glow < 1.0), Self::solid);
        }

        {
            let mut pass = self.pass(
                encoder,
                view,
                &view.camera,
                "mesh3d_pass",
                wgpu::LoadOp::Clear(frame.clear_color.to_wgpu()),
                Depth::New,
                !has_viewmodel && !has_air,
            );
            draw_raw(&mut pass, view, &frame.raw_parts);
            self.draw_batches(&mut pass, world.iter(), Self::solid);
            if frame.sky.horizon.is_some() {
                pass.set_pipeline(&self.sky_pipeline);
                pass.draw(0..3, 0..1);
            }
        }

        if has_air {
            let air = &view.screen.air;
            if frame.look.corners > 0.0 {
                self.air.find_corners(encoder, &view.camera.bind_group, air);
            }
            let load = wgpu::LoadOp::Load;
            let mut pass =
                self.pass(encoder, view, &view.camera, "air3d_pass", load, Depth::ReadOnly, !has_viewmodel);
            pass.set_bind_group(1, &air.from_both, &[]);
            if frame.look.corners > 0.0 {
                pass.set_pipeline(&self.air.darken);
                pass.draw(0..3, 0..1);
            }
            if has_water {
                pass.set_pipeline(&self.water_pipeline);
                pass.set_bind_group(1, &view.shadow.bind_group, &[]);
                pass.set_bind_group(2, &air.from_depth, &[]);
                self.draw_batches(&mut pass, world.iter(), Self::water);
                pass.set_bind_group(1, &air.from_both, &[]);
            }
            if in_world > 0 {
                pass.set_pipeline(&self.air.sprites);
                pass.set_vertex_buffer(0, view.sprites.buffer.slice(..));
                pass.draw(0..6, 0..in_world);
            }
        }

        if has_viewmodel {
            let lens = frame.viewmodel.camera.projection_matrix(aspect);
            let uniforms = Uniforms::new(frame, lens * frame.camera.view_matrix());
            view.viewmodel
                .buffer
                .write(device, queue, bytemuck::bytes_of(&uniforms));
            let mut pass = self.pass(
                encoder,
                view,
                &view.viewmodel,
                "mesh3d_viewmodel_pass",
                wgpu::LoadOp::Load,
                Depth::New,
                true,
            );
            self.draw_batches(&mut pass, viewmodel.iter(), Self::all);
            if all > in_world {
                pass.set_pipeline(&self.air.held_sprites);
                pass.set_vertex_buffer(0, view.sprites.buffer.slice(..));
                pass.draw(0..6, in_world..all);
            }
        }

        self.post
            .encode(queue, encoder, &view.screen.post, &frame.look, target, place);
    }

    fn pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        view: &WorldView,
        camera: &CameraBinding,
        label: &str,
        load: wgpu::LoadOp<wgpu::Color>,
        depth: Depth,
        last: bool,
    ) -> wgpu::RenderPass<'e> {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view.screen.color,
                resolve_target: last.then_some(&view.screen.post.picture),
                ops: wgpu::Operations {
                    load,
                    store: if last {
                        wgpu::StoreOp::Discard
                    } else {
                        wgpu::StoreOp::Store
                    },
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &view.screen.depth,
                depth_ops: (depth == Depth::New).then_some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: if last {
                        wgpu::StoreOp::Discard
                    } else {
                        wgpu::StoreOp::Store
                    },
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if depth == Depth::New {
            pass.set_pipeline(&self.pipeline);
        }
        pass.set_bind_group(0, &camera.bind_group, &[]);
        pass.set_bind_group(1, &view.shadow.bind_group, &[]);
        pass.set_vertex_buffer(1, view.instances.buffer.slice(..));
        pass
    }

    fn shadow_pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        view: &WorldView,
    ) -> wgpu::RenderPass<'e> {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shadow3d_pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &view.shadow.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.shadow_pipeline);
        pass.set_bind_group(0, &view.camera.bind_group, &[]);
        pass.set_vertex_buffer(1, view.instances.buffer.slice(..));
        pass
    }

    fn batch(
        &self,
        draws: &[DrawCmd3D],
        parent: Mat4,
        instances: &mut Vec<Instance>,
    ) -> Vec<Batch> {
        let parent_rotation = Quat::from_mat4(&parent);
        let mut batches: Vec<Batch> = Vec::new();
        for cmd in draws {
            if self.meshes[cmd.mesh.0].index_count == 0 {
                continue;
            }
            let at = instances.len() as u32;
            instances.push(Instance::new(
                parent * cmd.transform_matrix(),
                parent_rotation * cmd.rotation,
                outlined(cmd.tint, cmd.outlined),
                [cmd.glow, cmd.rim],
                cmd.surface,
            ));
            let water = cmd.surface.material == Material3D::Water;
            match batches.last_mut() {
                Some(last) if last.mesh == cmd.mesh.0 && last.glow == cmd.glow && last.water == water => {
                    last.instances.end = at + 1
                }
                _ => batches.push(Batch {
                    mesh: cmd.mesh.0,
                    glow: cmd.glow,
                    water,
                    instances: at..at + 1,
                }),
            }
        }
        batches
    }

    fn all(&self, batch: &Batch) -> std::ops::Range<u32> {
        0..self.meshes[batch.mesh].index_count
    }

    fn solid(&self, batch: &Batch) -> std::ops::Range<u32> {
        0..if batch.water { 0 } else { self.meshes[batch.mesh].solid_count }
    }

    fn water(&self, batch: &Batch) -> std::ops::Range<u32> {
        self.solid(batch).end..self.meshes[batch.mesh].index_count
    }

    fn draw_batches<'b>(
        &self,
        pass: &mut wgpu::RenderPass,
        batches: impl Iterator<Item = &'b Batch>,
        part: impl Fn(&Self, &Batch) -> std::ops::Range<u32>,
    ) {
        for batch in batches {
            let (mesh, indices) = (&self.meshes[batch.mesh], part(self, batch));
            if indices.is_empty() {
                continue;
            }
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(indices, 0, batch.instances.clone());
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Depth {
    New,
    ReadOnly,
}

/// The picture's alpha says what gets an outline: 0 does.
fn outlined(tint: Color, outlined: bool) -> Color {
    Color::new(tint.r, tint.g, tint.b, if outlined { 0.0 } else { 1.0 })
}

fn draw_raw(pass: &mut wgpu::RenderPass, view: &WorldView, parts: &[RawPart]) {
    if parts.is_empty() {
        return;
    }
    pass.set_vertex_buffer(0, view.vertices.buffer.slice(..));
    pass.set_index_buffer(view.indices.buffer.slice(..), wgpu::IndexFormat::Uint32);
    for (at, part) in parts.iter().enumerate() {
        let instance = at as u32;
        pass.draw_indexed(part.indices.clone(), 0, instance..instance + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::super::Detail3D;
    use super::*;

    #[test]
    fn water_is_drawn_after_the_rest_of_its_mesh() {
        let corner = |material: Material3D| {
            let mut vertex = V3::new([0.0; 3], [0.0, 1.0, 0.0], Color::WHITE);
            vertex.surface[0] = material as u32 as f32;
            vertex
        };
        let vertices = [[corner(Material3D::Water); 3], [corner(Material3D::Stone); 3]].concat();
        let (sorted, start) = water_last(&vertices, &[0, 1, 2, 3, 4, 5]);
        assert_eq!((sorted, start), (vec![3, 4, 5, 0, 1, 2], 3));
        assert_eq!(water_last(&vertices, &[3, 4, 5]).1, 3);
    }

    #[test]
    fn less_detail_draws_fewer_pixels_but_always_some() {
        let at = |scale| {
            let detail = Detail3D { scale, ..Default::default() };
            [(1920, 1080), (1, 1)].map(|size| detail.scaled(size))
        };
        assert_eq!(at(1.0), [(1920, 1080), (1, 1)]);
        assert_eq!(at(0.5), [(960, 540), (1, 1)]);
        assert_eq!(at(0.0), at(0.25));
        assert_eq!(at(9.0), at(1.0));
    }

    #[test]
    fn the_shadow_map_covers_its_area_from_any_sun() {
        let shadows = SunShadows {
            center: Vec3::new(4.0, 1.0, -9.0),
            radius: 30.0,
        };
        for sun in [Vec3::Y, Vec3::NEG_Y, Vec3::X, Vec3::new(0.3, 0.7, -0.5)] {
            let projection = shadow_projection(&shadows, sun);
            let middle = projection.project_point3(shadows.center);
            assert!(
                middle.abs_diff_eq(Vec3::new(0.0, 0.0, 0.5), 1e-4),
                "{middle}"
            );
            let nearer = projection.project_point3(shadows.center + sun.normalize() * 29.0);
            assert!(nearer.z > 0.0 && nearer.z < 0.1, "{nearer}");
        }
    }
}
