//! Drawing moving grids (T4-06, `moving-structures.md` "Rendering"): each
//! grid is meshed once in its own space and drawn where its pose says, with
//! a model matrix per mesh chunk, the block textures of the terrain and one
//! light level per grid.

use std::collections::BTreeMap;

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, Mat4, Quat, Vec3};
use mesh::MeshChunkQuads;
use wgpu::util::DeviceExt;

use crate::terrain::renderer::{CameraParams, DEPTH_FORMAT, TerrainRenderer};

/// Block edge of one mesh chunk.
const CHUNK: i32 = 32;
/// Stride of one draw's uniform (the largest offset alignment).
const DRAW_STRIDE: u64 = 256;

/// Where a grid is drawn and how it is lit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridDraw {
    /// World position of the grid's local origin corner.
    pub position: DVec3,
    /// Local to world rotation.
    pub rotation: Quat,
    /// Block light `0..=15`.
    pub block_light: u8,
    /// Sky light `0..=15`: the world's at the grid's position.
    pub sky_light: u8,
    /// Grass tint, linear RGB.
    pub grass: [f32; 3],
    /// Foliage tint, linear RGB.
    pub foliage: [f32; 3],
}

impl Default for GridDraw {
    fn default() -> Self {
        Self {
            position: DVec3::ZERO,
            rotation: Quat::IDENTITY,
            block_light: 0,
            sky_light: 15,
            grass: [1.0; 3],
            foliage: [1.0; 3],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ViewUniform {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    sky: [f32; 4],
    fog: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DrawUniform {
    model: [[f32; 4]; 4],
    light: [f32; 4],
    grass: [f32; 4],
    foliage: [f32; 4],
}

struct Mesh {
    quads: wgpu::Buffer,
    /// Mesh chunk position in grid space and its quads in the buffer.
    chunks: Vec<([i32; 3], std::ops::Range<u32>)>,
    draw: GridDraw,
}

/// The model matrix of a mesh chunk of a grid, relative to `origin`.
fn model(draw: &GridDraw, origin: glam::IVec3, chunk: [i32; 3]) -> Mat4 {
    let shift = (draw.position - origin.as_dvec3()).as_vec3();
    let local = Vec3::new(
        (chunk[0] * CHUNK) as f32,
        (chunk[1] * CHUNK) as f32,
        (chunk[2] * CHUNK) as f32,
    );
    Mat4::from_translation(shift) * Mat4::from_quat(draw.rotation) * Mat4::from_translation(local)
}

/// Renderer of moving grids; draws into the terrain's color and depth.
pub struct GridRenderer {
    pipeline: wgpu::RenderPipeline,
    view_layout: wgpu::BindGroupLayout,
    draw_layout: wgpu::BindGroupLayout,
    view_buf: wgpu::Buffer,
    draws: wgpu::Buffer,
    draw_capacity: u32,
    view_bind: Option<wgpu::BindGroup>,
    draw_bind: wgpu::BindGroup,
    meshes: BTreeMap<u64, Mesh>,
    /// Quad ranges of the prepared frame: grid and range, in uniform order.
    frame: Vec<(u64, std::ops::Range<u32>)>,
}

impl GridRenderer {
    /// Creates the pipeline for targets of `color_format` and
    /// [`DEPTH_FORMAT`].
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn new(device: &wgpu::Device, color_format: wgpu::TextureFormat) -> Self {
        let source = concat!(
            include_str!("grids.wgsl"),
            include_str!("terrain/quad-decode.wgsl")
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("grids"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty,
            count: None,
        };
        let uniform = |dynamic| wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: None,
        };
        let texture = |sample_type, view_dimension| wgpu::BindingType::Texture {
            sample_type,
            view_dimension,
            multisampled: false,
        };
        let view_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("grid view"),
            entries: &[
                entry(0, uniform(false)),
                entry(
                    1,
                    texture(
                        wgpu::TextureSampleType::Float { filterable: true },
                        wgpu::TextureViewDimension::D2Array,
                    ),
                ),
                entry(
                    2,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                entry(
                    3,
                    texture(
                        wgpu::TextureSampleType::Uint,
                        wgpu::TextureViewDimension::D2,
                    ),
                ),
            ],
        });
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("grid draw"),
            entries: &[entry(0, uniform(true))],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("grids"),
            bind_group_layouts: &[Some(&view_layout), Some(&draw_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grids"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 8,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Uint32x2],
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(color_format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let view_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grid view"),
            size: std::mem::size_of::<ViewUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let draw_capacity = 64;
        let (draws, draw_bind) = draw_buffer(device, &draw_layout, draw_capacity);
        Self {
            pipeline,
            view_layout,
            draw_layout,
            view_buf,
            draws,
            draw_capacity,
            view_bind: None,
            draw_bind,
            meshes: BTreeMap::new(),
            frame: Vec::new(),
        }
    }

    /// Sets (or replaces) a grid's mesh: the quads of its mesh chunks
    /// (`mesh::grid::mesh_sections`). An empty mesh removes the grid.
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        id: u64,
        chunks: &[([i32; 3], &MeshChunkQuads)],
        draw: GridDraw,
    ) {
        let mut data = Vec::new();
        let mut ranges = Vec::with_capacity(chunks.len());
        for &(pos, quads) in chunks {
            let start = data.len() as u32;
            for (dir, (solid, clear)) in quads.quads.iter().zip(&quads.translucent).enumerate() {
                // The face direction travels in bits 61..63, as in the
                // terrain's quad buffer.
                data.extend(
                    solid
                        .iter()
                        .chain(clear)
                        .map(|q| q.0 | ((dir as u64) << 61)),
                );
            }
            ranges.push((pos, start..data.len() as u32));
        }
        if data.is_empty() {
            self.meshes.remove(&id);
            return;
        }
        let quads = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("grid quads"),
            contents: bytemuck::cast_slice(&data),
            usage: wgpu::BufferUsages::VERTEX,
        });
        self.meshes.insert(
            id,
            Mesh {
                quads,
                chunks: ranges,
                draw,
            },
        );
    }

    /// Moves or relights a grid. Returns `false` if it has no mesh.
    pub fn set_draw(&mut self, id: u64, draw: GridDraw) -> bool {
        self.meshes.get_mut(&id).map(|m| m.draw = draw).is_some()
    }

    /// Forgets a grid.
    pub fn remove(&mut self, id: u64) {
        self.meshes.remove(&id);
    }

    /// Grids with a mesh.
    #[must_use]
    pub fn len(&self) -> usize {
        self.meshes.len()
    }

    /// Whether there is nothing to draw.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.meshes.is_empty()
    }

    /// Writes this frame's uniforms. `camera.relative` must be set (grids
    /// are only drawn camera-relative); without it nothing is drawn.
    /// Textures come from `terrain`, as they are now.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        terrain: &TerrainRenderer,
        camera: &CameraParams,
    ) {
        self.frame.clear();
        let Some(rel) = camera.relative else {
            return;
        };
        if self.meshes.is_empty() {
            return;
        }
        let (blocks, layers, sampler) = terrain.block_bindings();
        self.view_bind = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("grid view"),
            layout: &self.view_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.view_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(blocks),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(layers),
                },
            ],
        }));
        let eye = camera.position - rel.origin.as_vec3();
        let view = ViewUniform {
            view_proj: rel.view_proj.to_cols_array_2d(),
            eye: [eye.x, eye.y, eye.z, camera.daylight],
            sky: [camera.sky[0], camera.sky[1], camera.sky[2], 0.0],
            fog: [camera.fog.0, camera.fog.1, 0.0, 0.0],
        };
        queue.write_buffer(&self.view_buf, 0, bytemuck::bytes_of(&view));

        let total: usize = self.meshes.values().map(|m| m.chunks.len()).sum();
        if total as u32 > self.draw_capacity {
            self.draw_capacity = (total as u32).next_power_of_two();
            (self.draws, self.draw_bind) =
                draw_buffer(device, &self.draw_layout, self.draw_capacity);
        }
        let mut data = vec![0_u8; total * DRAW_STRIDE as usize];
        let mut at = 0;
        for (&id, mesh) in &self.meshes {
            let d = &mesh.draw;
            let rgb = |c: [f32; 3]| [c[0], c[1], c[2], 1.0];
            for (chunk, range) in &mesh.chunks {
                let uniform = DrawUniform {
                    model: model(d, rel.origin, *chunk).to_cols_array_2d(),
                    light: [f32::from(d.block_light), f32::from(d.sky_light), 0.0, 0.0],
                    grass: rgb(d.grass),
                    foliage: rgb(d.foliage),
                };
                let bytes = bytemuck::bytes_of(&uniform);
                data[at..at + bytes.len()].copy_from_slice(bytes);
                at += DRAW_STRIDE as usize;
                self.frame.push((id, range.clone()));
            }
        }
        queue.write_buffer(&self.draws, 0, &data);
    }

    /// Records the prepared draws. Call in a pass after the opaque terrain,
    /// with its color and depth.
    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(view) = &self.view_bind else {
            return;
        };
        if self.frame.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, view, &[]);
        for (i, (id, range)) in self.frame.iter().enumerate() {
            let Some(mesh) = self.meshes.get(id) else {
                continue;
            };
            pass.set_bind_group(1, &self.draw_bind, &[(i as u64 * DRAW_STRIDE) as u32]);
            pass.set_vertex_buffer(0, mesh.quads.slice(..));
            pass.draw(0..4, range.clone());
        }
    }
}

fn draw_buffer(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    capacity: u32,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("grid draws"),
        size: u64::from(capacity) * DRAW_STRIDE,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("grid draws"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset: 0,
                size: std::num::NonZeroU64::new(std::mem::size_of::<DrawUniform>() as u64),
            }),
        }],
    });
    (buffer, bind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chunk_is_turned_about_the_grid_origin() {
        let draw = GridDraw {
            position: DVec3::new(1_000_003.0, 70.0, -5.0),
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            ..GridDraw::default()
        };
        let m = model(&draw, glam::IVec3::new(1_000_000, 64, 0), [1, 0, 0]);
        // Local (32, 0, 0) turns to (0, 0, -32) from the grid's origin.
        let p = m.transform_point3(Vec3::ZERO);
        assert!((p - Vec3::new(3.0, 6.0, -37.0)).length() < 1e-4, "{p}");
    }
}
