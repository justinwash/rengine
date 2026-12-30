use super::world::texture;
use super::Look3D;

pub(crate) const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// What FSR works on: a finished picture that fits the screen's range.
const SEEN: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const HAZE_LEVELS: usize = 6;

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Settings {
    bloom: f32,
    bloom_from: f32,
    soft: f32,
    saturation: f32,
    outline: [f32; 4],
    contrast: f32,
    _pad: [f32; 3],
}

impl Settings {
    fn new(look: &Look3D) -> Self {
        Self {
            bloom: look.bloom.max(0.0),
            bloom_from: look.bloom_from.max(0.0),
            soft: look.soft_highlights as u8 as f32,
            saturation: look.saturation,
            outline: look.outline.map_or([0.0; 4], |(color, width)| {
                [color.r, color.g, color.b, width.max(0.0)]
            }),
            contrast: look.contrast,
            _pad: [0.0; 3],
        }
    }
}

pub(crate) struct PostPipelines {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    bright: wgpu::RenderPipeline,
    shrink: wgpu::RenderPipeline,
    grow: wgpu::RenderPipeline,
    finish: wgpu::RenderPipeline,
    finish_small: wgpu::RenderPipeline,
    enlarge: wgpu::RenderPipeline,
    sharpen: wgpu::RenderPipeline,
}

/// The finished picture on its way from the size it was drawn at to the size
/// it is shown at.
struct Enlarged {
    small: wgpu::TextureView,
    big: wgpu::TextureView,
    from_small: wgpu::BindGroup,
    from_big: wgpu::BindGroup,
}

pub(crate) struct PostTextures {
    pub picture: wgpu::TextureView,
    settings: wgpu::Buffer,
    haze: Vec<wgpu::TextureView>,
    from_picture: wgpu::BindGroup,
    from_both: wgpu::BindGroup,
    from_haze: Vec<wgpu::BindGroup>,
    enlarged: Option<Enlarged>,
}

impl PostPipelines {
    pub(crate) fn new(device: &wgpu::Device, target: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("post3d_shader"),
            source: wgpu::ShaderSource::Wgsl(concat!(include_str!("post3d.wgsl"), "\n", include_str!("fsr.wgsl")).into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let picture = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post3d_bgl"),
            entries: &[
                entry(0, picture),
                entry(1, picture),
                entry(
                    2,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                entry(
                    3,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("post3d_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post3d_pipeline_layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry_point, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_cover"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry_point),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let added = wgpu::BlendState {
            color: add,
            alpha: add,
        };
        Self {
            bright: pipeline("fs_bright", HDR, wgpu::BlendState::REPLACE),
            shrink: pipeline("fs_shrink", HDR, wgpu::BlendState::REPLACE),
            grow: pipeline("fs_grow", HDR, added),
            finish: pipeline("fs_finish", target, wgpu::BlendState::REPLACE),
            finish_small: pipeline("fs_finish", SEEN, wgpu::BlendState::REPLACE),
            enlarge: pipeline("fs_easu", SEEN, wgpu::BlendState::REPLACE),
            sharpen: pipeline("fs_rcas", target, wgpu::BlendState::REPLACE),
            layout,
            sampler,
        }
    }

    /// `shown` is the size of the target, which `size` is enlarged to.
    pub(crate) fn textures(&self, device: &wgpu::Device, size: (u32, u32), shown: (u32, u32)) -> PostTextures {
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let picture = texture(device, "picture3d_texture", HDR, size, 1, usage);
        let haze: Vec<wgpu::TextureView> = (1..=HAZE_LEVELS)
            .map(|level| {
                let size = ((size.0 >> level).max(1), (size.1 >> level).max(1));
                texture(device, "haze3d_texture", HDR, size, 1, usage)
            })
            .collect();
        let settings = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post3d_settings"),
            size: std::mem::size_of::<Settings>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = |from: &wgpu::TextureView, haze: &wgpu::TextureView| {
            let entries = [
                wgpu::BindingResource::TextureView(from),
                wgpu::BindingResource::TextureView(haze),
                wgpu::BindingResource::Sampler(&self.sampler),
                settings.as_entire_binding(),
            ];
            let entries: Vec<wgpu::BindGroupEntry> = (0..)
                .zip(entries)
                .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource })
                .collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("post3d_bind_group"),
                layout: &self.layout,
                entries: &entries,
            })
        };
        let enlarged = (size != shown).then(|| {
            let small = texture(device, "small3d_texture", SEEN, size, 1, usage);
            let big = texture(device, "big3d_texture", SEEN, shown, 1, usage);
            Enlarged {
                from_small: group(&small, &picture),
                from_big: group(&big, &picture),
                small,
                big,
            }
        });
        PostTextures {
            enlarged,
            from_picture: group(&picture, &picture),
            from_both: group(&picture, &haze[0]),
            from_haze: haze.iter().map(|level| group(level, &picture)).collect(),
            settings,
            picture,
            haze,
        }
    }

    /// Draws over all of `target`, or only the pixels in `place`: left, top,
    /// width and height.
    pub(crate) fn encode(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        textures: &PostTextures,
        look: &Look3D,
        target: &wgpu::TextureView,
        place: Option<[f32; 4]>,
    ) {
        let settings = Settings::new(look);
        queue.write_buffer(&textures.settings, 0, bytemuck::bytes_of(&settings));
        let mut cover = |pipeline, from, to, load| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post3d_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: to,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, from, &[]);
            if let (true, Some([x, y, w, h])) = (std::ptr::eq(to, target), place) {
                pass.set_viewport(x, y, w, h, 0.0, 1.0);
            }
            pass.draw(0..3, 0..1);
        };
        // The other parts of the target may be drawn already.
        let last = if place.is_some() { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::BLACK) };
        let fresh = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
        let haze = &textures.haze;
        if settings.bloom > 0.0 {
            cover(&self.bright, &textures.from_picture, &haze[0], fresh);
            for level in 1..haze.len() {
                let from = &textures.from_haze[level - 1];
                cover(&self.shrink, from, &haze[level], fresh);
            }
            for level in (1..haze.len()).rev() {
                let from = &textures.from_haze[level];
                cover(&self.grow, from, &haze[level - 1], wgpu::LoadOp::Load);
            }
        }
        match &textures.enlarged {
            None => cover(&self.finish, &textures.from_both, target, last),
            Some(enlarged) => {
                cover(&self.finish_small, &textures.from_both, &enlarged.small, fresh);
                cover(&self.enlarge, &enlarged.from_small, &enlarged.big, fresh);
                cover(&self.sharpen, &enlarged.from_big, target, last);
            }
        }
    }
}
