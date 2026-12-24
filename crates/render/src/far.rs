//! Far LOD drawing (T1-28, `docs/architecture/lod.md`): height-tile meshes
//! in a pass of their own, before the terrain, with their own projection
//! (out to the far view distance, reversed depth for precision from 1 block
//! to 16 km) and their own depth buffer. The terrain pass then draws over
//! the picture. Tiles also lie under the full-data area (T1-32): a mask of
//! the columns whose real meshes are ready hides the LOD there, so a column
//! switches from LOD to terrain only when the terrain can be drawn.
//!
//! Squares of voxel LOD sections (T1-59) are drawn in the same pass, from
//! the same vertex arena. A square is handed over from the tiles as a
//! whole: a second mask, of squares, hides the tiles under a square that is
//! drawn from sections (one owner per area), and shows them again the
//! moment the square's sections are gone.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use lod::{FarKey, LodVertex, TileKey};

use crate::terrain::culling::Frustum;

/// Depth format of the far pass.
const FAR_DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Edge of the ready-columns mask, in columns (toroidal; it must exceed the
/// full-data area's width, at most 2 · 32 + 5).
pub const READY_MASK: usize = 128;

/// Edge of the mask of squares drawn from voxel sections (T1-59), in
/// squares of 256 blocks (toroidal: 64 squares is 16 km, more than the
/// rings reach).
pub const OWNED_MASK: usize = 64;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FarUniform {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    // x fog start, y fog end (blocks)
    fog: [f32; 4],
    sky: [f32; 4],
    // x, z: the mask's center column; w: 1 when the mask is in use
    ready: [i32; 4],
    // x, y: this pass's near and far planes; z, w: the terrain's (T1-39)
    planes: [f32; 4],
    // x, z: the center square of the mask of squares; w: 1 when it is in use
    owned: [i32; 4],
    // x: the number of materials when textures are drawn, else 0
    detail: [i32; 4],
}

const SHADER: &str = "
struct FarUniform {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    fog: vec4<f32>,
    sky: vec4<f32>,
    ready: vec4<i32>,
    planes: vec4<f32>,
    owned: vec4<i32>,
    detail: vec4<i32>,
}
@group(0) @binding(0) var<uniform> u: FarUniform;
// 1 where the column's real terrain is drawn (T1-32).
@group(0) @binding(1) var ready_mask: texture_2d<u32>;
// 1 where a square is drawn from voxel sections (T1-59).
@group(0) @binding(2) var owned_mask: texture_2d<u32>;
// Texture detail per material (T1-44): color over the mean, 1 at 128 / 255.
@group(0) @binding(3) var materials: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;

struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec3<f32>,
    @location(1) world: vec3<f32>,
    @location(2) @interpolate(flat) material: u32,
}

@vertex
fn vs(@location(0) pos: vec3<f32>, @location(1) color: vec4<f32>) -> Out {
    var o: Out;
    o.clip = u.view_proj * vec4<f32>(pos, 1.0);
    // The block colors are sRGB texels; the target is linear (sRGB view).
    o.color = pow(color.rgb, vec3<f32>(2.2));
    o.world = pos;
    o.material = u32(round(color.a * 255.0));
    return o;
}

// The face's texture over its mean color, one repeat per block; the mip
// follows the distance. The face's axis comes from the screen derivatives.
fn detail(in: Out) -> vec3<f32> {
    let dx = dpdx(in.world);
    let dy = dpdy(in.world);
    if in.material >= u32(u.detail.x) {
        return vec3<f32>(1.0);
    }
    let n = abs(cross(dx, dy));
    var uv = vec2<f32>(in.world.x, -in.world.y);
    var ux = vec2<f32>(dx.x, -dx.y);
    var uy = vec2<f32>(dy.x, -dy.y);
    if n.y >= max(n.x, n.z) {
        uv = in.world.xz;
        ux = dx.xz;
        uy = dy.xz;
    } else if n.x > n.z {
        uv = vec2<f32>(in.world.z, -in.world.y);
        ux = vec2<f32>(dx.z, -dx.y);
        uy = vec2<f32>(dy.z, -dy.y);
    }
    let t = textureSampleGrad(materials, material_sampler, uv, i32(in.material), ux, uy);
    return t.rgb * (255.0 / 128.0);
}

fn shade(in: Out) -> vec4<f32> {
    if u.ready.w != 0 {
        let c = vec2<i32>(floor(in.world.xz / 16.0));
        let off = c - u.ready.xy;
        // READY_MASK and half of it.
        if all(abs(off) < vec2<i32>(64)) {
            let n = 128;
            let t = ((c % n) + n) % n;
            if textureLoad(ready_mask, t, 0).r != 0u {
                discard;
            }
        }
    }
    let d = distance(in.world.xz, u.eye.xz);
    let f = clamp((d - u.fog.x) / max(u.fog.y - u.fog.x, 1.0), 0.0, 1.0);
    return vec4<f32>(mix(in.color * detail(in), u.sky.rgb, f * f), 1.0);
}

// Whether the point lies in a square that is drawn from voxel sections:
// the height tiles are hidden there (T1-59).
fn under_sections(p: vec2<f32>) -> bool {
    if u.owned.w == 0 {
        return false;
    }
    let s = vec2<i32>(floor(p / 256.0));
    let off = s - u.owned.xy;
    // OWNED_MASK and half of it.
    if !all(abs(off) < vec2<i32>(32)) {
        return false;
    }
    let n = 64;
    let t = ((s % n) + n) % n;
    return textureLoad(owned_mask, t, 0).r != 0u;
}

@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    return shade(in);
}

// Height tiles: not under a square drawn from sections.
@fragment
fn fs_tile(in: Out) -> @location(0) vec4<f32> {
    if under_sections(in.world.xz) {
        discard;
    }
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

@fragment
fn fs_behind_tile(in: Out) -> @location(0) vec4<f32> {
    if textureLoad(scene_depth, vec2<i32>(in.clip.xy), 0) < 1.0 {
        discard;
    }
    if under_sections(in.world.xz) {
        discard;
    }
    return shade(in);
}

// The depth hand-over (T1-39): a full-screen triangle that writes this
// pass's depth, converted to the terrain's projection, into the terrain's
// depth buffer, so ready terrain behind nearer LOD fails its depth test.
@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_handover(@builtin(position) p: vec4<f32>) -> @builtin(frag_depth) f32 {
    let z = textureLoad(scene_depth, vec2<i32>(p.xy), 0);
    // lod_view_distance and terrain_depth in far.rs.
    let n = u.planes.x;
    let f = u.planes.y;
    let d = n * f / (clamp(z, 0.0, 1.0) * (f - n) + n);
    let tn = u.planes.z;
    let tf = u.planes.w;
    return clamp(tf * (d - tn) / ((tf - tn) * d), 0.0, 1.0);
}
";

/// Vertices per arena block: 2²¹ × 16 bytes = 32 MiB per vertex buffer
/// (T1-60). A far view of 256 chunks is ≈ 2.5 M vertices of tiles and as
/// many of voxel sections (lod.md), so three or four blocks; a single tile
/// or square is far smaller than a block (a square is ≈ 0.1 M at level 1).
const BLOCK_VERTICES: u32 = 1 << 21;

struct GpuMesh {
    range: crate::arena::Range,
    min: Vec3,
    max: Vec3,
}

fn material_texture(device: &wgpu::Device, size: u32, layers: u32, mips: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("far lod materials"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: layers,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// Bind group 0: the camera, the two masks and the materials.
fn material_bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    [mask, owned]: [&wgpu::TextureView; 2],
    materials: &wgpu::Texture,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    let materials = materials.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("far lod"),
        layout,
        entries: &[
            entry(0, uniform.as_entire_binding()),
            entry(1, wgpu::BindingResource::TextureView(mask)),
            entry(2, wgpu::BindingResource::TextureView(owned)),
            entry(3, wgpu::BindingResource::TextureView(&materials)),
            entry(4, wgpu::BindingResource::Sampler(sampler)),
        ],
    })
}

/// Appends the meshes to draw: those in the frustum, and of the tiles only
/// the `selected` ones when there is a selection (T1-61). The selected
/// tiles are looked up one by one, so their cost follows the selection, not
/// the resident count.
fn cull(
    meshes: &HashMap<FarKey, GpuMesh>,
    selected: Option<&[TileKey]>,
    frustum: &Frustum,
    visible: &mut Vec<(bool, crate::arena::Range)>,
) {
    let mut see = |tile: bool, m: &GpuMesh| {
        if frustum.intersects(m.min, m.max) {
            visible.push((tile, m.range));
        }
    };
    match selected {
        Some(selected) => {
            for key in selected {
                if let Some(m) = meshes.get(&FarKey::Tile(*key)) {
                    see(true, m);
                }
            }
            for (key, m) in meshes {
                if !matches!(key, FarKey::Tile(_)) {
                    see(false, m);
                }
            }
        }
        None => {
            for (key, m) in meshes {
                see(matches!(key, FarKey::Tile(_)), m);
            }
        }
    }
}

/// Draws the far LOD: height tiles and squares of voxel sections.
pub struct LodRenderer {
    /// Squares of voxel sections (T1-59).
    pipeline: wgpu::RenderPipeline,
    /// Height tiles, hidden under the squares drawn from sections.
    tiles: wgpu::RenderPipeline,
    /// The same two, drawn only where a render graph's scene depth is
    /// empty (T1-31).
    behind: wgpu::RenderPipeline,
    behind_tiles: wgpu::RenderPipeline,
    behind_layout: wgpu::BindGroupLayout,
    /// Writes this pass's depth into the terrain's (T1-39).
    handover: wgpu::RenderPipeline,
    /// This pass's depth as a texture, for the hand-over.
    depth_bind: Option<wgpu::BindGroup>,
    /// Near and far planes of this pass and of the terrain.
    planes: [f32; 4],
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    depth: Option<(wgpu::TextureView, u32, u32)>,
    mask: wgpu::Texture,
    mask_bytes: Vec<u8>,
    ready: [i32; 4],
    /// The mask of squares drawn from voxel sections (T1-59).
    owned: wgpu::Texture,
    owned_bytes: Vec<u8>,
    owned_center: [i32; 4],
    meshes: HashMap<FarKey, GpuMesh>,
    /// Ranges of the far meshes in a few large vertex buffers (T1-60).
    arena: crate::arena::Arena,
    /// One vertex buffer per arena block.
    blocks: Vec<wgpu::Buffer>,
    /// Visible meshes (whether a tile, and the range), squares first, then
    /// by block and offset.
    visible: Vec<(bool, crate::arena::Range)>,
    /// The height tiles to draw (T1-61): `None` draws every resident one.
    selected: Option<Vec<TileKey>>,
    /// Bind group 0 again when the materials change.
    bind_layout: wgpu::BindGroupLayout,
    mask_view: wgpu::TextureView,
    owned_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    /// Materials uploaded (T1-44), and whether they are drawn.
    material_count: u32,
    textured: bool,
    /// Meshes that did not fit in a block (never expected; counted).
    pub rejected: u64,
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
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("far lod camera"),
            size: std::mem::size_of::<FarUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mask = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("far lod ready mask"),
            size: wgpu::Extent3d {
                width: READY_MASK as u32,
                height: READY_MASK as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mask_view = mask.create_view(&Default::default());
        let owned = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("far lod sections mask"),
            size: wgpu::Extent3d {
                width: OWNED_MASK as u32,
                height: OWNED_MASK as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let owned_view = owned.create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("far lod materials"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        // Nothing is sampled until materials are set.
        let blank = material_texture(device, 1, 1, 1);
        let bind = material_bind(
            device,
            &layout,
            &uniform,
            [&mask_view, &owned_view],
            &blank,
            &sampler,
        );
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
                    // Reversed depth: 1 at the near plane, 0 far away.
                    depth_compare: Some(wgpu::CompareFunction::Greater),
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
        let tiles = make(&pipeline_layout, "fs_tile");
        let behind = make(&behind_pipeline_layout, "fs_behind");
        let behind_tiles = make(&behind_pipeline_layout, "fs_behind_tile");
        let handover = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("far lod depth hand-over"),
            layout: Some(&behind_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_full"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: crate::terrain::renderer::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_handover"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            tiles,
            behind,
            behind_tiles,
            handover,
            depth_bind: None,
            planes: [1.0, 2.0, 0.1, 1.0],
            behind_layout,
            uniform,
            bind,
            depth: None,
            mask,
            mask_bytes: vec![0; READY_MASK * READY_MASK],
            ready: [0; 4],
            owned,
            owned_bytes: vec![0; OWNED_MASK * OWNED_MASK],
            owned_center: [0; 4],
            meshes: HashMap::new(),
            arena: crate::arena::Arena::new(BLOCK_VERTICES),
            blocks: Vec::new(),
            visible: Vec::new(),
            selected: None,
            bind_layout: layout,
            mask_view,
            owned_view,
            sampler,
            material_count: 0,
            textured: false,
            rejected: 0,
        }
    }

    /// The texture detail of the faces (T1-44): `layers` square layers of
    /// edge `size`, `levels[mip]` holding every layer (RGBA8, color over the
    /// mean with 1 at 128). A mesh vertex's alpha byte names its layer; 255
    /// is none. No layers: everything is flat.
    pub fn set_materials(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: u32,
        layers: u32,
        levels: &[Vec<u8>],
    ) {
        let fits = size.is_power_of_two()
            && (1..=255).contains(&layers)
            && !levels.is_empty()
            && levels.len() <= size.ilog2() as usize + 1
            && levels.iter().enumerate().all(|(mip, l)| {
                let edge = (size >> mip) as usize;
                l.len() == edge * edge * 4 * layers as usize
            });
        if !fits {
            self.material_count = 0;
            return;
        }
        let texture = material_texture(device, size, layers, levels.len() as u32);
        for (mip, data) in levels.iter().enumerate() {
            let edge = size >> mip;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: mip as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(edge * 4),
                    rows_per_image: Some(edge),
                },
                wgpu::Extent3d {
                    width: edge,
                    height: edge,
                    depth_or_array_layers: layers,
                },
            );
        }
        self.bind = material_bind(
            device,
            &self.bind_layout,
            &self.uniform,
            [&self.mask_view, &self.owned_view],
            &texture,
            &self.sampler,
        );
        self.material_count = layers;
    }

    /// Draws the materials' texture detail; off (the default) draws each
    /// face in its flat color. Takes effect at the next [`Self::prepare`].
    pub fn set_textured(&mut self, on: bool) {
        self.textured = on;
    }

    /// Uploads (or replaces) a far mesh, a tile's or a square of voxel
    /// sections, into a free range of the arena, adding a vertex buffer
    /// when the arena grows.
    pub fn set_mesh(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: FarKey,
        vertices: &[LodVertex],
    ) {
        self.remove(key);
        if vertices.is_empty() {
            return;
        }
        let Some(range) = u32::try_from(vertices.len())
            .ok()
            .and_then(|n| self.arena.alloc(n))
        else {
            self.rejected += 1;
            return;
        };
        while self.blocks.len() < self.arena.blocks() as usize {
            self.blocks
                .push(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("far lod arena block"),
                    size: u64::from(BLOCK_VERTICES) * std::mem::size_of::<LodVertex>() as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
        }
        let Some(buffer) = self.blocks.get(range.block as usize) else {
            return;
        };
        queue.write_buffer(
            buffer,
            u64::from(range.offset) * std::mem::size_of::<LodVertex>() as u64,
            bytemuck::cast_slice(vertices),
        );
        let (mut min, mut max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in vertices {
            let p = Vec3::from_array(v.pos);
            min = min.min(p);
            max = max.max(p);
        }
        self.meshes.insert(key, GpuMesh { range, min, max });
    }

    /// A height tile's mesh.
    pub fn set_tile(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: TileKey,
        vertices: &[LodVertex],
    ) {
        self.set_mesh(device, queue, FarKey::Tile(key), vertices);
    }

    /// Drops a far mesh.
    pub fn remove(&mut self, key: FarKey) {
        if let Some(t) = self.meshes.remove(&key) {
            self.arena.free(t.range);
        }
    }

    /// Drops a height tile.
    pub fn remove_tile(&mut self, key: TileKey) {
        self.remove(FarKey::Tile(key));
    }

    /// Drops every far mesh (far view turned off, another dimension). The
    /// squares' mask goes blank with them: the tiles show everywhere.
    pub fn clear(&mut self) {
        self.meshes.clear();
        self.arena.reset();
        self.owned_center = [0; 4];
    }

    /// The far meshes' vertex arena (debug screen).
    #[must_use]
    pub fn arena_stats(&self) -> crate::arena::ArenaStats {
        self.arena.stats()
    }

    /// Height tiles resident.
    #[must_use]
    pub fn tile_count(&self) -> usize {
        self.count_kind(true)
    }

    /// Squares of voxel sections resident (T1-59).
    #[must_use]
    pub fn square_count(&self) -> usize {
        self.count_kind(false)
    }

    fn count_kind(&self, tile: bool) -> usize {
        self.meshes
            .keys()
            .filter(|k| matches!(k, FarKey::Tile(_)) == tile)
            .count()
    }

    /// The squares drawn from voxel sections (T1-59), in squares of 256
    /// blocks around `center` (the one the player is in; squares farther
    /// than half the mask are ignored): the height tiles are hidden under
    /// them. `None` shows the tiles everywhere.
    pub fn set_owned(
        &mut self,
        queue: &wgpu::Queue,
        center: Option<(i32, i32)>,
        squares: impl IntoIterator<Item = (i32, i32)>,
    ) {
        let Some(center) = center else {
            self.owned_center = [0; 4];
            return;
        };
        owned_mask_bytes(center, squares, &mut self.owned_bytes);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.owned,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &self.owned_bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(OWNED_MASK as u32),
                rows_per_image: Some(OWNED_MASK as u32),
            },
            wgpu::Extent3d {
                width: OWNED_MASK as u32,
                height: OWNED_MASK as u32,
                depth_or_array_layers: 1,
            },
        );
        self.owned_center = [center.0, center.1, 0, 1];
    }

    /// The columns whose real terrain is drawn, around `center` (column
    /// coordinates; those farther than half the mask are ignored): the LOD
    /// is hidden there. `None` shows the LOD everywhere.
    pub fn set_ready(
        &mut self,
        queue: &wgpu::Queue,
        center: Option<(i32, i32)>,
        ready: impl IntoIterator<Item = (i32, i32)>,
    ) {
        let Some((cx, cz)) = center else {
            self.ready = [0; 4];
            return;
        };
        let (n, half) = (READY_MASK as i32, READY_MASK as i32 / 2);
        self.mask_bytes.fill(0);
        for (x, z) in ready {
            if (x - cx).abs() < half && (z - cz).abs() < half {
                let i = z.rem_euclid(n) as usize * READY_MASK + x.rem_euclid(n) as usize;
                self.mask_bytes[i] = 1;
            }
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.mask,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &self.mask_bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(READY_MASK as u32),
                rows_per_image: Some(READY_MASK as u32),
            },
            wgpu::Extent3d {
                width: READY_MASK as u32,
                height: READY_MASK as u32,
                depth_or_array_layers: 1,
            },
        );
        self.ready = [cx, cz, 0, 1];
    }

    /// The near and far planes of this pass's projection and of the
    /// terrain's, for the depth hand-over (T1-39); call before
    /// [`Self::prepare`].
    pub fn set_planes(&mut self, lod: (f32, f32), terrain: (f32, f32)) {
        self.planes = [lod.0, lod.1, terrain.0, terrain.1];
    }

    /// Writes the depth of the last [`Self::render`] into the terrain's
    /// depth buffer `terrain_depth` (cleared to 1.0 first, same size), in
    /// the terrain's projection: the terrain pass then loads it, so ready
    /// terrain behind nearer LOD is hidden (T1-39).
    pub fn write_terrain_depth(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        terrain_depth: &wgpu::TextureView,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("far lod depth hand-over"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: terrain_depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        let Some(depth) = &self.depth_bind else {
            return;
        };
        pass.set_pipeline(&self.handover);
        pass.set_bind_group(0, &self.bind, &[]);
        pass.set_bind_group(1, depth, &[]);
        pass.draw(0..3, 0..1);
    }

    /// The height tiles to draw, as `lod::traversal::select` chose them
    /// (T1-61): other resident tiles stay uploaded and are not drawn, and
    /// squares of voxel sections are drawn as before. `None` draws every
    /// resident tile.
    pub fn set_selected(&mut self, keys: Option<&[TileKey]>) {
        match keys {
            Some(keys) => {
                let list = self.selected.get_or_insert_default();
                list.clear();
                list.extend_from_slice(keys);
            }
            None => self.selected = None,
        }
    }

    /// Camera, fog and culling for this frame: `view_proj` must reach the
    /// far view distance, with reversed depth (near plane at 1, see
    /// [`crate::terrain::camera::perspective`] with near and far swapped).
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
            ready: self.ready,
            planes: self.planes,
            owned: self.owned_center,
            detail: [
                if self.textured {
                    self.material_count as i32
                } else {
                    0
                },
                0,
                0,
                0,
            ],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&u));
        let frustum = Frustum::from_view_proj(view_proj);
        self.visible.clear();
        cull(
            &self.meshes,
            self.selected.as_deref(),
            &frustum,
            &mut self.visible,
        );
        // Squares first, then tiles; within each, every block is bound
        // once and its ranges are drawn in order.
        self.visible
            .sort_unstable_by_key(|v| (v.0, v.1.block, v.1.offset));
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
    /// graph, T1-31): far meshes are drawn only where `scene_depth` (the
    /// same size as `target`) is still 1.0, so everything the scene drew
    /// stays.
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
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            self.depth_bind = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("far lod depth"),
                layout: &self.behind_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            }));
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
                    load: wgpu::LoadOp::Clear(0.0),
                    // Kept for the depth hand-over (T1-39).
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        if let Some(b) = behind {
            pass.set_bind_group(1, b, &[]);
        }
        pass.set_bind_group(0, &self.bind, &[]);
        let (squares, tiles) = match behind {
            Some(_) => (&self.behind, &self.behind_tiles),
            None => (&self.pipeline, &self.tiles),
        };
        // (Whether a tile, block): the pipeline changes with the kind, the
        // vertex buffer with the block.
        let mut bound: Option<(bool, u32)> = None;
        for &(tile, r) in &self.visible {
            if bound != Some((tile, r.block)) {
                let Some(b) = self.blocks.get(r.block as usize) else {
                    continue;
                };
                pass.set_pipeline(if tile { tiles } else { squares });
                pass.set_vertex_buffer(0, b.slice(..));
                bound = Some((tile, r.block));
            }
            pass.draw(r.offset..r.offset + r.len, 0..1);
        }
    }
}

/// Fills `out` (`OWNED_MASK`² bytes, rows of squares along x) with the mask
/// of [`LodRenderer::set_owned`]: 1 in each square, 0 elsewhere.
fn owned_mask_bytes(
    center: (i32, i32),
    squares: impl IntoIterator<Item = (i32, i32)>,
    out: &mut [u8],
) {
    let (n, half) = (OWNED_MASK as i32, OWNED_MASK as i32 / 2);
    out.fill(0);
    for (x, z) in squares {
        // A farther square would wrap onto a nearer one.
        if (x - center.0).abs() < half && (z - center.1).abs() < half {
            let i = z.rem_euclid(n) as usize * OWNED_MASK + x.rem_euclid(n) as usize;
            out[i] = 1;
        }
    }
}

/// The view distance (along the view axis) of a far-pass depth value: the
/// far pass uses reversed depth from `near` (1.0) to `far` (0.0), see
/// [`LodRenderer::prepare`]. A cleared texel (0.0) is at `far`. Reference for
/// the depth hand-over to the terrain pass (T1-39).
#[must_use]
pub fn lod_view_distance(depth: f32, near: f32, far: f32) -> f32 {
    near * far / (depth.clamp(0.0, 1.0) * (far - near) + near)
}

/// The terrain pass's depth (standard 0..1, [`crate::terrain::camera::perspective`])
/// at view distance `d`, clamped to 0..1: beyond the terrain's far plane it
/// is 1.0, the cleared value, so terrain is never hidden by far LOD that lies
/// beyond the terrain's reach anyway (T1-39).
#[must_use]
pub fn terrain_depth(d: f32, near: f32, far: f32) -> f32 {
    (far * (d - near) / ((far - near) * d)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use glam::Vec3;
    use lod::{FarKey, SquareKey, TileKey};

    use super::{GpuMesh, cull, lod_view_distance, terrain_depth};
    use crate::terrain::camera::perspective;
    use crate::terrain::culling::Frustum;

    #[test]
    fn a_selection_limits_the_tiles_and_leaves_the_squares() {
        let mut arena = crate::arena::Arena::new(1024);
        let mut meshes = HashMap::new();
        let tile = |x| TileKey { level: 1, x, z: 0 };
        let square = FarKey::Section(SquareKey {
            level: 1,
            x: 0,
            z: 0,
        });
        for key in [FarKey::Tile(tile(0)), FarKey::Tile(tile(1)), square] {
            let range = arena.alloc(6).expect("room");
            // All in front of the camera.
            let (min, max) = (Vec3::new(-1.0, -1.0, -20.0), Vec3::new(1.0, 1.0, -10.0));
            meshes.insert(key, GpuMesh { range, min, max });
        }
        let frustum = Frustum::from_view_proj(perspective(1.2, 1.0, 100.0, 1.0));
        let count = |selected: Option<&[TileKey]>| {
            let mut visible = Vec::new();
            cull(&meshes, selected, &frustum, &mut visible);
            let tiles = visible.iter().filter(|v| v.0).count();
            (tiles, visible.len() - tiles)
        };
        assert_eq!(count(None), (2, 1));
        // A tile that is not resident is skipped.
        assert_eq!(count(Some(&[tile(1), tile(7)])), (1, 1));
        assert_eq!(count(Some(&[])), (0, 1));
    }

    /// Depth of a point `d` blocks ahead through a projection matrix.
    fn project(m: glam::Mat4, d: f32) -> f32 {
        let c = m * glam::Vec4::new(0.0, 0.0, -d, 1.0);
        c.z / c.w
    }

    #[test]
    fn depth_hand_over_matches_the_projections() {
        let (fov, aspect) = (70f32.to_radians(), 16.0 / 9.0);
        let lod = perspective(fov, aspect, 4096.0, 1.0); // reversed
        let terrain = perspective(fov, aspect, 0.05, 512.0);
        for d in [1.0f32, 3.5, 40.0, 300.0, 511.0] {
            let back = lod_view_distance(project(lod, d), 1.0, 4096.0);
            assert!((back - d).abs() / d < 1e-3, "{d} -> {back}");
            let want = project(terrain, d);
            let got = terrain_depth(back, 0.05, 512.0);
            assert!((got - want).abs() < 1e-4, "{d}: {got} vs {want}");
        }
        // Cleared far depth and anything past the terrain's reach: 1.0.
        assert_eq!(
            terrain_depth(lod_view_distance(0.0, 1.0, 4096.0), 0.05, 512.0),
            1.0
        );
        assert_eq!(terrain_depth(2000.0, 0.05, 512.0), 1.0);
    }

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

    #[test]
    fn the_shader_uses_the_mask_sizes() {
        let shader = super::SHADER;
        for n in [super::READY_MASK, super::OWNED_MASK] {
            assert!(shader.contains(&format!("let n = {n};")));
            assert!(shader.contains(&format!("vec2<i32>({})", n / 2)));
        }
        // Squares of 256 blocks, as in lod::SQUARE_BLOCKS.
        assert!(shader.contains(&format!("floor(p / {}.0)", lod::SQUARE_BLOCKS)));
    }

    /// The mask of squares (T1-59): rows of squares along x, counted from
    /// the corner of the world, as the shader looks them up.
    #[test]
    fn the_squares_mask_is_toroidal_around_the_player() {
        let n = super::OWNED_MASK;
        let mut out = vec![u8::MAX; n * n];
        super::owned_mask_bytes((0, 0), [(1, 2), (-1, -1), (40, 0)], &mut out);
        assert_eq!(out[2 * n + 1], 1);
        assert_eq!(out[(n - 1) * n + (n - 1)], 1);
        // Farther than half the mask: left out, not wrapped onto (−24, 0).
        assert_eq!(out[40], 0);
        assert_eq!(out.iter().filter(|&&b| b == 1).count(), 2);
        assert!(out.iter().all(|&b| b <= 1));

        super::owned_mask_bytes((-3, 5), [(-3, 5), (5, -3)], &mut out);
        assert_eq!(out[5 * n + (n - 3)], 1);
        assert_eq!(out[(n - 3) * n + 5], 1);
        assert_eq!(out.iter().filter(|&&b| b == 1).count(), 2);
    }
}
