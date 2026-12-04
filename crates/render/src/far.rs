//! Far LOD drawing (T1-28, `docs/architecture/lod.md`): height-tile meshes
//! in a pass of their own, before the terrain, with their own projection
//! (out to the far view distance) and their own depth buffer. The terrain
//! pass then draws over the picture: full data is always nearer, so the
//! painter's order is right and the terrain keeps its depth precision.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use lod::{LodVertex, TileKey};
use wgpu::util::DeviceExt;

use crate::terrain::culling::Frustum;

/// Depth format of the far pass.
const FAR_DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FarUniform {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    // x fog start, y fog end (blocks)
    fog: [f32; 4],
    sky: [f32; 4],
}

const SHADER: &str = "
struct FarUniform {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    fog: vec4<f32>,
    sky: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: FarUniform;

struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec3<f32>,
    @location(1) world: vec3<f32>,
}

@vertex
fn vs(@location(0) pos: vec3<f32>, @location(1) color: vec4<f32>) -> Out {
    var o: Out;
    o.clip = u.view_proj * vec4<f32>(pos, 1.0);
    // The block colors are sRGB texels; the target is linear (sRGB view).
    o.color = pow(color.rgb, vec3<f32>(2.2));
    o.world = pos;
    return o;
}

fn shade(in: Out) -> vec4<f32> {
    let d = distance(in.world.xz, u.eye.xz);
    let f = clamp((d - u.fog.x) / max(u.fog.y - u.fog.x, 1.0), 0.0, 1.0);
    return vec4<f32>(mix(in.color, u.sky.rgb, f * f), 1.0);
}

@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    return shade(in);
}

// After a render graph (T1-31): only where the scene drew nothing.
@group(1) @binding(0) var scene_depth: texture_depth_2d;

@fragment
fn fs_behind(in: Out) -> @location(0) vec4<f32> {
    if textureLoad(scene_depth, vec2<i32>(in.clip.xy), 0) < 1.0 {
        discard;
    }
    return shade(in);
}
";

struct GpuTile {
    buffer: wgpu::Buffer,
    vertices: u32,
    min: Vec3,
    max: Vec3,
}

/// Draws far-LOD tiles.
pub struct LodRenderer {
    pipeline: wgpu::RenderPipeline,
    /// Draws only where a render graph's scene depth is empty (T1-31).
    behind: wgpu::RenderPipeline,
    behind_layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    depth: Option<(wgpu::TextureView, u32, u32)>,
    tiles: HashMap<TileKey, GpuTile>,
    visible: Vec<TileKey>,
}

impl LodRenderer {
    /// A renderer drawing into `color_format`.
    #[must_use]
    pub fn new(device: &wgpu::Device, color_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("far lod"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("far lod"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("far lod camera"),
            size: std::mem::size_of::<FarUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("far lod"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("far lod"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let behind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("far lod scene depth"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let behind_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("far lod behind"),
                bind_group_layouts: &[Some(&layout), Some(&behind_layout)],
                immediate_size: 0,
            });
        let make = |layout: &wgpu::PipelineLayout, fs: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("far lod"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<LodVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Unorm8x4],
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: FAR_DEPTH,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: color_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = make(&pipeline_layout, "fs");
        let behind = make(&behind_pipeline_layout, "fs_behind");
        Self {
            pipeline,
            behind,
            behind_layout,
            uniform,
            bind,
            depth: None,
            tiles: HashMap::new(),
            visible: Vec::new(),
        }
    }

    /// Uploads (or replaces) a tile's mesh.
    pub fn set_tile(&mut self, device: &wgpu::Device, key: TileKey, vertices: &[LodVertex]) {
        if vertices.is_empty() {
            self.tiles.remove(&key);
            return;
        }
        let (mut min, mut max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in vertices {
            let p = Vec3::from_array(v.pos);
            min = min.min(p);
            max = max.max(p);
        }
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("far lod tile"),
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        self.tiles.insert(
            key,
            GpuTile {
                buffer,
                vertices: vertices.len() as u32,
                min,
                max,
            },
        );
    }

    /// Drops a tile.
    pub fn remove_tile(&mut self, key: TileKey) {
        self.tiles.remove(&key);
    }

    /// Drops every tile (far view turned off, another dimension).
    pub fn clear(&mut self) {
        self.tiles.clear();
    }

    /// Tiles resident.
    #[must_use]
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// Camera, fog and culling for this frame: `view_proj` must reach the
    /// far view distance.
    pub fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        view_proj: Mat4,
        eye: Vec3,
        fog: (f32, f32),
        sky: [f32; 3],
    ) {
        let u = FarUniform {
            view_proj: view_proj.to_cols_array_2d(),
            eye: [eye.x, eye.y, eye.z, 0.0],
            fog: [fog.0, fog.1, 0.0, 0.0],
            sky: [sky[0], sky[1], sky[2], 1.0],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&u));
        let frustum = Frustum::from_view_proj(view_proj);
        self.visible.clear();
        for (k, t) in &self.tiles {
            if frustum.intersects(t.min, t.max) {
                self.visible.push(*k);
            }
        }
    }

    /// Records the far pass into `target` (`width`×`height`), clearing it
    /// to `clear` first: the terrain pass then loads this picture.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: (u32, u32),
        clear: wgpu::Color,
    ) {
        self.record(device, encoder, target, size, Some(clear), None);
    }

    /// Records the far pass over a finished picture (a shader pack's render
    /// graph, T1-31): tiles are drawn only where `scene_depth` (the same
    /// size as `target`) is still 1.0, so everything the scene drew stays.
    pub fn render_behind(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: (u32, u32),
        scene_depth: &wgpu::TextureView,
    ) {
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("far lod scene depth"),
            layout: &self.behind_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(scene_depth),
            }],
        });
        self.record(device, encoder, target, size, None, Some(&bind));
    }

    fn record(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        (width, height): (u32, u32),
        clear: Option<wgpu::Color>,
        behind: Option<&wgpu::BindGroup>,
    ) {
        if self
            .depth
            .as_ref()
            .is_none_or(|d| (d.1, d.2) != (width, height))
        {
            let view = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("far lod depth"),
                    size: wgpu::Extent3d {
                        width: width.max(1),
                        height: height.max(1),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: FAR_DEPTH,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            self.depth = Some((view, width, height));
        }
        let Some((depth, _, _)) = &self.depth else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("far lod"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: clear.map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        match behind {
            Some(b) => {
                pass.set_pipeline(&self.behind);
                pass.set_bind_group(1, b, &[]);
            }
            None => pass.set_pipeline(&self.pipeline),
        }
        pass.set_bind_group(0, &self.bind, &[]);
        for k in &self.visible {
            if let Some(t) = self.tiles.get(k) {
                pass.set_vertex_buffer(0, t.buffer.slice(..));
                pass.draw(0..t.vertices, 0..1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_far_shader_validates() {
        let module = naga::front::wgsl::parse_str(super::SHADER).expect("parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("valid");
    }
}
