pub mod camera;
pub mod mesh;

pub use camera::Camera3D;
pub use mesh::{cube_mesh, floor_quad, wall_quad, MeshId, Vertex3D};

use crate::app::ScaleMode;
use crate::assets::Color;
use crate::canvas::{self, Canvas};
use crate::renderer::{read_back_texture, CapturedFrame, TextureId};
use crate::text::{self, FontAtlas};
use glam::{Mat4, Quat, Vec3};
use mesh::Vertex3D as V3;

use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use winit::window::Window;

const INITIAL_VERTICES: usize = 4096;
const INITIAL_INDICES: usize = 8192;
const INITIAL_INSTANCES: usize = 256;

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    model: [[f32; 4]; 4],
    rotation: [f32; 4],
}

impl Instance {
    fn new(model: Mat4, rotation: Quat) -> Self {
        Self {
            model: model.to_cols_array_2d(),
            rotation: rotation.to_array(),
        }
    }

    fn desc() -> wgpu::VertexBufferLayout<'static> {
        const ATTRIBUTES: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
            3 => Float32x4,
            4 => Float32x4,
            5 => Float32x4,
            6 => Float32x4,
            7 => Float32x4,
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
    instances: std::ops::Range<u32>,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
    light_dir: [f32; 4],
    light_color: [f32; 4],
    ambient: [f32; 4],
}

#[derive(Debug, Clone)]
pub struct DrawCmd3D {
    pub mesh: MeshId,
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl DrawCmd3D {
    pub fn new(mesh: MeshId, position: Vec3) -> Self {
        Self {
            mesh,
            position,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }

    pub fn with_rotation(mut self, rotation: Quat) -> Self {
        self.rotation = rotation;
        self
    }

    pub fn with_scale(mut self, scale: Vec3) -> Self {
        self.scale = scale;
        self
    }

    pub fn with_uniform_scale(mut self, scale: f32) -> Self {
        self.scale = Vec3::splat(scale);
        self
    }

    pub(crate) fn transform_matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.position)
    }
}

#[derive(Debug, Clone)]
pub struct Viewmodel3D {
    pub camera: Camera3D,
    pub(crate) draws: Vec<DrawCmd3D>,
}

impl Viewmodel3D {
    pub fn new() -> Self {
        let mut camera = Camera3D::new();
        camera.z_near = 0.01;
        camera.z_far = 16.0;
        camera.fov_y = 50.0f32.to_radians();
        Self {
            camera,
            draws: Vec::with_capacity(32),
        }
    }

    pub fn draw_mesh(&mut self, mesh: MeshId, position: Vec3) {
        self.draws.push(DrawCmd3D::new(mesh, position));
    }

    pub fn draw_mesh_transformed(&mut self, cmd: DrawCmd3D) {
        self.draws.push(cmd);
    }
}

pub struct Frame3D {
    pub camera: Camera3D,
    pub viewmodel: Viewmodel3D,
    pub clear_color: Color,
    pub light_dir: Vec3,
    pub light_color: Color,
    pub light_intensity: f32,
    pub ambient_color: Color,
    pub ambient_intensity: f32,
    pub(crate) draws: Vec<DrawCmd3D>,

    pub(crate) raw_verts: Vec<V3>,
    pub(crate) raw_idxs: Vec<u32>,

    pub(crate) canvases: Vec<Canvas>,
    screen_size: (u32, u32),
    atlas: *const FontAtlas,
}

impl Frame3D {
    pub(crate) fn new(screen_size: (u32, u32), atlas: *const FontAtlas) -> Self {
        Self {
            camera: Camera3D::new(),
            viewmodel: Viewmodel3D::new(),
            clear_color: Color::from_rgba8(40, 40, 50, 255),
            light_dir: Vec3::new(0.4, 0.8, 0.3).normalize(),
            light_color: Color::WHITE,
            light_intensity: 0.8,
            ambient_color: Color::WHITE,
            ambient_intensity: 0.3,
            draws: Vec::with_capacity(256),
            raw_verts: Vec::new(),
            raw_idxs: Vec::new(),
            canvases: Vec::new(),
            screen_size,
            atlas,
        }
    }

    pub fn screen_size(&self) -> (u32, u32) {
        self.screen_size
    }

    pub fn draw_mesh(&mut self, mesh: MeshId, position: Vec3) {
        self.draws.push(DrawCmd3D::new(mesh, position));
    }

    pub fn draw_mesh_transformed(&mut self, cmd: DrawCmd3D) {
        self.draws.push(cmd);
    }

    pub fn draw_viewmodel_mesh(&mut self, mesh: MeshId, position: Vec3) {
        self.viewmodel.draw_mesh(mesh, position);
    }

    pub fn draw_raw(&mut self, vertices: &[V3], indices: &[u32]) {
        let base = self.raw_verts.len() as u32;
        self.raw_verts.extend_from_slice(vertices);
        self.raw_idxs.extend(indices.iter().map(|i| i + base));
    }

    pub fn canvas(&mut self, index: usize) -> &mut Canvas {
        assert!(!self.atlas.is_null(), "Frame3D font atlas not initialized");
        let ss = self.screen_size;
        let a = self.atlas;
        if index >= self.canvases.len() {
            self.canvases.resize_with(index + 1, || Canvas::new(ss, a));
        }
        &mut self.canvases[index]
    }
}

struct GpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
}

impl GpuMesh {
    fn new(device: &wgpu::Device, vertices: &[V3], indices: &[u32]) -> Self {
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
                bytemuck::cast_slice(indices),
                wgpu::BufferUsages::INDEX,
            ),
            index_count: indices.len() as u32,
        }
    }
}

struct GpuTexture {
    _texture: wgpu::Texture,
    _view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

struct OffscreenTarget {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    blit_pipeline: wgpu::RenderPipeline,
    width: u32,
    height: u32,
    scale_mode: Cell<ScaleMode>,
}

pub(crate) struct Renderer3D {
    surface: ManuallyDrop<wgpu::Surface<'static>>,
    device_lost: Arc<AtomicBool>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    instance_buffer: wgpu::Buffer,
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    viewmodel_uniform_buffer: wgpu::Buffer,
    viewmodel_uniform_bind_group: wgpu::BindGroup,
    depth_view: wgpu::TextureView,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    textures: Vec<GpuTexture>,
    sampler: wgpu::Sampler,
    pub(crate) white_texture: TextureId,
    meshes: Vec<GpuMesh>,

    canvas_pipeline: canvas::CanvasPipelines,
    canvas_vb: wgpu::Buffer,
    canvas_vb_capacity: usize,
    pub(crate) fonts: Vec<text::FontAtlas>,
    font_bgl: wgpu::BindGroupLayout,

    offscreen: Option<OffscreenTarget>,
}

fn create_uniform_buffer(device: &wgpu::Device, label: &str) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of::<Uniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_geometry_buffer(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn frame_uniforms(frame: &Frame3D, view_proj: Mat4) -> Uniforms {
    Uniforms {
        view_proj: view_proj.to_cols_array_2d(),
        light_dir: [frame.light_dir.x, frame.light_dir.y, frame.light_dir.z, 0.0],
        light_color: [
            frame.light_color.r,
            frame.light_color.g,
            frame.light_color.b,
            frame.light_intensity,
        ],
        ambient: [
            frame.ambient_color.r,
            frame.ambient_color.g,
            frame.ambient_color.b,
            frame.ambient_intensity,
        ],
    }
}

impl Renderer3D {
    pub async fn new(
        window: Arc<Window>,
        present_mode: wgpu::PresentMode,
        prefer_dx12: bool,
    ) -> Result<Self, String> {
        let size = window.inner_size();
        let (surface, device, queue, surface_config, surface_format) =
            crate::renderer::init_device(
                window,
                present_mode,
                size.width,
                size.height,
                prefer_dx12,
            )
            .await?;

        let depth_view =
            Self::create_depth_texture(&device, surface_config.width, surface_config.height);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh3d_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("mesh3d.wgsl").into()),
        });

        let uniform_buffer = create_uniform_buffer(&device, "uniform_buffer_3d");
        let viewmodel_uniform_buffer =
            create_uniform_buffer(&device, "viewmodel_uniform_buffer_3d");

        let uniform_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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

        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uniform_bg_3d"),
            layout: &uniform_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });

        let viewmodel_uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viewmodel_uniform_bg_3d"),
            layout: &uniform_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: viewmodel_uniform_buffer.as_entire_binding(),
            }],
        });

        let texture_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("texture_bgl_3d"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("texture_sampler_3d"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh3d_pipeline_layout"),
            bind_group_layouts: &[&uniform_bgl],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh3d_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[V3::desc(), Instance::desc()],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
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
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::Less,
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });

        let vertex_buffer = create_geometry_buffer(
            &device,
            "vertex_buffer_3d",
            (INITIAL_VERTICES * std::mem::size_of::<V3>()) as u64,
            wgpu::BufferUsages::VERTEX,
        );

        let index_buffer = create_geometry_buffer(
            &device,
            "index_buffer_3d",
            (INITIAL_INDICES * std::mem::size_of::<u32>()) as u64,
            wgpu::BufferUsages::INDEX,
        );

        let instance_buffer = create_geometry_buffer(
            &device,
            "instance_buffer_3d",
            (INITIAL_INSTANCES * std::mem::size_of::<Instance>()) as u64,
            wgpu::BufferUsages::VERTEX,
        );

        let device_lost = Arc::new(AtomicBool::new(false));
        let lost = device_lost.clone();
        device.set_device_lost_callback(move |reason, message| {
            if reason != wgpu::DeviceLostReason::Destroyed {
                log::error!("GPU device lost: {reason:?} {message}");
                lost.store(true, Ordering::Relaxed);
            }
        });

        let font_bgl = texture_bgl.clone();
        let canvas_pipeline = canvas::pipeline(&device, surface_format, &font_bgl);
        let canvas_vb_capacity = canvas::MAX_CANVAS_VERTICES;
        let canvas_vb = canvas::vertex_buffer(&device, canvas_vb_capacity);
        let font_atlas = text::font_atlas(&device, &queue, &font_bgl);

        let mut renderer = Self {
            surface: ManuallyDrop::new(surface),
            device,
            queue,
            surface_config,
            pipeline,
            vertex_buffer,
            index_buffer,
            instance_buffer,
            device_lost,
            uniform_buffer,
            uniform_bind_group,
            viewmodel_uniform_buffer,
            viewmodel_uniform_bind_group,
            depth_view,
            texture_bind_group_layout: texture_bgl,
            textures: Vec::new(),
            sampler,
            white_texture: TextureId(0),
            meshes: Vec::new(),
            canvas_pipeline,
            canvas_vb,
            canvas_vb_capacity,
            fonts: vec![font_atlas],
            font_bgl,
            offscreen: None,
        };

        renderer.white_texture = renderer.create_texture(1, 1, &[255, 255, 255, 255]);
        return Ok(renderer);
    }

    pub(crate) fn load_font(&mut self, font_bytes: &[u8]) -> text::FontId {
        self.load_font_with(font_bytes, text::FontRaster::Smooth)
    }

    pub(crate) fn load_font_with(
        &mut self,
        font_bytes: &[u8],
        raster: text::FontRaster,
    ) -> text::FontId {
        let id = text::FontId(self.fonts.len());
        let atlas = text::build_atlas_from_bytes(
            &self.device,
            &self.queue,
            &self.font_bgl,
            font_bytes,
            id,
            raster,
        );
        self.fonts.push(atlas);
        id
    }

    pub fn create_texture(&mut self, width: u32, height: u32, pixels: &[u8]) -> TextureId {
        assert_eq!(
            pixels.len(),
            (width * height * 4) as usize,
            "pixel data length must match width × height × 4"
        );

        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("canvas_texture_3d"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            size,
        );

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("texture_bg_3d"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        let id = TextureId(self.textures.len());
        self.textures.push(GpuTexture {
            _texture: texture,
            _view: view,
            bind_group,
        });
        id
    }

    pub fn replace_texture(&mut self, id: TextureId, width: u32, height: u32, pixels: &[u8]) {
        assert_eq!(
            pixels.len(),
            (width * height * 4) as usize,
            "pixel data length must match width × height × 4"
        );

        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("canvas_texture_3d"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            size,
        );

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("texture_bg_3d"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        self.textures[id.0] = GpuTexture {
            _texture: texture,
            _view: view,
            bind_group,
        };
    }

    fn create_depth_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::TextureView {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("depth_texture"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        tex.create_view(&wgpu::TextureViewDescriptor::default())
    }

    pub fn create_mesh(&mut self, vertices: Vec<V3>, indices: Vec<u32>) -> MeshId {
        let id = MeshId(self.meshes.len());
        self.meshes
            .push(GpuMesh::new(&self.device, &vertices, &indices));
        id
    }

    pub fn replace_mesh(&mut self, id: MeshId, vertices: Vec<V3>, indices: Vec<u32>) {
        self.meshes[id.0] = GpuMesh::new(&self.device, &vertices, &indices);
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            self.surface_config.width = width;
            self.surface_config.height = height;
            self.surface.configure(&self.device, &self.surface_config);
            if self.offscreen.is_none() {
                self.depth_view = Self::create_depth_texture(&self.device, width, height);
            }
        }
    }

    pub fn device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Relaxed)
    }

    pub fn render_frame(&mut self, frame: &mut Frame3D) {
        if self.device_lost() {
            return;
        }
        let output = match self.surface.get_current_texture() {
            Ok(t) => t,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.surface_config);
                return;
            }
            Err(e) => {
                log::error!("Surface error: {e:?}");
                return;
            }
        };
        let swap_view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame3d_encoder"),
            });
        self.encode_frame_to_view(&mut encoder, frame, &swap_view);
        self.queue.submit(std::iter::once(encoder.finish()));
        output.present();
    }

    pub fn capture_frame_rgba(&mut self, frame: &mut Frame3D) -> Result<CapturedFrame, String> {
        let width = self.surface_config.width.max(1);
        let height = self.surface_config.height.max(1);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("capture_texture_3d"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.surface_config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("capture_frame3d_encoder"),
            });
        self.encode_frame_to_view(&mut encoder, frame, &view);
        read_back_texture(
            &self.device,
            &self.queue,
            encoder,
            &texture,
            self.surface_config.format,
            width,
            height,
        )
    }

    fn encode_frame_to_view(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &mut Frame3D,
        output_view: &wgpu::TextureView,
    ) {
        let aspect = match self.offscreen {
            Some(ref ofs) => ofs.width as f32 / ofs.height as f32,
            None => self.surface_config.width as f32 / self.surface_config.height as f32,
        };

        let mut instances = vec![Instance::new(Mat4::IDENTITY, Quat::IDENTITY)];
        let world = self.batch(&frame.draws, Mat4::IDENTITY, &mut instances);
        let camera_from_view = frame.viewmodel.camera.view_matrix().inverse();
        let viewmodel = self.batch(&frame.viewmodel.draws, camera_from_view, &mut instances);
        self.upload_stream(&frame.raw_verts, &frame.raw_idxs, &instances);
        let raw_indices = frame.raw_idxs.len() as u32;

        let uniforms = frame_uniforms(frame, frame.camera.view_projection(aspect));
        self.queue
            .write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let mesh_target = match self.offscreen {
            Some(ref ofs) => &ofs.view,
            None => output_view,
        };

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mesh3d_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: mesh_target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(frame.clear_color.to_wgpu()),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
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

            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.uniform_bind_group, &[]);
            pass.set_vertex_buffer(1, self.instance_buffer.slice(..));
            if raw_indices > 0 {
                pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
                pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..raw_indices, 0, 0..1);
            }
            self.draw_batches(&mut pass, &world);
        }

        if !viewmodel.is_empty() {
            let vm_uniforms = frame_uniforms(frame, frame.viewmodel.camera.view_projection(aspect));
            self.queue.write_buffer(
                &self.viewmodel_uniform_buffer,
                0,
                bytemuck::bytes_of(&vm_uniforms),
            );

            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mesh3d_viewmodel_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: mesh_target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.viewmodel_uniform_bind_group, &[]);
            pass.set_vertex_buffer(1, self.instance_buffer.slice(..));
            self.draw_batches(&mut pass, &viewmodel);
        }

        if let Some(ref ofs) = self.offscreen {
            let (vx, vy, vw, vh) = crate::renderer::blit_viewport(
                ofs.scale_mode.get(),
                ofs.width,
                ofs.height,
                self.surface_config.width,
                self.surface_config.height,
            );
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("blit_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: output_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&ofs.blit_pipeline);
            pass.set_bind_group(0, &ofs.bind_group, &[]);
            pass.set_viewport(vx, vy, vw, vh, 0.0, 1.0);
            pass.draw(0..3, 0..1);
        }

        let device = &self.device;
        let canvas_pipeline = &self.canvas_pipeline;
        let canvas_vb = &mut self.canvas_vb;
        let canvas_vb_capacity = &mut self.canvas_vb_capacity;
        let queue = &self.queue;
        let fonts = &self.fonts;
        let textures = &self.textures;
        let canvas_viewport = self
            .offscreen
            .as_ref()
            .map(|ofs| {
                crate::renderer::blit_viewport(
                    ofs.scale_mode.get(),
                    ofs.width,
                    ofs.height,
                    self.surface_config.width,
                    self.surface_config.height,
                )
            })
            .or(Some((
                0.0,
                0.0,
                self.surface_config.width as f32,
                self.surface_config.height as f32,
            )));
        canvas::render_pass(
            device,
            encoder,
            output_view,
            canvas_pipeline,
            canvas_vb,
            canvas_vb_capacity,
            queue,
            &mut frame.canvases,
            fonts,
            canvas_viewport,
            |texture_id| textures.get(texture_id).map(|texture| &texture.bind_group),
        );
    }

    #[allow(dead_code)]
    pub fn surface_width(&self) -> u32 {
        self.surface_config.width
    }

    #[allow(dead_code)]
    pub fn surface_height(&self) -> u32 {
        self.surface_config.height
    }

    pub fn init_offscreen(&mut self, width: u32, height: u32, scale_mode: ScaleMode) {
        self.depth_view = Self::create_depth_texture(&self.device, width, height);

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen_target_3d"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.surface_config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let blit_shader = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("blit_shader_3d"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../renderer/blit.wgsl").into()),
            });

        let blit_bgl = self
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("blit_bgl_3d"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let blit_sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blit_sampler_3d"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit_bg_3d"),
            layout: &blit_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&blit_sampler),
                },
            ],
        });

        let blit_layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("blit_pipeline_layout_3d"),
                bind_group_layouts: &[&blit_bgl],
                immediate_size: 0,
            });

        let blit_pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("blit_pipeline_3d"),
                layout: Some(&blit_layout),
                vertex: wgpu::VertexState {
                    module: &blit_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &blit_shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.surface_config.format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: 1,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview_mask: None,
                cache: None,
            });

        self.offscreen = Some(OffscreenTarget {
            _texture: texture,
            view,
            bind_group,
            blit_pipeline,
            width,
            height,
            scale_mode: Cell::new(scale_mode),
        });
    }

    pub fn set_scale_mode(&self, mode: ScaleMode) {
        if let Some(ref ofs) = self.offscreen {
            ofs.scale_mode.set(mode);
        }
    }

    fn upload_stream(&mut self, vertices: &[V3], indices: &[u32], instances: &[Instance]) {
        let streams: [(&mut wgpu::Buffer, &str, &[u8], wgpu::BufferUsages); 3] = [
            (
                &mut self.vertex_buffer,
                "vertex_buffer_3d",
                bytemuck::cast_slice(vertices),
                wgpu::BufferUsages::VERTEX,
            ),
            (
                &mut self.index_buffer,
                "index_buffer_3d",
                bytemuck::cast_slice(indices),
                wgpu::BufferUsages::INDEX,
            ),
            (
                &mut self.instance_buffer,
                "instance_buffer_3d",
                bytemuck::cast_slice(instances),
                wgpu::BufferUsages::VERTEX,
            ),
        ];
        for (buffer, label, bytes, usage) in streams {
            if bytes.is_empty() {
                continue;
            }
            let needed = bytes.len() as u64;
            if needed > buffer.size() {
                *buffer =
                    create_geometry_buffer(&self.device, label, needed.next_power_of_two(), usage);
            }
            self.queue.write_buffer(buffer, 0, bytes);
        }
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
            ));
            match batches.last_mut() {
                Some(last) if last.mesh == cmd.mesh.0 => last.instances.end = at + 1,
                _ => batches.push(Batch {
                    mesh: cmd.mesh.0,
                    instances: at..at + 1,
                }),
            }
        }
        batches
    }

    fn draw_batches(&self, pass: &mut wgpu::RenderPass, batches: &[Batch]) {
        for batch in batches {
            let mesh = &self.meshes[batch.mesh];
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.index_count, 0, batch.instances.clone());
        }
    }
}

impl Drop for Renderer3D {
    fn drop(&mut self) {
        if !self.device_lost() {
            unsafe { ManuallyDrop::drop(&mut self.surface) };
        }
    }
}
