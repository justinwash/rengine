pub mod camera;
pub mod nineslice;
pub mod postfx;
pub mod sprite;
pub mod texture;

pub use camera::{Camera2D, CameraBounds};
pub use nineslice::NineSlice;
pub use postfx::{PostEffect, PostFxChain};
pub use sprite::{DrawParams, Sprite};
pub use texture::TextureId;

use crate::app::ScaleMode;
use crate::assets::Color;
use crate::canvas::{self, Canvas, DrawTexture, PixelGrid};
use crate::renderer3d::{Frame3D, MeshId, Vertex3D, WorldRenderer, WorldView};
use crate::text;
use crate::text::FontAtlas;

use postfx::PostFxPipeline;
use sprite::Vertex;

use std::cell::Cell;
use std::sync::Arc;
use winit::window::Window;

const MAX_SPRITES: usize = 10_000;
const MAX_VERTICES: usize = MAX_SPRITES * 4;
const MAX_INDICES: usize = MAX_SPRITES * 6;
const BYTES_PER_PIXEL: u32 = 4;

#[derive(Debug, PartialEq, Eq, Hash)]
pub struct RenderTarget {
    id: usize,
    texture: TextureId,
    width: u32,
    height: u32,
}

impl RenderTarget {
    pub fn texture_id(&self) -> TextureId {
        self.texture
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

struct TargetFrame {
    target_id: usize,
    texture: TextureId,
    frame: Frame,
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub struct WorldTarget {
    id: usize,
    texture: TextureId,
}

impl WorldTarget {
    pub fn texture_id(&self) -> TextureId {
        self.texture
    }
}

struct WorldFrame {
    target_id: usize,
    texture: TextureId,
    frame: Frame3D,
}

pub struct Frame {
    pub(crate) sprites: Vec<DrawParams>,
    pub camera: Camera2D,
    pub clear_color: Color,

    pub(crate) canvases: Vec<Canvas>,
    render_targets: Vec<TargetFrame>,
    world_targets: Vec<WorldFrame>,
    screen_size: (u32, u32),
    atlas: *const FontAtlas,
    /// Every loaded atlas, handed to each `Canvas` so `ui_font` (and any
    /// caller holding a `FontId`) can draw and measure in a non-default face.
    fonts: *const [FontAtlas],
    /// Where this frame's canvases land in physical pixels; see
    /// [`set_pixel_grid`](Self::set_pixel_grid).
    pixel_grid: PixelGrid,
}

impl Frame {
    pub fn new() -> Self {
        Self {
            sprites: Vec::with_capacity(256),
            camera: Camera2D::new(),
            clear_color: Color::BLACK,
            canvases: Vec::new(),
            render_targets: Vec::new(),
            world_targets: Vec::new(),
            screen_size: (1, 1),
            atlas: std::ptr::null(),
            fonts: std::ptr::slice_from_raw_parts(std::ptr::null(), 0),
            pixel_grid: PixelGrid::default(),
        }
    }

    /// Where this frame's canvases land in physical pixels, so text is
    /// rasterised at the size it appears and placed on whole pixels. The run
    /// loop sets it after [`begin`](Self::begin); a frame that is never told
    /// (a render target) draws one canvas pixel to one physical pixel.
    pub(crate) fn set_pixel_grid(&mut self, grid: PixelGrid) {
        self.pixel_grid = grid;
        for canvas in &mut self.canvases {
            canvas.set_pixel_grid(grid);
        }
    }

    pub fn screen_size(&self) -> (u32, u32) {
        self.screen_size
    }

    /// The `nth` (0-based, in draw order: canvas by canvas, then node by node)
    /// laid-out scene node called `name` that resolved a rect this frame, as
    /// screen pixels `[x, y, w, h]` (origin top-left, y down). Needs node
    /// records (`canvas::node_records_enabled`); `None` without them.
    pub fn find_node_rect(&self, name: &str, nth: usize) -> Option<[f32; 4]> {
        self.canvases
            .iter()
            .filter_map(|canvas| canvas.audit())
            .flat_map(|audit| audit.records.iter())
            .filter_map(|record| match record {
                crate::canvas::AuditRecord::Node {
                    name: n,
                    rect: Some(rect),
                    ..
                } if n == name => Some(*rect),
                _ => None,
            })
            .nth(nth)
    }

    /// Every named node that resolved a rect this frame, in draw order, with
    /// its rect (`[x, y, w, h]`, screen pixels, y down). Repeated names stay
    /// repeated, in the order `find_node_rect`'s `nth` counts them.
    pub fn node_rects(&self) -> Vec<(String, [f32; 4])> {
        self.canvases
            .iter()
            .filter_map(|canvas| canvas.audit())
            .flat_map(|audit| audit.records.iter())
            .filter_map(|record| match record {
                crate::canvas::AuditRecord::Node {
                    name,
                    rect: Some(rect),
                    ..
                } => Some((name.clone(), *rect)),
                _ => None,
            })
            .collect()
    }

    /// Every node name that resolved a rect this frame, deduplicated, in draw
    /// order. For error messages that need to say what *was* on screen.
    pub fn visible_node_names(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.canvases
            .iter()
            .filter_map(|canvas| canvas.audit())
            .flat_map(|audit| audit.records.iter())
            .filter_map(|record| match record {
                crate::canvas::AuditRecord::Node {
                    name,
                    rect: Some(_),
                    ..
                } => Some(name.clone()),
                _ => None,
            })
            .filter(|name| seen.insert(name.clone()))
            .collect()
    }

    pub fn draw_sprite(&mut self, params: DrawParams) {
        self.sprites.push(params);
    }

    pub fn draw(&mut self, texture: TextureId, position: glam::Vec2, size: glam::Vec2) {
        self.sprites.push(DrawParams::new(texture, position, size));
    }

    pub fn draw_colored(
        &mut self,
        texture: TextureId,
        position: glam::Vec2,
        size: glam::Vec2,
        color: Color,
    ) {
        self.sprites
            .push(DrawParams::new(texture, position, size).with_color(color));
    }

    pub fn draw_nine_slice(
        &mut self,
        nine_slice: &NineSlice,
        position: glam::Vec2,
        size: glam::Vec2,
    ) {
        nine_slice.patches_into(position, size, &mut self.sprites);
    }

    pub fn begin(&mut self, screen_size: (u32, u32), atlas: &FontAtlas) {
        self.begin_with_fonts(screen_size, atlas, std::slice::from_ref(atlas));
    }

    /// [`begin`](Self::begin) with the renderer's full font table, so a
    /// `Canvas` can resolve any loaded [`FontId`](crate::text::FontId) rather
    /// than only the default face. `atlas` stays the default (font 0).
    pub fn begin_with_fonts(
        &mut self,
        screen_size: (u32, u32),
        atlas: &FontAtlas,
        fonts: &[FontAtlas],
    ) {
        self.sprites.clear();
        self.canvases.clear();
        self.render_targets.clear();
        self.world_targets.clear();
        self.clear_color = Color::BLACK;
        self.screen_size = screen_size;
        self.atlas = atlas as *const FontAtlas;
        self.fonts = fonts as *const [FontAtlas];
    }

    pub fn canvas(&mut self, index: usize) -> &mut Canvas {
        assert!(
            !self.atlas.is_null(),
            "Frame font atlas not initialized; call begin() before canvas()"
        );
        let ss = self.screen_size;
        let a = self.atlas;
        let fonts = self.fonts;
        let grid = self.pixel_grid;
        if index >= self.canvases.len() {
            self.canvases.resize_with(index + 1, || {
                let mut canvas = Canvas::with_fonts(ss, a, fonts);
                canvas.set_pixel_grid(grid);
                canvas
            });
        }
        &mut self.canvases[index]
    }

    pub fn render_target(&mut self, target: &RenderTarget) -> &mut Frame {
        assert!(
            !self.atlas.is_null(),
            "Frame font atlas not initialized; call begin() before render_target()"
        );

        if let Some(index) = self
            .render_targets
            .iter()
            .position(|existing| existing.target_id == target.id)
        {
            return &mut self.render_targets[index].frame;
        }

        let atlas = unsafe { &*self.atlas };
        let mut frame = Frame::new();
        match unsafe { self.fonts.as_ref() } {
            Some(fonts) => frame.begin_with_fonts(target.size(), atlas, fonts),
            None => frame.begin(target.size(), atlas),
        }
        self.render_targets.push(TargetFrame {
            target_id: target.id,
            texture: target.texture,
            frame,
        });
        &mut self.render_targets.last_mut().unwrap().frame
    }

    pub fn world_target(&mut self, target: &WorldTarget, size: (u32, u32)) -> &mut Frame3D {
        let index = self
            .world_targets
            .iter()
            .position(|existing| existing.target_id == target.id)
            .unwrap_or_else(|| {
                self.world_targets.push(WorldFrame {
                    target_id: target.id,
                    texture: target.texture,
                    frame: Frame3D::new(
                        (size.0.max(1), size.1.max(1)),
                        std::ptr::slice_from_raw_parts(self.atlas, 1),
                    ),
                });
                self.world_targets.len() - 1
            });
        &mut self.world_targets[index].frame
    }
}

fn push_active_render_target(active_targets: &mut Vec<usize>, texture_index: usize) {
    assert!(
        !active_targets.contains(&texture_index),
        "render target cycle detected while rendering texture {:?}",
        TextureId(texture_index)
    );
    active_targets.push(texture_index);
}

fn validate_render_target_frame(frame: &mut Frame, texture_index: usize) {
    let target_texture = TextureId(texture_index);
    assert!(
        frame
            .sprites
            .iter()
            .all(|sprite| sprite.texture != target_texture),
        "render target {:?} cannot sample itself in the sprite pass",
        target_texture
    );

    for canvas in &mut frame.canvases {
        canvas.finalize();
    }

    let uses_target_texture = frame.canvases.iter().any(|canvas| {
        canvas
            .segments
            .iter()
            .any(|segment| segment.texture == DrawTexture::Texture(texture_index))
    });
    assert!(
        !uses_target_texture,
        "render target {:?} cannot sample itself in the canvas pass",
        target_texture
    );
}

struct GpuTexture {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba8: Vec<u8>,
}

fn padded_bytes_per_row(width: u32) -> u32 {
    let unpadded = width * BYTES_PER_PIXEL;
    let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    unpadded.div_ceil(alignment) * alignment
}

pub(crate) fn read_back_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mut encoder: wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> Result<CapturedFrame, String> {
    let padded_bytes_per_row = padded_bytes_per_row(width);
    let output_size = padded_bytes_per_row as u64 * height as u64;
    let readback_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("capture_readback_buffer"),
        size: output_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback_buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );

    queue.submit(std::iter::once(encoder.finish()));

    let slice = readback_buffer.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result.map_err(|error| error.to_string()));
    });
    let _ = device.poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: None,
    });

    let map_result = receiver
        .recv()
        .map_err(|error| format!("capture readback channel failed: {error}"))?;
    map_result?;

    let mapped = slice
        .get_mapped_range()
        .map_err(|error| format!("capture readback failed: {error}"))?;
    let mut rgba8 = vec![0; (width * height * BYTES_PER_PIXEL) as usize];
    let row_bytes = (width * BYTES_PER_PIXEL) as usize;
    let padded_row_bytes = padded_bytes_per_row as usize;
    for row in 0..height as usize {
        let source_start = row * padded_row_bytes;
        let source_end = source_start + row_bytes;
        let dest_start = row * row_bytes;
        let dest_end = dest_start + row_bytes;
        rgba8[dest_start..dest_end].copy_from_slice(&mapped[source_start..source_end]);
    }
    drop(mapped);
    readback_buffer.unmap();

    // The capture texture inherits the surface format, which is commonly a
    // BGRA order on Windows/DX12. The readback above copies raw bytes into an
    // RGBA-labelled buffer, so swap R and B for BGRA surfaces — otherwise the
    // saved PNG has red and blue channels flipped versus the real window.
    if matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    ) {
        for px in rgba8.chunks_exact_mut(BYTES_PER_PIXEL as usize) {
            px.swap(0, 2);
        }
    }

    Ok(CapturedFrame {
        width,
        height,
        rgba8,
    })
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

pub(crate) struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    projection_buffer: wgpu::Buffer,
    projection_bind_group: wgpu::BindGroup,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    textures: Vec<GpuTexture>,
    sampler: wgpu::Sampler,
    /// The sampler for textures that carry a mip chain: nearest when drawn
    /// at their own size or larger, filtered through the chain when drawn
    /// smaller. See [`Renderer::set_texture_mipmaps`].
    mip_sampler: wgpu::Sampler,
    /// Whether textures created from now on get a mip chain.
    mipmaps: bool,
    pub(crate) white_texture: TextureId,
    render_targets: Vec<TextureId>,
    world: Option<WorldRenderer>,
    world_views: Vec<Option<WorldView>>,

    canvas_pipeline: canvas::CanvasPipelines,
    canvas_vb: wgpu::Buffer,
    canvas_vb_capacity: usize,
    pub(crate) fonts: Vec<text::FontAtlas>,
    font_bgl: wgpu::BindGroupLayout,

    offscreen: Option<OffscreenTarget>,
    postfx: Option<PostFxPipeline>,
}

/// The wgpu backends to try, in priority order.
///
/// Returns Vulkan first: it is the native path on the Steam Deck and Linux, and a
/// Windows build running under Proton/Wine takes Vulkan directly rather than
/// through the fragile D3D12 -> vkd3d-proton translation that can fail to create
/// an adapter or device. On a machine without Vulkan the adapter lookup simply
/// fails and [`init_device`] falls through to the next backend, so this ordering
/// is safe even on a stock Windows box whose only GPU API is D3D12.
///
/// An explicit `WGPU_BACKEND` environment variable (e.g. "vulkan" or "dx12")
/// overrides the order. wgpu only honours this when the app asks for it, which
/// the previous hardcoded `Backends::all()` did not - setting the variable had
/// no effect at all. That is fixed here.
fn pick_backends(prefer_dx12: bool) -> Vec<wgpu::Backends> {
    if let Some(env) = wgpu::Backends::from_env() {
        if !env.is_empty() {
            return vec![env];
        }
    }
    let mut backends = vec![
        wgpu::Backends::VULKAN,
        wgpu::Backends::METAL,
        wgpu::Backends::DX12,
        wgpu::Backends::GL,
    ];
    if prefer_dx12 && cfg!(windows) && !running_under_wine() {
        backends.swap(0, 2);
    }
    backends
}

fn env_number(name: &str) -> Option<u32> {
    std::env::var(name).ok()?.parse().ok()
}

fn present_mode_from_env() -> Option<wgpu::PresentMode> {
    match std::env::var("RENGINE_PRESENT_MODE").ok()?.as_str() {
        "fifo" => Some(wgpu::PresentMode::Fifo),
        "mailbox" => Some(wgpu::PresentMode::Mailbox),
        "immediate" => Some(wgpu::PresentMode::Immediate),
        other => {
            log::warn!("RENGINE_PRESENT_MODE: unknown value {other}");
            None
        }
    }
}

#[cfg(windows)]
fn running_under_wine() -> bool {
    use std::ffi::{c_char, c_void};
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleA(name: *const c_char) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr());
        !ntdll.is_null() && !GetProcAddress(ntdll, c"wine_get_version".as_ptr()).is_null()
    }
}

#[cfg(not(windows))]
fn running_under_wine() -> bool {
    false
}

/// Create the swap surface, adapter, device and surface configuration, retrying
/// across [`pick_backends`] candidates instead of panicking on the first miss.
///
/// The previous code hard-`.unwrap()`ed surface creation and `.expect()`ed the
/// adapter and device. That was modelled on a Windows machine that always has
/// D3D12; under Proton/Wine the D3D12 backend (vkd3d-proton) can fail, so the
/// process panicked in the frame after the window opened - the crash being
/// reported. Retrying the next backend turns that crash into a working Vulkan
/// (or GL) session, and returns a descriptive error only if every backend fails.
pub(crate) async fn init_device(
    window: Arc<Window>,
    present_mode: wgpu::PresentMode,
    width: u32,
    height: u32,
    prefer_dx12: bool,
) -> Result<
    (
        wgpu::Surface<'static>,
        wgpu::Device,
        wgpu::Queue,
        wgpu::SurfaceConfiguration,
        wgpu::TextureFormat,
    ),
    String,
> {
    let mut last_error = "no wgpu backend was available".to_string();
    for backend in pick_backends(prefer_dx12) {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: backend,
            backend_options: wgpu::BackendOptions::from_env_or_default(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = match instance.create_surface(window.clone()) {
            Ok(surface) => surface,
            Err(error) => {
                last_error = format!("{backend:?}: could not create the window surface: {error}");
                continue;
            }
        };
        let adapter = match instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
        {
            Ok(adapter) => adapter,
            Err(error) => {
                last_error = format!("{backend:?}: no compatible GPU adapter: {error}");
                continue;
            }
        };
        let (device, queue) = match adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("rengine_device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::default(),
                ..Default::default()
            })
            .await
        {
            Ok((device, queue)) => (device, queue),
            Err(error) => {
                last_error = format!("{backend:?}: could not create the GPU device: {error}");
                continue;
            }
        };
        let caps = surface.get_capabilities(&adapter);
        let surface_format = caps
            .formats
            .iter()
            .find(|f| f.has_srgb_suffix())
            .copied()
            .unwrap_or(caps.formats[0]);
        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: width.max(1),
            height: height.max(1),
            present_mode: present_mode_from_env().unwrap_or(present_mode),
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: env_number("RENGINE_FRAME_LATENCY").unwrap_or(2),
        };
        log::info!(
            "present mode {:?}, frame latency {}, offered {:?}",
            surface_config.present_mode,
            surface_config.desired_maximum_frame_latency,
            caps.present_modes
        );
        surface.configure(&device, &surface_config);
        log::info!("wgpu initialized on backend: {backend:?}");
        return Ok((surface, device, queue, surface_config, surface_format));
    }
    Err(format!("no usable GPU backend: {last_error}"))
}

impl Renderer {
    pub async fn new(window: Arc<Window>, present_mode: wgpu::PresentMode) -> Result<Self, String> {
        let size = window.inner_size();
        let (surface, device, queue, surface_config, surface_format) =
            init_device(window, present_mode, size.width, size.height, false).await?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sprite_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("sprite.wgsl").into()),
        });

        let projection_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("projection_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let texture_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("texture_bgl"),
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

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sprite_pipeline_layout"),
            bind_group_layouts: &[Some(&projection_bgl), Some(&texture_bgl)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sprite_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(Vertex::desc())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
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

        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vertex_buffer"),
            size: (MAX_VERTICES * std::mem::size_of::<Vertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let index_data: Vec<u32> = (0..MAX_SPRITES as u32)
            .flat_map(|i| {
                let b = i * 4;
                [b, b + 1, b + 2, b + 2, b + 3, b]
            })
            .collect();

        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("index_buffer"),
            size: (MAX_INDICES * std::mem::size_of::<u32>()) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&index_buffer, 0, bytemuck::cast_slice(&index_data));

        let projection_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("projection_buffer"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let projection_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("projection_bg"),
            layout: &projection_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: projection_buffer.as_entire_binding(),
            }],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sprite_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        // Magnification stays nearest, so a sprite drawn at its own size or
        // larger keeps hard pixels; only minification reads the mip chain.
        let mip_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sprite_mip_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let font_bgl = texture_bgl.clone();
        let canvas_pipeline = canvas::pipeline(&device, surface_format, &font_bgl);
        let canvas_vb_capacity = canvas::MAX_CANVAS_VERTICES;
        let canvas_vb = canvas::vertex_buffer(&device, canvas_vb_capacity);
        let font_atlas = text::font_atlas(&device, &queue, &font_bgl);

        let mut renderer = Self {
            surface,
            device,
            queue,
            surface_config,
            pipeline,
            vertex_buffer,
            index_buffer,
            projection_buffer,
            projection_bind_group,
            texture_bind_group_layout: texture_bgl,
            textures: Vec::new(),
            sampler,
            mip_sampler,
            mipmaps: false,
            white_texture: TextureId(0),
            render_targets: Vec::new(),
            world: None,
            world_views: Vec::new(),
            canvas_pipeline,
            canvas_vb,
            canvas_vb_capacity,
            fonts: vec![font_atlas],
            font_bgl,
            offscreen: None,
            postfx: None,
        };

        let white = renderer.create_texture(1, 1, &[255, 255, 255, 255]);
        renderer.white_texture = white;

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

    fn build_texture(
        &self,
        width: u32,
        height: u32,
        pixels: Option<&[u8]>,
        render_target: bool,
        label: &'static str,
    ) -> GpuTexture {
        if let Some(pixels) = pixels {
            assert_eq!(
                pixels.len(),
                (width * height * 4) as usize,
                "pixel data length must match width × height × 4"
            );
        }

        // A mip chain only for uploaded art, and only when asked for: a render
        // target is redrawn every frame and would need its chain rebuilt.
        let chain = match pixels {
            Some(pixels) if self.mipmaps && !render_target => mip_chain(width, height, pixels),
            Some(pixels) => vec![(width, height, pixels.to_vec())],
            None => Vec::new(),
        };
        self.build_texture_from_chain(width, height, chain, render_target, label)
    }

    /// [`build_texture`](Self::build_texture) with its levels already made:
    /// level 0 first, each `(width, height, rgba)`. Empty for a render target.
    fn build_texture_from_chain(
        &self,
        width: u32,
        height: u32,
        chain: Vec<(u32, u32, Vec<u8>)>,
        render_target: bool,
        label: &'static str,
    ) -> GpuTexture {
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        if render_target {
            usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
        }
        let mip_level_count = chain.len().max(1) as u32;

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some(label),
            size,
            mip_level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // A render target is drawn by the same pipelines as the screen,
            // so it takes the screen's format (Bgra8 on many adapters): an
            // Rgba8 target fails validation the moment anything draws to it.
            format: match render_target {
                true => self.surface_config.format,
                false => wgpu::TextureFormat::Rgba8UnormSrgb,
            },
            usage,
            view_formats: &[],
        });

        for (level, (w, h, data)) in chain.iter().enumerate() {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: level as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * w),
                    rows_per_image: Some(*h),
                },
                wgpu::Extent3d {
                    width: *w,
                    height: *h,
                    depth_or_array_layers: 1,
                },
            );
        }

        let sampler = if mip_level_count > 1 {
            &self.mip_sampler
        } else {
            &self.sampler
        };
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("texture_bg"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });

        GpuTexture {
            _texture: texture,
            view,
            bind_group,
        }
    }

    /// Give every texture created from now on a mip chain, so art drawn
    /// smaller than its own size is filtered instead of dropping pixels (the
    /// shimmer of a zoomed-out map). Drawn at its own size or larger it is
    /// still sampled nearest: pixel art stays hard-edged at 100% and up.
    /// Textures that already exist keep what they were made with; render
    /// targets never get a chain.
    pub fn set_texture_mipmaps(&mut self, on: bool) {
        self.mipmaps = on;
    }

    pub fn create_texture(&mut self, width: u32, height: u32, pixels: &[u8]) -> TextureId {
        let id = TextureId(self.textures.len());
        self.textures.push(self.build_texture(
            width,
            height,
            Some(pixels),
            false,
            "sprite_texture",
        ));
        id
    }

    /// Many textures at once, each `(width, height, rgba)`: their mip chains
    /// (when mipmaps are on) are worked out across the machine's cores, then
    /// uploaded in order. For a game that makes thousands of sprites at
    /// startup, where building each chain in turn is most of the wait.
    pub fn create_textures(&mut self, items: &[(u32, u32, &[u8])]) -> Vec<TextureId> {
        for (w, h, pixels) in items {
            assert_eq!(
                pixels.len(),
                (w * h * 4) as usize,
                "pixel data length must match width × height × 4"
            );
        }
        let mipmaps = self.mipmaps;
        let chain_of = |&(w, h, pixels): &(u32, u32, &[u8])| match mipmaps {
            true => mip_chain(w, h, pixels),
            false => vec![(w, h, pixels.to_vec())],
        };
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .max(1);
        let chunk = items.len().div_ceil(threads).max(1);
        let chains: Vec<Vec<(u32, u32, Vec<u8>)>> = std::thread::scope(|scope| {
            let handles: Vec<_> = items
                .chunks(chunk)
                .map(|part| scope.spawn(move || part.iter().map(chain_of).collect::<Vec<_>>()))
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().expect("a mip chain worker panicked"))
                .collect()
        });
        items
            .iter()
            .zip(chains)
            .map(|(&(w, h, _), chain)| {
                let id = TextureId(self.textures.len());
                let texture = self.build_texture_from_chain(w, h, chain, false, "sprite_texture");
                self.textures.push(texture);
                id
            })
            .collect()
    }

    pub fn replace_texture(&mut self, id: TextureId, width: u32, height: u32, pixels: &[u8]) {
        self.textures[id.0] =
            self.build_texture(width, height, Some(pixels), false, "sprite_texture");
    }

    pub fn create_render_target(&mut self, width: u32, height: u32) -> RenderTarget {
        let texture = TextureId(self.textures.len());
        self.textures.push(self.build_texture(
            width.max(1),
            height.max(1),
            None,
            true,
            "render_target_texture",
        ));
        let id = self.render_targets.len();
        self.render_targets.push(texture);
        RenderTarget {
            id,
            texture,
            width: width.max(1),
            height: height.max(1),
        }
    }

    pub fn resize_render_target(&mut self, target: &mut RenderTarget, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        let known_texture = self
            .render_targets
            .get(target.id)
            .copied()
            .expect("invalid render target handle");
        assert_eq!(
            known_texture, target.texture,
            "render target handle is stale"
        );
        self.textures[target.texture.0] =
            self.build_texture(width, height, None, true, "render_target_texture");
        target.width = width;
        target.height = height;
    }

    pub fn create_world_target(&mut self) -> WorldTarget {
        let texture = TextureId(self.textures.len());
        self.textures
            .push(self.build_texture(1, 1, None, true, "world_target_texture"));
        self.world_views.push(None);
        WorldTarget {
            id: self.world_views.len() - 1,
            texture,
        }
    }

    fn world_renderer(&mut self) -> &mut WorldRenderer {
        let (device, format) = (&self.device, self.surface_config.format);
        self.world
            .get_or_insert_with(|| WorldRenderer::new(device, format))
    }

    pub fn create_mesh(&mut self, vertices: &[Vertex3D], indices: &[u32]) -> MeshId {
        let device = self.device.clone();
        self.world_renderer()
            .create_mesh(&device, vertices, indices)
    }

    pub fn replace_mesh(&mut self, id: MeshId, vertices: &[Vertex3D], indices: &[u32]) {
        let device = self.device.clone();
        self.world_renderer()
            .replace_mesh(&device, id, vertices, indices);
    }

    fn render_world_to_texture(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut WorldFrame,
    ) {
        let device = self.device.clone();
        self.world_renderer()
            .replace_meshes(&device, &mut target.frame.new_meshes);
        let world = self.world.as_ref().unwrap();
        let (width, height) = target.frame.screen_size();
        let view = self.world_views[target.target_id]
            .get_or_insert_with(|| world.view(&self.device, 1, 1));
        if world.resize(view, width, height) {
            self.textures[target.texture.0] =
                self.build_texture(width, height, None, true, "world_target_texture");
        }
        let view = self.world_views[target.target_id].as_mut().unwrap();
        world.encode(
            &self.device,
            &self.queue,
            encoder,
            view,
            &target.frame,
            &self.textures[target.texture.0].view,
            None,
        );
    }

    fn upload_frame_batches(
        &mut self,
        frame: &Frame,
        proj_w: f32,
        proj_h: f32,
    ) -> Vec<(usize, u32)> {
        let projection = frame.camera.projection(proj_w, proj_h);
        self.queue.write_buffer(
            &self.projection_buffer,
            0,
            bytemuck::cast_slice(&projection.to_cols_array()),
        );

        let mut sorted: Vec<&DrawParams> = frame.sprites.iter().collect();
        sorted.sort_by(|a, b| {
            a.z_order
                .cmp(&b.z_order)
                .then(a.texture.0.cmp(&b.texture.0))
        });

        let mut vertices: Vec<Vertex> = Vec::with_capacity(sorted.len() * 4);
        for sp in &sorted {
            let (x, y, w, h) = (sp.position.x, sp.position.y, sp.size.x, sp.size.y);
            let color = sp.color.to_array();
            let [u0, v0, uw, vh] = sp.uv_rect;
            let (mut ul, mut ur) = (u0, u0 + uw);
            let (mut vt, mut vb) = (v0, v0 + vh);
            if sp.flip_x {
                std::mem::swap(&mut ul, &mut ur);
            }
            if sp.flip_y {
                std::mem::swap(&mut vt, &mut vb);
            }

            let ox = sp.origin.x;
            let oy = sp.origin.y;
            let corners = [
                [x - ox, y - oy + h],
                [x - ox + w, y - oy + h],
                [x - ox + w, y - oy],
                [x - ox, y - oy],
            ];

            let corners = if sp.rotation != 0.0 {
                let cos = sp.rotation.cos();
                let sin = sp.rotation.sin();
                let px = x;
                let py = y;
                corners.map(|[cx, cy]| {
                    let dx = cx - px;
                    let dy = cy - py;
                    [px + dx * cos - dy * sin, py + dx * sin + dy * cos]
                })
            } else {
                corners
            };

            let uvs = [[ul, vt], [ur, vt], [ur, vb], [ul, vb]];

            for index in 0..4 {
                vertices.push(Vertex {
                    position: corners[index],
                    tex_coords: uvs[index],
                    color,
                });
            }
        }

        if !vertices.is_empty() {
            self.queue
                .write_buffer(&self.vertex_buffer, 0, bytemuck::cast_slice(&vertices));
        }

        let mut batches: Vec<(usize, u32)> = Vec::new();
        if !sorted.is_empty() {
            let mut cur_tex = sorted[0].texture.0;
            let mut count = 1u32;
            for sp in sorted.iter().skip(1) {
                if sp.texture.0 == cur_tex {
                    count += 1;
                } else {
                    batches.push((cur_tex, count));
                    cur_tex = sp.texture.0;
                    count = 1;
                }
            }
            batches.push((cur_tex, count));
        }

        batches
    }

    fn render_frame_to_texture(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &mut Frame,
        texture_index: usize,
        active_targets: &mut Vec<usize>,
    ) {
        push_active_render_target(active_targets, texture_index);
        self.render_nested_targets(encoder, frame, active_targets);
        validate_render_target_frame(frame, texture_index);
        let batches = self.upload_frame_batches(
            frame,
            frame.screen_size.0 as f32,
            frame.screen_size.1 as f32,
        );

        {
            let target_view = &self.textures[texture_index].view;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render_target_sprite_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(frame.clear_color.to_wgpu()),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            if !batches.is_empty() {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.projection_bind_group, &[]);
                pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
                pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);

                let mut sprite_offset: u32 = 0;
                for &(tex_idx, count) in &batches {
                    pass.set_bind_group(1, &self.textures[tex_idx].bind_group, &[]);
                    let idx_start = sprite_offset * 6;
                    let idx_count = count * 6;
                    pass.draw_indexed(idx_start..idx_start + idx_count, 0, 0..1);
                    sprite_offset += count;
                }
            }
        }

        let target_view = &self.textures[texture_index].view;
        let device = &self.device;
        let canvas_pipeline = &self.canvas_pipeline;
        // Its own vertex buffer, not the screen's: buffer writes all land
        // before the frame's commands run, so a target drawn from the shared
        // buffer would draw whatever the screen's canvas wrote there last.
        let count = frame
            .canvases
            .iter()
            .map(|c| c.vertices().len())
            .sum::<usize>()
            .max(1);
        let mut target_vb = canvas::vertex_buffer(device, count);
        let mut target_vb_capacity = count;
        let canvas_vb = &mut target_vb;
        let canvas_vb_capacity = &mut target_vb_capacity;
        let queue = &self.queue;
        let fonts = &self.fonts;
        let textures = &self.textures;
        canvas::render_pass(
            device,
            encoder,
            target_view,
            canvas_pipeline,
            canvas_vb,
            canvas_vb_capacity,
            queue,
            &mut frame.canvases,
            fonts,
            None,
            |texture_id| textures.get(texture_id).map(|texture| &texture.bind_group),
        );

        let popped = active_targets.pop();
        debug_assert_eq!(popped, Some(texture_index));
    }

    fn render_nested_targets(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &mut Frame,
        active_targets: &mut Vec<usize>,
    ) {
        for target in &mut frame.world_targets {
            self.render_world_to_texture(encoder, target);
        }
        for target_frame in &mut frame.render_targets {
            self.render_frame_to_texture(
                encoder,
                &mut target_frame.frame,
                target_frame.texture.0,
                active_targets,
            );
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            self.surface_config.width = width;
            self.surface_config.height = height;
            self.surface.configure(&self.device, &self.surface_config);
        }
    }

    fn encode_frame_to_view(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &mut Frame,
        postfx_chain: &PostFxChain,
        final_view: &wgpu::TextureView,
        final_size: (u32, u32),
    ) {
        {
            let effects = postfx_chain.effects.borrow();
            let is_dirty = *postfx_chain.dirty.borrow();
            if effects.is_empty() {
                if is_dirty {
                    self.postfx = None;
                    *postfx_chain.dirty.borrow_mut() = false;
                }
            } else if self.offscreen.is_some() {
                let ofs = self.offscreen.as_ref().unwrap();
                let (w, h) = (ofs.width, ofs.height);
                if self.postfx.is_none() {
                    let mut pfx =
                        PostFxPipeline::new(&self.device, w, h, self.surface_config.format);
                    pfx.set_source_view(&self.device, &ofs.view);
                    self.postfx = Some(pfx);
                }
                let pfx = self.postfx.as_mut().unwrap();
                pfx.resize(&self.device, w, h);
                if is_dirty {
                    pfx.set_source_view(&self.device, &ofs.view);
                    pfx.rebuild(&self.device, &effects);
                    *postfx_chain.dirty.borrow_mut() = false;
                }
            }
        }

        let mut active_targets = Vec::new();
        self.render_nested_targets(encoder, frame, &mut active_targets);

        // Frame positions are authored in logical game pixels. The render view
        // may be a larger physical framebuffer on a HiDPI display, but the GPU
        // viewport scales these coordinates to that framebuffer; using the
        // physical surface size here makes every sprite half-sized at 2x DPI.
        let (proj_w, proj_h) = (frame.screen_size.0 as f32, frame.screen_size.1 as f32);
        let batches = self.upload_frame_batches(frame, proj_w, proj_h);
        let sprite_target = match self.offscreen {
            Some(ref ofs) => &ofs.view,
            None => final_view,
        };

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sprite_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: sprite_target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(frame.clear_color.to_wgpu()),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            if !batches.is_empty() {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.projection_bind_group, &[]);
                pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
                pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);

                let mut sprite_offset: u32 = 0;
                for &(tex_idx, count) in &batches {
                    pass.set_bind_group(1, &self.textures[tex_idx].bind_group, &[]);
                    let idx_start = sprite_offset * 6;
                    let idx_count = count * 6;
                    pass.draw_indexed(idx_start..idx_start + idx_count, 0, 0..1);
                    sprite_offset += count;
                }
            }
        }

        if let Some(ref ofs) = self.offscreen {
            let blit_source_bg = if let Some(ref pfx) = self.postfx {
                if pfx.pass_count() > 0 {
                    let effects = postfx_chain.effects.borrow();
                    pfx.run(encoder, &self.queue, &effects);
                    pfx.last_output_bind_group(pfx.pass_count())
                } else {
                    &ofs.bind_group
                }
            } else {
                &ofs.bind_group
            };

            let (vx, vy, vw, vh) = blit_viewport(
                ofs.scale_mode.get(),
                ofs.width,
                ofs.height,
                final_size.0,
                final_size.1,
            );
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("blit_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: final_view,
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
            pass.set_bind_group(0, blit_source_bg, &[]);
            pass.set_viewport(vx, vy, vw, vh, 0.0, 1.0);
            pass.draw(0..3, 0..1);
        }

        // Letterbox the canvas/text into the same rect the offscreen sprite layer
        // blits to, so crisp UI text lines up with the scaled pixel canvas.
        let canvas_viewport = Some(match self.offscreen.as_ref() {
            Some(ofs) => blit_viewport(
                ofs.scale_mode.get(),
                ofs.width,
                ofs.height,
                final_size.0,
                final_size.1,
            ),
            None => (0.0, 0.0, final_size.0 as f32, final_size.1 as f32),
        });
        let device = &self.device;
        let canvas_pipeline = &self.canvas_pipeline;
        let canvas_vb = &mut self.canvas_vb;
        let canvas_vb_capacity = &mut self.canvas_vb_capacity;
        let queue = &self.queue;
        let fonts = &self.fonts;
        let textures = &self.textures;
        canvas::render_pass(
            device,
            encoder,
            final_view,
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

    pub fn render_frame(&mut self, frame: &mut Frame, postfx_chain: &PostFxChain) {
        let output = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.surface_config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Occluded => return,
            other => {
                log::error!("Surface error: {other:?}");
                return;
            }
        };
        let swap_view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame_encoder"),
            });
        self.encode_frame_to_view(
            &mut encoder,
            frame,
            postfx_chain,
            &swap_view,
            (self.surface_config.width, self.surface_config.height),
        );

        self.queue.submit(std::iter::once(encoder.finish()));
        self.queue.present(output);
    }

    pub fn capture_frame_rgba(
        &mut self,
        frame: &mut Frame,
        postfx_chain: &PostFxChain,
    ) -> Result<CapturedFrame, String> {
        let width = self.surface_config.width.max(1);
        let height = self.surface_config.height.max(1);
        let capture_texture = self.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some("capture_texture"),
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
        let capture_view = capture_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("capture_frame_encoder"),
            });
        self.encode_frame_to_view(
            &mut encoder,
            frame,
            postfx_chain,
            &capture_view,
            (width, height),
        );
        read_back_texture(
            &self.device,
            &self.queue,
            encoder,
            &capture_texture,
            self.surface_config.format,
            width,
            height,
        )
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
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some("offscreen_target"),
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
                label: Some("blit_shader"),
                source: wgpu::ShaderSource::Wgsl(include_str!("blit.wgsl").into()),
            });

        let blit_bgl = self
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("blit_bgl"),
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
            label: Some("blit_sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit_bg"),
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
                label: Some("blit_pipeline_layout"),
                bind_group_layouts: &[Some(&blit_bgl)],
                immediate_size: 0,
            });

        let blit_pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("blit_pipeline"),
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

    /// The fixed-canvas size and active scale mode, when a render resolution is
    /// configured. `None` means the game renders straight to the window and
    /// window space already is canvas space.
    /// Where a canvas `logical` pixels across lands on the window: the same
    /// rect [`encode_frame_to_view`](Self::encode_frame_to_view) gives the
    /// canvas pass, divided by the canvas size.
    pub(crate) fn canvas_pixel_grid(&self, logical: (u32, u32)) -> PixelGrid {
        let (w, h) = (self.surface_config.width, self.surface_config.height);
        let (vx, vy, vw, vh) = match self.offscreen.as_ref() {
            Some(ofs) => blit_viewport(ofs.scale_mode.get(), ofs.width, ofs.height, w, h),
            None => (0.0, 0.0, w as f32, h as f32),
        };
        PixelGrid {
            ratio: (vw / logical.0.max(1) as f32, vh / logical.1.max(1) as f32),
            origin: (vx, vy),
        }
    }

    pub fn offscreen_info(&self) -> Option<(u32, u32, ScaleMode)> {
        self.offscreen
            .as_ref()
            .map(|ofs| (ofs.width, ofs.height, ofs.scale_mode.get()))
    }
}

/// A texture's mip chain, level 0 first: each level half the last (rounded
/// down, at least 1), every texel the average of the 2 x 2 above it.
///
/// Averaged in linear light with premultiplied alpha, so a sprite's edge does
/// not darken where it meets its transparent surround, and each level's fully
/// transparent texels take the colour of their nearest opaque neighbours
/// ("alpha bleeding"), so the filter never blends in the black behind them.
fn mip_chain(width: u32, height: u32, pixels: &[u8]) -> Vec<(u32, u32, Vec<u8>)> {
    let to_lin: Vec<f32> = (0..256)
        .map(|v| {
            let c = v as f32 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        })
        .collect();
    let to_srgb = |l: f32| -> u8 {
        let l = l.clamp(0.0, 1.0);
        let c = if l <= 0.003_130_8 {
            l * 12.92
        } else {
            1.055 * l.powf(1.0 / 2.4) - 0.055
        };
        (c * 255.0 + 0.5) as u8
    };

    // Level 0 as premultiplied linear [r, g, b, a].
    let (mut w, mut h) = (width as usize, height as usize);
    let mut level: Vec<[f32; 4]> = pixels
        .chunks_exact(4)
        .map(|p| {
            let a = p[3] as f32 / 255.0;
            [
                to_lin[p[0] as usize] * a,
                to_lin[p[1] as usize] * a,
                to_lin[p[2] as usize] * a,
                a,
            ]
        })
        .collect();

    let encode = |level: &[[f32; 4]], w: usize, h: usize| -> Vec<u8> {
        let mut out = vec![0u8; w * h * 4];
        let mut known = vec![false; w * h];
        for (i, t) in level.iter().enumerate() {
            if t[3] > 1e-4 {
                out[i * 4] = to_srgb(t[0] / t[3]);
                out[i * 4 + 1] = to_srgb(t[1] / t[3]);
                out[i * 4 + 2] = to_srgb(t[2] / t[3]);
                out[i * 4 + 3] = (t[3] * 255.0 + 0.5).min(255.0) as u8;
                known[i] = true;
            }
        }
        // Bleed colour into the transparent texels, a ring at a time; alpha
        // stays zero, so nothing changes where the art is drawn.
        for _ in 0..8 {
            let mut next = known.clone();
            for y in 0..h {
                for x in 0..w {
                    let i = y * w + x;
                    if known[i] {
                        continue;
                    }
                    let (mut sum, mut n) = ([0u32; 3], 0u32);
                    for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                            continue;
                        }
                        let j = ny as usize * w + nx as usize;
                        if known[j] {
                            for k in 0..3 {
                                sum[k] += out[j * 4 + k] as u32;
                            }
                            n += 1;
                        }
                    }
                    if n > 0 {
                        for k in 0..3 {
                            out[i * 4 + k] = (sum[k] / n) as u8;
                        }
                        next[i] = true;
                    }
                }
            }
            known = next;
        }
        out
    };

    let mut chain = vec![(w as u32, h as u32, encode(&level, w, h))];
    while w > 1 || h > 1 {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut next = vec![[0.0f32; 4]; nw * nh];
        for y in 0..nh {
            for x in 0..nw {
                let mut acc = [0.0f32; 4];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let sx = (x * 2 + dx).min(w - 1);
                    let sy = (y * 2 + dy).min(h - 1);
                    let t = level[sy * w + sx];
                    for k in 0..4 {
                        acc[k] += t[k] * 0.25;
                    }
                }
                next[y * nw + x] = acc;
            }
        }
        level = next;
        w = nw;
        h = nh;
        chain.push((w as u32, h as u32, encode(&level, w, h)));
    }
    chain
}

pub(crate) fn blit_viewport(
    scale_mode: ScaleMode,
    game_w: u32,
    game_h: u32,
    win_w: u32,
    win_h: u32,
) -> (f32, f32, f32, f32) {
    if game_w == 0 || game_h == 0 || win_w == 0 || win_h == 0 {
        return (0.0, 0.0, win_w as f32, win_h as f32);
    }
    let (gw, gh, ww, wh) = (game_w as f32, game_h as f32, win_w as f32, win_h as f32);
    match scale_mode {
        ScaleMode::Stretch => (0.0, 0.0, ww, wh),
        ScaleMode::Letterbox => {
            let scale = (ww / gw).min(wh / gh);
            let w = (gw * scale).round();
            let h = (gh * scale).round();
            (((ww - w) / 2.0).round(), ((wh - h) / 2.0).round(), w, h)
        }
        ScaleMode::PixelPerfect => {
            let scale = (win_w / game_w).min(win_h / game_h);
            if scale == 0 {
                let s = (ww / gw).min(wh / gh);
                let w = (gw * s).round();
                let h = (gh * s).round();
                (((ww - w) / 2.0).round(), ((wh - h) / 2.0).round(), w, h)
            } else {
                let w = game_w * scale;
                let h = game_h * scale;
                let x = (win_w - w) / 2;
                let y = (win_h - h) / 2;
                (x as f32, y as f32, w as f32, h as f32)
            }
        }
    }
}

/// Map a point from window space into fixed-canvas space, inverting the scale
/// [`blit_viewport`] applies. Both spaces use the engine's UI convention —
/// center origin, y-up — so `point` is what [`crate::input::InputState`] already
/// reports (and what `Engine::mouse_screen_pos` returns), and the result is in
/// the same space as sprite/canvas draw coordinates and `Rect`.
///
/// `blit_viewport` always centers the canvas in the window, so in center-origin
/// space the inverse is a pure per-axis scale with no translation: a window
/// point at the center maps to the canvas center regardless of letterboxing.
/// A point out in the letterbox bars scales past `±game/2`, so it lands outside
/// the canvas and misses every on-canvas widget; callers that care can
/// range-check against [`Rect`].
pub(crate) fn window_to_canvas(
    scale_mode: ScaleMode,
    game_w: u32,
    game_h: u32,
    win_w: u32,
    win_h: u32,
    point: glam::Vec2,
) -> glam::Vec2 {
    let (_vx, _vy, vw, vh) = blit_viewport(scale_mode, game_w, game_h, win_w, win_h);
    if vw <= 0.0 || vh <= 0.0 {
        return point;
    }
    glam::Vec2::new(point.x * game_w as f32 / vw, point.y * game_h as f32 / vh)
}

#[cfg(test)]
mod tests {
    use super::{
        push_active_render_target, validate_render_target_frame, DrawParams, Frame, RenderTarget,
        TextureId,
    };
    use crate::canvas::Canvas;

    #[test]
    fn render_target_exposes_texture_and_size() {
        let target = RenderTarget {
            id: 3,
            texture: TextureId(7),
            width: 320,
            height: 180,
        };

        assert_eq!(target.texture_id(), TextureId(7));
        assert_eq!(target.size(), (320, 180));
    }

    #[test]
    #[should_panic(expected = "render target cycle detected")]
    fn render_target_cycle_detection_panics() {
        let mut active_targets = vec![7];
        push_active_render_target(&mut active_targets, 7);
    }

    #[test]
    #[should_panic(expected = "cannot sample itself in the sprite pass")]
    fn render_target_validation_rejects_sprite_feedback() {
        let mut frame = Frame::new();
        frame.sprites.push(DrawParams::new(
            TextureId(7),
            glam::Vec2::ZERO,
            glam::Vec2::new(16.0, 16.0),
        ));
        validate_render_target_frame(&mut frame, 7);
    }

    #[test]
    #[should_panic(expected = "cannot sample itself in the canvas pass")]
    fn render_target_validation_rejects_canvas_feedback() {
        let mut frame = Frame::new();
        let mut canvas = Canvas::new((320, 180), std::ptr::null());
        canvas.image(TextureId(7), -16.0, -16.0, 32.0, 32.0);
        frame.canvases.push(canvas);
        validate_render_target_frame(&mut frame, 7);
    }

    use super::{blit_viewport, window_to_canvas};
    use crate::app::ScaleMode;

    fn assert_vec_close(a: glam::Vec2, b: glam::Vec2) {
        assert!(
            (a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3,
            "expected {b:?}, got {a:?}"
        );
    }

    #[test]
    fn window_to_canvas_inverts_pixel_perfect_letterbox() {
        // 640x360 canvas in a 1400x720 window: PixelPerfect picks 2x (1280x720)
        // centered, leaving 60px bars left and right. Coordinates are the
        // engine's center-origin, y-up convention (window center == origin).
        let (m, gw, gh, ww, wh) = (ScaleMode::PixelPerfect, 640, 360, 1400, 720);
        let (vx, vy, vw, vh) = blit_viewport(m, gw, gh, ww, wh);
        assert_eq!((vx, vy, vw, vh), (60.0, 0.0, 1280.0, 720.0));

        // Window center -> canvas center.
        assert_vec_close(
            window_to_canvas(m, gw, gh, ww, wh, glam::Vec2::ZERO),
            glam::Vec2::ZERO,
        );
        // Top-left corner of the drawn area (window center-origin (-640, +360))
        // -> canvas top-left corner (-320, +180).
        assert_vec_close(
            window_to_canvas(m, gw, gh, ww, wh, glam::Vec2::new(-640.0, 360.0)),
            glam::Vec2::new(-320.0, 180.0),
        );
        // A point out in the left letterbox bar scales past -320 (misses widgets).
        assert!(window_to_canvas(m, gw, gh, ww, wh, glam::Vec2::new(-690.0, 0.0)).x < -320.0);
    }

    #[test]
    fn window_to_canvas_roundtrips_arbitrary_letterbox() {
        // Deliberately odd, non-integer window to exercise the fractional
        // Letterbox scale. Forward-map a canvas point into the window, invert it.
        let (m, gw, gh, ww, wh) = (ScaleMode::Letterbox, 640, 360, 1000, 900);
        let (_vx, _vy, vw, vh) = blit_viewport(m, gw, gh, ww, wh);
        for p in [
            glam::Vec2::new(0.0, 0.0),
            glam::Vec2::new(-320.0, 180.0),
            glam::Vec2::new(300.0, -150.0),
        ] {
            let win = glam::Vec2::new(p.x * vw / gw as f32, p.y * vh / gh as f32);
            assert_vec_close(window_to_canvas(m, gw, gh, ww, wh, win), p);
        }
    }

    #[test]
    fn window_to_canvas_stretch_is_per_axis_ratio() {
        // Stretch fills the window, so each axis scales independently.
        let (m, gw, gh, ww, wh) = (ScaleMode::Stretch, 640, 360, 1280, 720);
        assert_vec_close(
            window_to_canvas(m, gw, gh, ww, wh, glam::Vec2::new(640.0, -360.0)),
            glam::Vec2::new(320.0, -180.0),
        );
    }
}
