use super::mesh::{MeshId, Vertex3D as V3};
use super::{DrawCmd3D, Frame3D};
use crate::assets::Color;
use glam::{Mat4, Quat};

const INITIAL_VERTICES: usize = 4096;
const INITIAL_INDICES: usize = 8192;
const INITIAL_INSTANCES: usize = 256;

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    model: [[f32; 4]; 4],
    rotation: [f32; 4],
    tint: [f32; 4],
}

impl Instance {
    fn new(model: Mat4, rotation: Quat, tint: Color) -> Self {
        Self {
            model: model.to_cols_array_2d(),
            rotation: rotation.to_array(),
            tint: tint.to_array(),
        }
    }

    fn desc() -> wgpu::VertexBufferLayout<'static> {
        const ATTRIBUTES: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![
            3 => Float32x4,
            4 => Float32x4,
            5 => Float32x4,
            6 => Float32x4,
            7 => Float32x4,
            8 => Float32x4,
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

impl Uniforms {
    fn new(frame: &Frame3D, view_proj: Mat4) -> Self {
        let (light, ambient) = (frame.light_color, frame.ambient_color);
        Self {
            view_proj: view_proj.to_cols_array_2d(),
            light_dir: [frame.light_dir.x, frame.light_dir.y, frame.light_dir.z, 0.0],
            light_color: [light.r, light.g, light.b, frame.light_intensity],
            ambient: [ambient.r, ambient.g, ambient.b, frame.ambient_intensity],
        }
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
    depth: wgpu::TextureView,
    size: (u32, u32),
}

impl WorldView {
    pub(crate) fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) -> bool {
        let size = (width.max(1), height.max(1));
        let changed = size != self.size;
        if changed {
            self.depth = depth_texture(device, size);
            self.size = size;
        }
        changed
    }
}

fn depth_texture(device: &wgpu::Device, (width, height): (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("depth_texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

pub(crate) struct WorldRenderer {
    pipeline: wgpu::RenderPipeline,
    camera_layout: wgpu::BindGroupLayout,
    meshes: Vec<GpuMesh>,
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

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh3d_pipeline_layout"),
            bind_group_layouts: &[&camera_layout],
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
                    format,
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

        Self {
            pipeline,
            camera_layout,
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
            depth: depth_texture(device, size),
            size,
        }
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

    pub(crate) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &mut WorldView,
        frame: &Frame3D,
        target: &wgpu::TextureView,
    ) {
        let aspect = view.size.0 as f32 / view.size.1 as f32;

        let mut instances = vec![Instance::new(Mat4::IDENTITY, Quat::IDENTITY, Color::WHITE)];
        let world = self.batch(&frame.draws, Mat4::IDENTITY, &mut instances);
        let camera_from_view = frame.viewmodel.camera.view_matrix().inverse();
        let viewmodel = self.batch(&frame.viewmodel.draws, camera_from_view, &mut instances);

        view.vertices
            .write(device, queue, bytemuck::cast_slice(&frame.raw_verts));
        view.indices
            .write(device, queue, bytemuck::cast_slice(&frame.raw_idxs));
        view.instances
            .write(device, queue, bytemuck::cast_slice(&instances));
        let raw_indices = frame.raw_idxs.len() as u32;

        let uniforms = Uniforms::new(frame, frame.camera.view_projection(aspect));
        view.camera
            .buffer
            .write(device, queue, bytemuck::bytes_of(&uniforms));

        {
            let mut pass = self.pass(
                encoder,
                view,
                &view.camera,
                target,
                "mesh3d_pass",
                wgpu::LoadOp::Clear(frame.clear_color.to_wgpu()),
            );
            if raw_indices > 0 {
                pass.set_vertex_buffer(0, view.vertices.buffer.slice(..));
                pass.set_index_buffer(view.indices.buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..raw_indices, 0, 0..1);
            }
            self.draw_batches(&mut pass, &world);
        }

        if !viewmodel.is_empty() {
            let uniforms = Uniforms::new(frame, frame.viewmodel.camera.view_projection(aspect));
            view.viewmodel
                .buffer
                .write(device, queue, bytemuck::bytes_of(&uniforms));
            let mut pass = self.pass(
                encoder,
                view,
                &view.viewmodel,
                target,
                "mesh3d_viewmodel_pass",
                wgpu::LoadOp::Load,
            );
            self.draw_batches(&mut pass, &viewmodel);
        }
    }

    fn pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        view: &WorldView,
        camera: &CameraBinding,
        target: &wgpu::TextureView,
        label: &str,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> wgpu::RenderPass<'e> {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &view.depth,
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
        pass.set_bind_group(0, &camera.bind_group, &[]);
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
                cmd.tint,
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
