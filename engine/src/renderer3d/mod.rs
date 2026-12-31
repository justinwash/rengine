mod air;
pub mod camera;
pub mod mesh;
mod post;
mod surface;
mod world;

pub use air::{Sprite3D, SpriteFacing, SpriteShape};
pub use camera::Camera3D;
pub(crate) use surface::flat as face_flat;
pub use surface::{Material3D, Surface3D};
pub use mesh::{cube_mesh, floor_quad, wall_quad, MeshId, Vertex3D};

use crate::app::ScaleMode;
use crate::assets::Color;
use crate::canvas::{self, Canvas, PixelGrid};
use crate::renderer::{read_back_texture, CapturedFrame, TextureId};
use crate::text::{self, FontAtlas};
use glam::{Mat4, Quat, Vec3};
use mesh::Vertex3D as V3;
pub(crate) use world::{WorldRenderer, WorldView};

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use winit::window::Window;

#[derive(Debug, Clone)]
pub struct DrawCmd3D {
    pub mesh: MeshId,
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    pub tint: Color,
    pub glow: f32,
    pub rim: f32,
    pub outlined: bool,
    pub surface: Surface3D,
}

impl DrawCmd3D {
    pub fn new(mesh: MeshId, position: Vec3) -> Self {
        Self {
            mesh,
            position,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
            tint: Color::WHITE,
            glow: 0.0,
            rim: 0.0,
            outlined: false,
            surface: Surface3D::default(),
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

    pub fn with_tint(mut self, tint: Color) -> Self {
        self.tint = tint;
        self
    }

    pub fn with_glow(mut self, glow: f32) -> Self {
        self.glow = glow;
        self
    }

    pub fn with_rim(mut self, rim: f32) -> Self {
        self.rim = rim;
        self
    }

    /// Draws the edge `Look3D::outline` asks for around everything marked so.
    pub fn with_outline(mut self, outlined: bool) -> Self {
        self.outlined = outlined;
        self
    }

    /// Only for meshes whose vertices don't name a surface of their own.
    pub fn with_surface(mut self, surface: Surface3D) -> Self {
        self.surface = surface;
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
    pub sprites: Vec<Sprite3D>,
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
            sprites: Vec::new(),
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SunShadows {
    pub center: Vec3,
    pub radius: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lamp3D {
    pub position: Vec3,
    pub size: Vec3,
    pub color: Color,
    pub intensity: f32,
    pub fade: f32,
}

pub const MAX_LAMPS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FootShadow {
    pub position: Vec3,
    pub radius: f32,
}

pub const MAX_FOOT_SHADOWS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look3D {
    pub bloom: f32,
    pub bloom_from: f32,
    pub soft_highlights: bool,
    pub saturation: f32,
    /// Above 1 pushes darks and lights apart.
    pub contrast: f32,
    /// How much corners and creases darken, from 0 to 1.
    pub corners: f32,
    /// The color and the width in pixels at 1080p. Past 1 the color glows.
    pub outline: Option<(Color, f32)>,
}

impl Default for Look3D {
    fn default() -> Self {
        Self {
            bloom: 0.0,
            bloom_from: 1.0,
            soft_highlights: false,
            saturation: 1.0,
            contrast: 1.0,
            corners: 0.0,
            outline: None,
        }
    }
}

/// How much work goes into a picture, for slower graphics cards.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Detail3D {
    /// The world is drawn at this share of the window's width and height, from
    /// 0.25 to 1, and enlarged with FSR 1. Canvases stay sharp.
    pub scale: f32,
    /// Pixels along each side of the sun's shadow map.
    pub shadow_size: u32,
    /// Materials catch the light on their grain, seams and dents.
    pub relief: bool,
}

impl Default for Detail3D {
    fn default() -> Self {
        Self {
            scale: 1.0,
            shadow_size: 4096,
            relief: true,
        }
    }
}

impl Detail3D {
    pub(crate) fn scaled(&self, (width, height): (u32, u32)) -> (u32, u32) {
        let scale = self.scale.clamp(0.25, 1.0);
        let part = |side: u32| ((side as f32 * scale).round() as u32).max(1);
        (part(width), part(height))
    }

    pub(crate) fn shadow_side(&self) -> u32 {
        self.shadow_size.clamp(256, 4096)
    }
}

/// What is behind everything. Without a horizon it is one flat color.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sky3D {
    pub horizon: Option<Color>,
    /// The distance in meters at which things have mostly faded into the
    /// horizon, or 0 for clear air.
    pub haze: f32,
    /// How much of the sky is clouds, from 0 to 1. Needs a horizon.
    pub clouds: f32,
    pub stars: f32,
}

pub(crate) struct RawPart {
    pub indices: std::ops::Range<u32>,
    pub glow: f32,
    pub rim: f32,
    pub outlined: bool,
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
    pub ground_color: Option<Color>,
    pub shadows: Option<SunShadows>,
    pub lamps: Vec<Lamp3D>,
    pub foot_shadows: Vec<FootShadow>,
    pub look: Look3D,
    pub detail: Detail3D,
    pub sky: Sky3D,
    pub sprites: Vec<Sprite3D>,
    /// Seconds, for water and anything else that moves by itself.
    pub time: f32,
    pub(crate) draws: Vec<DrawCmd3D>,
    pub(crate) new_meshes: Vec<(MeshId, Vec<V3>, Vec<u32>)>,

    pub(crate) raw_verts: Vec<V3>,
    pub(crate) raw_idxs: Vec<u32>,
    pub(crate) raw_parts: Vec<RawPart>,

    pub(crate) canvases: Vec<Canvas>,
    screen_size: (u32, u32),
    fonts: *const [FontAtlas],
    pixel_grid: PixelGrid,
    /// Where this one goes in the window, as shares of it.
    part: [f32; 4],
    parts: Vec<Frame3D>,
}

impl Frame3D {
    pub(crate) fn new(screen_size: (u32, u32), fonts: *const [FontAtlas]) -> Self {
        Self {
            camera: Camera3D::new(),
            viewmodel: Viewmodel3D::new(),
            clear_color: Color::from_rgba8(40, 40, 50, 255),
            light_dir: Vec3::new(0.4, 0.8, 0.3).normalize(),
            light_color: Color::WHITE,
            light_intensity: 0.8,
            ambient_color: Color::WHITE,
            ambient_intensity: 0.3,
            ground_color: None,
            shadows: None,
            lamps: Vec::new(),
            foot_shadows: Vec::new(),
            look: Look3D::default(),
            detail: Detail3D::default(),
            sky: Sky3D::default(),
            sprites: Vec::new(),
            time: 0.0,
            draws: Vec::with_capacity(256),
            new_meshes: Vec::new(),
            raw_verts: Vec::new(),
            raw_idxs: Vec::new(),
            raw_parts: Vec::new(),
            canvases: Vec::new(),
            screen_size,
            fonts,
            pixel_grid: PixelGrid::default(),
            part: [0.0, 0.0, 1.0, 1.0],
            parts: Vec::new(),
        }
    }

    /// Splits the window into parts that each draw a world and screens of their
    /// own, for players who share it. A part is a left, top, width and height as
    /// shares of the window. This frame then draws no world, only its screens,
    /// which go over all the parts. A fixed render resolution is ignored.
    pub fn split(&mut self, parts: &[[f32; 4]]) -> &mut [Frame3D] {
        let window = {
            let (grid, size) = (self.pixel_grid, self.screen_size);
            (size.0 as f32 * grid.ratio.0, size.1 as f32 * grid.ratio.1)
        };
        let part = |part: &[f32; 4]| {
            let [x, y, w, h] = pixels(*part, window);
            let share = |pixels: f32, ratio: f32| ((pixels / ratio).round() as u32).max(1);
            let size = (share(w, self.pixel_grid.ratio.0), share(h, self.pixel_grid.ratio.1));
            let mut frame = Frame3D::new(size, self.fonts);
            frame.pixel_grid = PixelGrid {
                ratio: (w / size.0 as f32, h / size.1 as f32),
                origin: (x, y),
            };
            frame.part = *part;
            frame
        };
        self.parts = parts.iter().map(part).collect();
        &mut self.parts
    }

    pub fn screen_size(&self) -> (u32, u32) {
        self.screen_size
    }

    pub(crate) fn set_pixel_grid(&mut self, grid: PixelGrid) {
        self.pixel_grid = grid;
    }

    pub fn replace_mesh(&mut self, mesh: MeshId, vertices: Vec<V3>, indices: Vec<u32>) {
        self.new_meshes.push((mesh, vertices, indices));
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
        self.draw_raw_glowing(vertices, indices, 0.0, 0.0, false);
    }

    pub fn draw_raw_glowing(
        &mut self,
        vertices: &[V3],
        indices: &[u32],
        glow: f32,
        rim: f32,
        outlined: bool,
    ) {
        let start = self.raw_idxs.len() as u32;
        self.raw_parts.push(RawPart {
            indices: start..start + indices.len() as u32,
            glow,
            rim,
            outlined,
        });
        let base = self.raw_verts.len() as u32;
        self.raw_verts.extend_from_slice(vertices);
        self.raw_idxs.extend(indices.iter().map(|i| i + base));
    }

    pub fn canvas(&mut self, index: usize) -> &mut Canvas {
        assert!(!self.fonts.is_empty(), "Frame3D has no font");
        let ss = self.screen_size;
        let fonts = self.fonts;
        let grid = self.pixel_grid;
        if index >= self.canvases.len() {
            self.canvases.resize_with(index + 1, || {
                let mut canvas = Canvas::with_fonts(ss, fonts.cast(), fonts);
                canvas.set_pixel_grid(grid);
                canvas
            });
        }
        &mut self.canvases[index]
    }
}

/// A part of a window as whole pixels: left, top, width and height.
fn pixels([x, y, w, h]: [f32; 4], (width, height): (f32, f32)) -> [f32; 4] {
    let across = |share: f32| (share.clamp(0.0, 1.0) * width).round();
    let down = |share: f32| (share.clamp(0.0, 1.0) * height).round();
    let (left, top) = (across(x).min(width - 1.0), down(y).min(height - 1.0));
    [left, top, (across(x + w) - left).max(1.0), (down(y + h) - top).max(1.0)]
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

/// What was sent to the GPU, to send it again when the GPU is lost.
#[derive(Default)]
struct Sources {
    meshes: Vec<(Vec<V3>, Vec<u32>)>,
    textures: Vec<(u32, u32, Vec<u8>)>,
    fonts: Vec<(Vec<u8>, text::FontRaster)>,
}

pub(crate) struct Renderer3D {
    window: Arc<Window>,
    present_mode: wgpu::PresentMode,
    prefer_dx12: bool,
    sources: Sources,
    lose_after: Option<u32>,
    surface: Option<wgpu::Surface<'static>>,
    device_lost: Arc<AtomicBool>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_config: wgpu::SurfaceConfiguration,
    world: WorldRenderer,
    view: WorldView,
    /// One for each part of a split window.
    part_views: Vec<WorldView>,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    textures: Vec<GpuTexture>,
    sampler: wgpu::Sampler,
    pub(crate) white_texture: TextureId,

    canvas_pipeline: canvas::CanvasPipelines,
    canvas_vb: wgpu::Buffer,
    canvas_vb_capacity: usize,
    pub(crate) fonts: Vec<text::FontAtlas>,
    font_bgl: wgpu::BindGroupLayout,

    offscreen: Option<OffscreenTarget>,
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
                window.clone(),
                present_mode,
                size.width,
                size.height,
                prefer_dx12,
            )
            .await?;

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

        let world = WorldRenderer::new(&device, surface_format);
        let view = world.view(&device, surface_config.width, surface_config.height);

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
            window,
            present_mode,
            prefer_dx12,
            sources: Sources::default(),
            lose_after: None,
            surface: Some(surface),
            device,
            queue,
            surface_config,
            device_lost,
            world,
            view,
            part_views: Vec::new(),
            texture_bind_group_layout: texture_bgl,
            textures: Vec::new(),
            sampler,
            white_texture: TextureId(0),
            canvas_pipeline,
            canvas_vb,
            canvas_vb_capacity,
            fonts: vec![font_atlas],
            font_bgl,
            offscreen: None,
        };

        renderer.white_texture = renderer.create_texture(1, 1, &[255, 255, 255, 255]);
        Ok(renderer)
    }

    /// Starts over on a new device with everything under the ids it had.
    pub fn rebuild(&mut self) -> Result<(), String> {
        self.let_go_of_window();
        let mut fresh = pollster::block_on(Self::new(
            self.window.clone(),
            self.present_mode,
            self.prefer_dx12,
        ))?;
        let sources = std::mem::take(&mut self.sources);
        fresh.textures.clear();
        for (width, height, pixels) in sources.textures {
            fresh.keep_texture(width, height, pixels);
        }
        for (bytes, raster) in &sources.fonts {
            fresh.load_font_with(bytes, *raster);
        }
        for (vertices, indices) in sources.meshes {
            fresh.create_mesh(vertices, indices);
        }
        if let Some(ofs) = &self.offscreen {
            fresh.init_offscreen(ofs.width, ofs.height, ofs.scale_mode.get());
        }
        *self = fresh;
        Ok(())
    }

    /// A window takes only one surface at a time. Drivers may fail in any way
    /// once the device is gone, and there is nothing left to clean up then.
    fn let_go_of_window(&mut self) {
        let surface = self.surface.take();
        let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(surface)));
        if dropped.is_err() {
            log::error!("the lost surface could not be released");
        }
    }

    /// Test aid: takes the device away after so many frames.
    pub(crate) fn lose_after(&mut self, frames: Option<u32>) {
        self.lose_after = frames;
    }

    pub(crate) fn count_down(&mut self) {
        match &mut self.lose_after {
            Some(0) => {
                self.lose_after = None;
                self.device.destroy();
                self.device_lost.store(true, Ordering::Relaxed);
            }
            Some(left) => *left -= 1,
            None => {}
        }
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
        self.sources.fonts.push((font_bytes.to_vec(), raster));
        id
    }

    pub fn create_texture(&mut self, width: u32, height: u32, pixels: &[u8]) -> TextureId {
        self.keep_texture(width, height, pixels.to_vec())
    }

    fn keep_texture(&mut self, width: u32, height: u32, pixels: Vec<u8>) -> TextureId {
        let id = TextureId(self.sources.textures.len());
        if !self.device_lost() {
            let texture = self.upload_texture(width, height, &pixels);
            self.textures.push(texture);
        }
        self.sources.textures.push((width, height, pixels));
        id
    }

    fn upload_texture(&self, width: u32, height: u32, pixels: &[u8]) -> GpuTexture {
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
            texture_binding_view_dimension: None,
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

        GpuTexture {
            _texture: texture,
            _view: view,
            bind_group,
        }
    }

    pub fn replace_texture(&mut self, id: TextureId, width: u32, height: u32, pixels: &[u8]) {
        if !self.device_lost() {
            self.textures[id.0] = self.upload_texture(width, height, pixels);
        }
        self.sources.textures[id.0] = (width, height, pixels.to_vec());
    }

    pub fn create_mesh(&mut self, vertices: Vec<V3>, indices: Vec<u32>) -> MeshId {
        let id = MeshId(self.sources.meshes.len());
        if !self.device_lost() {
            self.world.create_mesh(&self.device, &vertices, &indices);
        }
        self.sources.meshes.push((vertices, indices));
        id
    }

    pub fn replace_mesh(&mut self, id: MeshId, vertices: Vec<V3>, indices: Vec<u32>) {
        if !self.device_lost() {
            self.world
                .replace_mesh(&self.device, id, &vertices, &indices);
        }
        self.sources.meshes[id.0] = (vertices, indices);
    }

    fn take_meshes(&mut self, new_meshes: &mut Vec<(MeshId, Vec<V3>, Vec<u32>)>) {
        for (id, vertices, indices) in new_meshes.drain(..) {
            self.replace_mesh(id, vertices, indices);
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if self.device_lost() {
            return;
        }
        if width > 0 && height > 0 {
            self.surface_config.width = width;
            self.surface_config.height = height;
            if let Some(surface) = &self.surface {
                surface.configure(&self.device, &self.surface_config);
            }
            if self.offscreen.is_none() {
                self.world.resize(&mut self.view, width, height);
            }
        }
    }

    pub fn device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Relaxed)
    }

    pub fn render_frame(&mut self, frame: &mut Frame3D) {
        self.count_down();
        self.take_meshes(&mut frame.new_meshes);
        for part in &mut frame.parts {
            self.take_meshes(&mut part.new_meshes);
        }
        if self.device_lost() {
            return;
        }
        let Some(surface) = &self.surface else { return };
        let output = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                surface.configure(&self.device, &self.surface_config);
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
                label: Some("frame3d_encoder"),
            });
        self.encode_frame_to_view(&mut encoder, frame, &swap_view);
        self.queue.submit(std::iter::once(encoder.finish()));
        self.queue.present(output);
    }

    pub fn capture_frame_rgba(&mut self, frame: &mut Frame3D) -> Result<CapturedFrame, String> {
        let width = self.surface_config.width.max(1);
        let height = self.surface_config.height.max(1);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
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

    /// Never draw the scene straight onto `output_view`: with a depth buffer, that
    /// makes Nvidia's Vulkan driver on Windows log errors and drop the GPU.
    fn encode_frame_to_view(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &mut Frame3D,
        output_view: &wgpu::TextureView,
    ) {
        self.take_meshes(&mut frame.new_meshes);
        if !frame.parts.is_empty() {
            self.draw_parts(frame, output_view);
            let whole = (0.0, 0.0, self.surface_config.width as f32, self.surface_config.height as f32);
            self.draw_canvases(encoder, frame, output_view, whole);
            return;
        }
        let mesh_target = match self.offscreen {
            Some(ref ofs) => &ofs.view,
            None => output_view,
        };
        self.world.encode(
            &self.device,
            &self.queue,
            encoder,
            &mut self.view,
            frame,
            mesh_target,
            None,
        );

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
            .unwrap_or((
                0.0,
                0.0,
                self.surface_config.width as f32,
                self.surface_config.height as f32,
            ));
        self.draw_canvases(encoder, frame, output_view, canvas_viewport);
    }

    /// Each part is sent off on its own, because they take turns with the buffer
    /// the screens are drawn from.
    fn draw_parts(&mut self, frame: &mut Frame3D, output_view: &wgpu::TextureView) {
        let window = (self.surface_config.width as f32, self.surface_config.height as f32);
        while self.part_views.len() < frame.parts.len() {
            self.part_views.push(self.world.view(&self.device, 1, 1));
        }
        for (i, part) in frame.parts.iter_mut().enumerate() {
            let label = Some("frame3d_part_encoder");
            let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label });
            if i == 0 {
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("between_parts_pass"),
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
            }
            self.take_meshes(&mut part.new_meshes);
            let place = pixels(part.part, window);
            let [x, y, w, h] = place;
            let view = &mut self.part_views[i];
            self.world.resize(view, w as u32, h as u32);
            self.world.encode(&self.device, &self.queue, &mut encoder, view, part, output_view, Some(place));
            self.draw_canvases(&mut encoder, part, output_view, (x, y, w, h));
            self.queue.submit(std::iter::once(encoder.finish()));
        }
    }

    fn draw_canvases(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &mut Frame3D,
        output_view: &wgpu::TextureView,
        viewport: (f32, f32, f32, f32),
    ) {
        let textures = &self.textures;
        canvas::render_pass(
            &self.device,
            encoder,
            output_view,
            &self.canvas_pipeline,
            &mut self.canvas_vb,
            &mut self.canvas_vb_capacity,
            &self.queue,
            &mut frame.canvases,
            &self.fonts,
            Some(viewport),
            |texture_id| textures.get(texture_id).map(|texture| &texture.bind_group),
        );
    }

    /// Where a canvas `logical` pixels across lands on the window.
    pub(crate) fn canvas_pixel_grid(&self, logical: (u32, u32)) -> PixelGrid {
        let (w, h) = (self.surface_config.width, self.surface_config.height);
        let (vx, vy, vw, vh) = match self.offscreen.as_ref() {
            Some(ofs) => crate::renderer::blit_viewport(ofs.scale_mode.get(), ofs.width, ofs.height, w, h),
            None => (0.0, 0.0, w as f32, h as f32),
        };
        PixelGrid {
            ratio: (vw / logical.0.max(1) as f32, vh / logical.1.max(1) as f32),
            origin: (vx, vy),
        }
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
        self.world.resize(&mut self.view, width, height);

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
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
                bind_group_layouts: &[Some(&blit_bgl)],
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
}

impl Drop for Renderer3D {
    fn drop(&mut self) {
        self.let_go_of_window();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_of_an_odd_window_fill_it_without_overlapping() {
        for size in [(1281.0, 801.0), (1920.0, 1080.0), (3.0, 3.0)] {
            let [top, low] = [[0.0, 0.0, 1.0, 0.5], [0.0, 0.5, 1.0, 0.5]].map(|part| pixels(part, size));
            assert_eq!((top[1], top[1] + top[3], low[1] + low[3]), (0.0, low[1], size.1));
            assert_eq!((top[2], low[2]), (size.0, size.0));
        }
    }
}
