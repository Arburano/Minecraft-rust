//! T1-21: the render reference scene and golden-image tests
//! (`docs/process/testing-and-benchmarks.md`, "Render reference scene").
//!
//! A fixed scene is built in code (no world file, no Mojang assets, fallback
//! textures only), lit and meshed by the real `light` and `mesh` code, and
//! rendered offscreen from fixed cameras on every terrain path (B, Bi, C)
//! and with the example shader pack. Each image is compared with a golden
//! PNG in `tests/golden/` with a per-pixel tolerance and a maximum share of
//! differing pixels; on failure the actual image and a diff image are written
//! to `target/render-diffs/` (uploaded by CI).
//!
//! Refresh the golden images on purpose only:
//! `UPDATE_GOLDEN=1 cargo test -p render --test reference_scene`.
//!
//! Needs a GPU adapter; software Vulkan (lavapipe) is enough and is what the
//! golden images come from. Without an adapter the test skips, unless
//! `REQUIRE_GPU=1` (set in CI) makes that a failure.
//!
//! On a hardware GPU (the owner's laptop) rasterization may differ slightly
//! from software Vulkan, so mismatches are reported and their images written,
//! but fail the test only with `REFERENCE_STRICT=1`. `REFERENCE_OUT=<dir>`
//! writes every rendered image there (for comparing GPUs by eye).
//! `WGPU_BACKEND` and `ADAPTER_NAME` pick the backend and adapter.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use assets::{FALLBACK_KEYS, fallback_key, fallback_set};
use glam::{IVec3, Mat4, Vec3};
use light::{WorldLight, light_column, props_from_registry};
use mesh::batch::{RenderBatch, slot};
use mesh::{MeshChunkBuilder, PackedBatch, SectionNeighborhood};
use render::entities::{BoxCamera, BoxInstance, BoxRenderer};
use render::graph::exec::{FrameParams, GraphPack, GraphRenderer};
use render::graph::{
    BUILTIN_DEFAULT, GraphLimits, GraphManifest, PackSetting, PackSettings, SUPPORTED_STAGES, Stage,
};
use render::ssao::{SsaoQuality, SsaoView};
use render::terrain::camera::{look_to, perspective};
use render::terrain::post::PostPass;
use render::terrain::renderer::{
    CameraParams, DEPTH_FORMAT, RelativeView, TerrainPath, TerrainRenderer, TerrainTextures,
};
use world::coords::{BlockPos, MeshChunkPos, SectionPos};
use world::{
    BlockStateId, Column, ColumnPos, Registry, RenderLayer, Section, WorldBounds, WorldMap,
};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const SKY: [f32; 3] = [0.55, 0.72, 0.95];

/// A channel differing by more than this makes a pixel "different".
const CHANNEL_TOLERANCE: u8 = 8;
/// At most this share of pixels may differ.
const MAX_DIFFERENT: f64 = 0.005;

// ---------------------------------------------------------------- the scene

/// The registry: the shared blocks plus the advanced overworld's (spruce,
/// birch, snow), so the material stand shows every fallback texture.
fn registry() -> Arc<Registry> {
    let (mods, _) = world::modset::source_tree();
    let set =
        world::ModSet::resolve("reference", &["core", "overworld_plus"], &mods).expect("mods");
    Arc::new(
        set.registry_builder()
            .expect("blocks")
            .build()
            .expect("registry"),
    )
}

/// The scene inside x, z in -32..32 (two mesh chunks, one render batch
/// border and one mesh chunk border at x = 0 and z = 0):
///
/// - a grass floor at y = 63 over stone;
/// - a material stand: one block of every kind on a row at z = -20;
/// - a "white furnace": a closed snow room lit by a grid of glowstone in its
///   ceiling (an even light: any seam or tint inside is a bug);
/// - a light-level ramp: a closed corridor with glowstone at one end, so the
///   floor shows levels 15 → 0;
/// - a sky-light shaft: a closed box with a 1×1 hole in its roof;
/// - (the white furnace, shaft box and checker are cut by the x = 0 / z = 0
///   and x = 32 borders of mesh chunks and render batches)
/// - a water pool, 6 deep;
/// - a checker of planks and cobblestone across the x = 0 / z = 0 borders.
fn build_scene(reg: &Arc<Registry>) -> WorldMap {
    let bounds = WorldBounds::default();
    let mut map = WorldMap::new(Arc::clone(reg), bounds);
    for x in -3..=3 {
        for z in -3..=3 {
            map.insert_column(Column::new(ColumnPos { x, z }, bounds))
                .expect("column");
        }
    }
    let id = |n: &str| reg.state_id(n).unwrap_or_else(|| panic!("{n}"));
    let mut set = |x: i32, y: i32, z: i32, b: BlockStateId| {
        map.set_block(BlockPos::new(x, y, z), b).expect("set");
    };
    let (stone, grass, snow, glow) = (
        id("core:stone"),
        id("core:grass_block"),
        id("overworld_plus:snow_block"),
        id("core:glowstone"),
    );
    let air = BlockStateId::AIR;
    // Floor over the whole loaded area (so light and meshes see neighbors).
    for x in -48..48 {
        for z in -48..48 {
            for y in 56..63 {
                set(x, y, z, stone);
            }
            set(x, 63, z, grass);
        }
    }
    // Material stand: every block except air and the engine's `missing`.
    let mut x = -28;
    for i in 2..reg.len() as u16 {
        let b = BlockStateId(i);
        let name = reg.name(b).unwrap_or("");
        if name.contains('[') {
            continue; // one state per block
        }
        set(x, 64, -20, stone);
        set(x, 65, -20, b);
        x += 3;
    }
    // White furnace: snow box x 4..=14, z -12..=-2, y 63..=72.
    for x in 4..=14 {
        for z in -12..=-2 {
            for y in 63..=72 {
                let wall = x == 4 || x == 14 || z == -12 || z == -2 || y == 63 || y == 72;
                set(x, y, z, if wall { snow } else { air });
            }
        }
    }
    for x in (6..=12).step_by(3) {
        for z in (-10..=-4).step_by(3) {
            set(x, 72, z, glow);
        }
    }
    // Light ramp: corridor x -28..=-11, interior z 8..=10, y 64..=65.
    for x in -28..=-11 {
        for z in 7..=11 {
            for y in 64..=66 {
                let wall = x == -28 || x == -11 || z == 7 || z == 11 || y == 66;
                set(x, y, z, if wall { stone } else { air });
            }
        }
    }
    set(-27, 64, 9, glow);
    // Sky shaft: box x 14..=30, z 6..=22, roof at y = 70 with a 1×1 hole
    // above (22, 14): a spot of sky light 15 fading to the dark corners.
    for x in 14..=30 {
        for z in 6..=22 {
            for y in 64..=70 {
                let wall = x == 14 || x == 30 || z == 6 || z == 22 || y == 70;
                set(x, y, z, if wall { stone } else { air });
            }
        }
    }
    set(22, 70, 14, air);
    // Water pool x -10..=-2, z 20..=28, y 57..=63.
    let water = id("core:water");
    for x in -10..=-2 {
        for z in 20..=28 {
            for y in 57..=63 {
                set(x, y, z, water);
            }
            set(x, 56, z, stone);
        }
    }
    // A checker across the batch and chunk borders at x = 0 and z = 0.
    let (planks, cobble) = (id("core:oak_planks"), id("core:cobblestone"));
    for x in -3i32..3 {
        for z in -3..3 {
            let b = if (x + z).rem_euclid(2) == 0 {
                planks
            } else {
                cobble
            };
            set(x, 64, z, b);
            if x == -1 || x == 0 {
                set(x, 65, z, b);
            }
        }
    }
    map
}

/// Fixed cameras: name, eye, look direction.
fn cameras() -> Vec<(&'static str, Vec3, Vec3)> {
    vec![
        (
            "overview",
            Vec3::new(-30.0, 96.0, 34.0),
            Vec3::new(1.0, -0.8, -1.0),
        ),
        (
            "material_stand",
            Vec3::new(0.0, 70.0, -8.0),
            Vec3::new(0.0, -0.25, -1.0),
        ),
        (
            "white_furnace",
            Vec3::new(5.5, 66.5, -3.5),
            Vec3::new(1.0, 0.1, -0.8),
        ),
        (
            "light_ramp",
            Vec3::new(-12.5, 65.6, 9.5),
            Vec3::new(-1.0, -0.15, 0.0),
        ),
        (
            "sky_shaft",
            Vec3::new(15.5, 68.5, 7.5),
            Vec3::new(1.0, -0.55, 1.0),
        ),
        (
            "chunk_border",
            Vec3::new(6.0, 70.0, 6.0),
            Vec3::new(-1.0, -1.0, -1.0),
        ),
        (
            "underwater",
            Vec3::new(-3.0, 60.0, 21.0),
            Vec3::new(-1.0, -0.05, 1.0),
        ),
    ]
}

/// Light and meshes of the scene, ready for any renderer.
struct Prepared {
    batches: Vec<(IVec3, PackedBatch)>,
    lights: Vec<(IVec3, light::SectionLight)>,
    layer_table: Vec<u32>,
    texture_size: u32,
    texture_layers: usize,
    texture_levels: Vec<Vec<u8>>,
}

fn prepare_scene() -> Prepared {
    let reg = registry();
    let map = build_scene(&reg);
    let props = props_from_registry(&reg);
    let mut lights = WorldLight::new();
    for x in -2..=2 {
        for z in -2..=2 {
            light_column(&map, &mut lights, ColumnPos { x, z }, &props).expect("light");
        }
    }
    let bounds = map.bounds();
    let mut light_out = Vec::new();
    for x in -2..=2 {
        for z in -2..=2 {
            for i in 0..bounds.section_count as i32 {
                let sp = SectionPos {
                    x,
                    y: bounds.min_section_y + i,
                    z,
                };
                if let Some(l) = lights.get(sp) {
                    light_out.push((IVec3::new(sp.x, sp.y, sp.z), l.clone()));
                }
            }
        }
    }
    // Mesh chunks x, z in -1..=0 (blocks -32..32), y 1..=2 (blocks 32..96).
    let mut batches: HashMap<IVec3, RenderBatch> = HashMap::new();
    for mx in -1..=0 {
        for mz in -1..=0 {
            for my in 1..=2 {
                let m = MeshChunkPos {
                    x: mx,
                    y: my,
                    z: mz,
                };
                let n = SectionNeighborhood::from_fn(m, |sp| {
                    map.column(ColumnPos { x: sp.x, z: sp.z })
                        .and_then(|c| c.section(sp.y))
                        .cloned()
                        .unwrap_or_else(Section::new)
                });
                let mut quads = MeshChunkBuilder::new().build(&n, |b| reg.props(b).transparent);
                // Water is blended in the translucent pass, as in the game (T1-41).
                quads.split_translucent(|b| reg.props(b).render_layer == RenderLayer::Translucent);
                let p = IVec3::new(mx, my, mz);
                let bpos = p.div_euclid(IVec3::splat(2));
                let l = (p - bpos * 2).as_uvec3();
                batches
                    .entry(bpos)
                    .or_default()
                    .set_chunk(slot(l.x as usize, l.y as usize, l.z as usize), &quads);
            }
        }
    }
    let mut packed_batches: Vec<(IVec3, PackedBatch)> = batches
        .into_iter()
        .map(|(pos, b)| {
            let mut packed = PackedBatch::default();
            b.pack_into(&mut packed);
            (pos, packed)
        })
        .collect();
    packed_batches.sort_by_key(|(p, _)| (p.x, p.y, p.z));
    // Textures: one fallback layer per block, the same on every face.
    let names: Vec<&str> = (0..reg.len() as u16)
        .map(|i| {
            let name = reg.name(BlockStateId(i)).unwrap_or("missing");
            let key = fallback_key(name.split('[').next().unwrap_or(name));
            if FALLBACK_KEYS.contains(&key) {
                key
            } else {
                "missing"
            }
        })
        .collect();
    let mut keys = names.clone();
    keys.sort_unstable();
    keys.dedup();
    let tex = fallback_set(keys.iter().copied()).expect("textures");
    let array = &tex.arrays()[0];
    let layer_table = names
        .iter()
        .flat_map(|k| [u32::from(tex.location(k).map_or(0, |l| l.layer)); 6])
        .collect();
    Prepared {
        batches: packed_batches,
        lights: light_out,
        layer_table,
        texture_size: array.size(),
        texture_layers: array.layers(),
        texture_levels: array.levels().to_vec(),
    }
}

// ---------------------------------------------------------------- rendering

/// The adapter: `ADAPTER_NAME` (part of the name) or the default one.
fn device() -> Option<(wgpu::Device, wgpu::Queue, String)> {
    let desc = wgpu::InstanceDescriptor::new_without_display_handle().with_env();
    let backends = desc.backends;
    let instance = wgpu::Instance::new(desc);
    let adapter = match std::env::var("ADAPTER_NAME").ok().map(|n| n.to_lowercase()) {
        Some(name) => pollster::block_on(instance.enumerate_adapters(backends))
            .into_iter()
            .find(|a| a.get_info().name.to_lowercase().contains(&name))?,
        None => {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .ok()?
        }
    };
    let name = format!(
        "{} ({:?})",
        adapter.get_info().name,
        adapter.get_info().backend
    );
    SOFTWARE.with(|s| {
        s.set(matches!(
            adapter.get_info().device_type,
            wgpu::DeviceType::Cpu
        ))
    });
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("reference scene"),
        // Timestamps when the adapter has them (stage timing test).
        required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .ok()?;
    Some((device, queue, name))
}

thread_local! {
    /// Whether the adapter of this test is a software one (golden authority).
    static SOFTWARE: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Whether a mismatch fails the test: always on software Vulkan, on hardware
/// only with `REFERENCE_STRICT=1`.
fn strict() -> bool {
    SOFTWARE.with(std::cell::Cell::get) || std::env::var_os("REFERENCE_STRICT").is_some()
}

/// Sorts a comparison result into failures (strict) or printed warnings.
fn record(result: Result<Diff, String>, failures: &mut Vec<String>) -> Option<Diff> {
    match result {
        Ok(d) => Some(d),
        Err(e) if strict() => {
            failures.push(e);
            None
        }
        Err(e) => {
            println!("warning (hardware GPU, not strict): {e}");
            None
        }
    }
}

/// A shader pack: terrain hooks, post code and option defaults.
struct Pack {
    shade: String,
    post: String,
    options: [f32; 8],
}

fn warm_glow() -> Pack {
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/shaderpacks/warm-glow");
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).expect("pack file");
    let manifest: toml::Table = read("shaderpack.toml").parse().expect("manifest");
    let mut options = [0f32; 8];
    if let Some(list) = manifest.get("option").and_then(|o| o.as_array()) {
        for (i, o) in list.iter().take(8).enumerate() {
            options[i] = o
                .get("default")
                .and_then(toml::Value::as_float)
                .unwrap_or(0.0) as f32;
        }
    }
    Pack {
        shade: read("shade.wgsl"),
        post: read("post.wgsl"),
        options,
    }
}

struct Target {
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    scene_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    readback: wgpu::Buffer,
}

fn target(device: &wgpu::Device) -> Target {
    let extent = wgpu::Extent3d {
        width: WIDTH,
        height: HEIGHT,
        depth_or_array_layers: 1,
    };
    let tex = |label, format, usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let color = tex(
        "color",
        FORMAT,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let scene = tex(
        "scene",
        FORMAT,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    let depth = tex(
        "depth",
        DEPTH_FORMAT,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    Target {
        color_view: color.create_view(&Default::default()),
        scene_view: scene.create_view(&Default::default()),
        depth_view: depth.create_view(&Default::default()),
        color,
        readback: device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: u64::from(WIDTH * HEIGHT * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        }),
    }
}

fn renderer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    path: TerrainPath,
    scene: &Prepared,
) -> TerrainRenderer {
    let mut r = TerrainRenderer::new(
        device,
        queue,
        path,
        FORMAT,
        &TerrainTextures {
            size: scene.texture_size,
            layers: scene.texture_layers as u32,
            levels: &scene.texture_levels,
        },
        &scene.layer_table,
        8 << 20,
    );
    for (pos, packed) in &scene.batches {
        r.upload_batch(queue, *pos, packed).expect("upload");
    }
    for (sp, l) in &scene.lights {
        r.set_section_light(queue, *sp, l).expect("light");
    }
    r
}

/// Renders one camera; returns RGB8 pixels, top row first.
fn shoot(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    r: &mut TerrainRenderer,
    post: Option<&PostPass>,
    t: &Target,
    eye: Vec3,
    dir: Vec3,
) -> Vec<u8> {
    let view_proj: Mat4 = projection() * look_to(eye, dir.normalize(), Vec3::Y);
    shoot_camera(
        device,
        queue,
        r,
        post,
        t,
        &CameraParams {
            relative: None,
            view_proj,
            position: eye,
            daylight: 1.0,
            fog: (160.0, 240.0),
            sky: SKY,
        },
    )
}

fn projection() -> Mat4 {
    perspective(
        70f32.to_radians(),
        WIDTH as f32 / HEIGHT as f32,
        0.05,
        256.0,
    )
}

/// Renders `camera`; returns RGB8 pixels, top row first.
fn shoot_camera(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    r: &mut TerrainRenderer,
    post: Option<&PostPass>,
    t: &Target,
    camera: &CameraParams,
) -> Vec<u8> {
    r.prepare(queue, camera, None);
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("terrain"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: if post.is_some() {
                    &t.scene_view
                } else {
                    &t.color_view
                },
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: f64::from(SKY[0]),
                        g: f64::from(SKY[1]),
                        b: f64::from(SKY[2]),
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &t.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        r.render(&mut pass);
        r.render_translucent(&mut pass);
    }
    if let Some(p) = post {
        p.render(
            device,
            &mut enc,
            &t.scene_view,
            &t.depth_view,
            &t.color_view,
        );
    }
    enc.copy_texture_to_buffer(
        t.color.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &t.readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(WIDTH * 4),
                rows_per_image: Some(HEIGHT),
            },
        },
        wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    t.readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(120)),
        })
        .expect("poll");
    let rgba = t
        .readback
        .slice(..)
        .get_mapped_range()
        .expect("mapped")
        .to_vec();
    t.readback.unmap();
    rgba.chunks_exact(4)
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect()
}

// ---------------------------------------------------------------- golden images

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn diff_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/render-diffs")
}

fn write_png(path: &Path, rgb: &[u8]) {
    let file = std::fs::File::create(path).expect("create png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .expect("png header")
        .write_image_data(rgb)
        .expect("png data");
}

fn read_png(path: &Path) -> Option<Vec<u8>> {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    (info.width == WIDTH && info.height == HEIGHT && info.color_type == png::ColorType::Rgb)
        .then(|| buf[..info.buffer_size()].to_vec())
}

/// How two images differ.
#[derive(Debug)]
struct Diff {
    different: usize,
    max_channel: u8,
}

impl Diff {
    fn share(&self) -> f64 {
        self.different as f64 / f64::from(WIDTH * HEIGHT)
    }

    fn passes(&self) -> bool {
        self.share() <= MAX_DIFFERENT
    }
}

fn compare(a: &[u8], b: &[u8]) -> (Diff, Vec<u8>) {
    let mut d = Diff {
        different: 0,
        max_channel: 0,
    };
    let mut image = Vec::with_capacity(a.len());
    for (pa, pb) in a.chunks_exact(3).zip(b.chunks_exact(3)) {
        let m = (0..3).map(|i| pa[i].abs_diff(pb[i])).max().unwrap_or(0);
        d.max_channel = d.max_channel.max(m);
        if m > CHANNEL_TOLERANCE {
            d.different += 1;
            image.extend_from_slice(&[255, 0, 255]);
        } else {
            // The golden image, dimmed, as the background of the diff.
            image.extend(pb.iter().map(|v| v / 3));
        }
    }
    (d, image)
}

/// Compares with the golden image `name` (or writes it with UPDATE_GOLDEN);
/// `label` names the artifacts. Returns the difference, or an error message
/// with the artifact paths.
fn check(name: &str, label: &str, rgb: &[u8]) -> Result<Diff, String> {
    let golden = golden_dir().join(format!("{name}.png"));
    if let Some(dir) = std::env::var_os("REFERENCE_OUT") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("REFERENCE_OUT");
        write_png(&dir.join(format!("{label}.png")), rgb);
    }
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        write_png(&golden, rgb);
        return Ok(Diff {
            different: 0,
            max_channel: 0,
        });
    }
    let Some(expected) = read_png(&golden) else {
        return Err(format!(
            "{name}: no golden image {} (create it on purpose with UPDATE_GOLDEN=1)",
            golden.display()
        ));
    };
    let (d, diff) = compare(rgb, &expected);
    if d.passes() {
        return Ok(d);
    }
    let dir = diff_dir();
    std::fs::create_dir_all(&dir).expect("diff dir");
    let (actual, diff_path) = (
        dir.join(format!("{label}-actual.png")),
        dir.join(format!("{label}-diff.png")),
    );
    write_png(&actual, rgb);
    write_png(&diff_path, &diff);
    Err(format!(
        "{label}: {:.2}% of pixels differ by more than {CHANNEL_TOLERANCE} (max channel difference {}; allowed {:.2}%). \
         Actual: {}, diff (magenta = different): {}",
        d.share() * 100.0,
        d.max_channel,
        MAX_DIFFERENT * 100.0,
        actual.display(),
        diff_path.display()
    ))
}

// ---------------------------------------------------------------- tests

/// Serializes the GPU tests of this file. On the CI image's software Vulkan
/// (Mesa 26.2 lavapipe) the test binary crashed with SIGSEGV, intermittently
/// and before any test finished, while up to four tests created instances
/// and devices on parallel threads; it did not reproduce on Mesa 25.2. The
/// guard is held for the whole test and is the first binding, so the device
/// drops before the next test starts.
static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

type Gpu = (
    std::sync::MutexGuard<'static, ()>,
    wgpu::Device,
    wgpu::Queue,
    String,
);

fn gpu_or_skip() -> Option<Gpu> {
    let guard = GPU
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match device() {
        Some((device, queue, name)) => Some((guard, device, queue, name)),
        None if std::env::var_os("REQUIRE_GPU").is_some() => {
            panic!("REQUIRE_GPU is set but no GPU adapter was found (install software Vulkan)")
        }
        None => {
            eprintln!("skipped: no GPU adapter");
            None
        }
    }
}

#[test]
fn reference_scene_matches_golden_images_on_every_path() {
    let Some((_gpu, device, queue, adapter)) = gpu_or_skip() else {
        return;
    };
    println!("adapter: {adapter}");
    let scene = prepare_scene();
    let t = target(&device);
    let mut failures = Vec::new();
    for path in [
        TerrainPath::PullingIndexed,
        TerrainPath::Pulling,
        TerrainPath::Instanced,
    ] {
        let mut r = renderer(&device, &queue, path, &scene);
        for (name, eye, dir) in cameras() {
            let rgb = shoot(&device, &queue, &mut r, None, &t, eye, dir);
            // One golden image per camera (written from Bi): every path
            // must match it.
            if path != TerrainPath::PullingIndexed && std::env::var_os("UPDATE_GOLDEN").is_some() {
                continue;
            }
            if let Some(d) = record(
                check(name, &format!("{name}-{path:?}"), &rgb),
                &mut failures,
            ) {
                println!(
                    "{path:?} {name}: {:.3}% pixels differ, max channel difference {}",
                    d.share() * 100.0,
                    d.max_channel
                );
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn shader_pack_has_its_own_golden_images() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let pack = warm_glow();
    let t = target(&device);
    let mut r = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    r.set_shader_pack(&device, Some(&pack.shade))
        .expect("pack terrain hooks");
    r.set_pack_params(&queue, &pack.options, 0.0);
    let post = PostPass::new(&device, FORMAT, &pack.post).expect("pack post");
    post.set_params(&queue, &pack.options, 0.0);
    let mut failures = Vec::new();
    for (name, eye, dir) in cameras() {
        let rgb = shoot(&device, &queue, &mut r, Some(&post), &t, eye, dir);
        let golden = format!("warm-glow-{name}");
        record(check(&golden, &golden, &rgb), &mut failures);
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// Camera-relative drawing (T4-07): the scene moved 10⁶ blocks along x and
/// z draws as at the origin. Drawn from the world origin in `f32` instead,
/// the same scene there is visibly wrong.
#[test]
fn the_scene_far_from_the_origin_draws_as_at_the_origin() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    // 10⁶ blocks = 15 625 batches of 64 = 62 500 sections of 16.
    const FAR: i32 = 1_000_000;
    let scene = prepare_scene();
    let mut far = prepare_scene();
    for (p, _) in &mut far.batches {
        *p += IVec3::new(FAR / 64, 0, FAR / 64);
    }
    for (p, _) in &mut far.lights {
        *p += IVec3::new(FAR / 16, 0, FAR / 16);
    }
    let t = target(&device);
    let mut near_r = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    let mut far_r = renderer(&device, &queue, TerrainPath::PullingIndexed, &far);
    let offset = glam::DVec3::new(f64::from(FAR), 0.0, f64::from(FAR));
    let camera = |eye: glam::DVec3, dir: Vec3, relative: bool| {
        let dir = dir.normalize();
        CameraParams {
            relative: relative.then(|| RelativeView::new(projection(), eye, dir)),
            view_proj: projection() * look_to(eye.as_vec3(), dir, Vec3::Y),
            position: eye.as_vec3(),
            daylight: 1.0,
            fog: (160.0, 240.0),
            sky: SKY,
        }
    };
    let mut failures = Vec::new();
    let mut worse = 0;
    for (name, eye, dir) in cameras() {
        let eye = eye.as_dvec3();
        let near = shoot_camera(
            &device,
            &queue,
            &mut near_r,
            None,
            &t,
            &camera(eye, dir, true),
        );
        let at_far = shoot_camera(
            &device,
            &queue,
            &mut far_r,
            None,
            &t,
            &camera(eye + offset, dir, true),
        );
        let absolute = shoot_camera(
            &device,
            &queue,
            &mut far_r,
            None,
            &t,
            &camera(eye + offset, dir, false),
        );
        let (d, _) = compare(&at_far, &near);
        let (a, _) = compare(&absolute, &near);
        println!(
            "{name}: relative at 10^6 differs in {:.2}% of the pixels, absolute f32 in {:.2}%",
            d.share() * 100.0,
            a.share() * 100.0
        );
        if !d.passes() {
            failures.push(format!("{name}: {:.2}% different", d.share() * 100.0));
        }
        if a.share() > d.share() {
            worse += 1;
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    assert!(
        worse > cameras().len() / 2,
        "absolute f32 drawing at 10^6 should be visibly worse ({worse} cameras)"
    );
}

/// Smooth light and ambient occlusion (T1-36) have their own golden images,
/// and change the picture: corners and light edges differ from the flat
/// light of the default golden images on every camera with geometry.
#[test]
fn smooth_light_has_its_own_golden_images() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let mut r = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    let mut failures = Vec::new();
    let mut changed = 0;
    for (name, eye, dir) in cameras() {
        r.set_smooth_light(false);
        r.set_ambient_occlusion(false);
        let flat = shoot(&device, &queue, &mut r, None, &t, eye, dir);
        r.set_smooth_light(true);
        r.set_ambient_occlusion(true);
        let smooth = shoot(&device, &queue, &mut r, None, &t, eye, dir);
        let (d, _) = compare(&flat, &smooth);
        println!(
            "{name}: smooth light changes {:.1}% of the pixels",
            d.share() * 100.0
        );
        if d.share() > 0.01 {
            changed += 1;
        }
        let golden = format!("smooth-{name}");
        record(check(&golden, &golden, &smooth), &mut failures);
    }
    assert!(
        changed >= cameras().len() - 1,
        "smooth light changed only {changed} cameras"
    );
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// The comparison is not blind: a one-line change of the surface shading
/// (through a shader pack, the same code path as the terrain shader) makes
/// the white furnace fail with a readable message and artifacts.
#[test]
fn a_one_line_shading_change_fails_the_comparison() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        return;
    }
    let scene = prepare_scene();
    let t = target(&device);
    let mut r = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    // The built-in surface shading (hooks::DEFAULT_SURFACE), 30% darker.
    r.set_shader_pack(
        &device,
        Some(
            "fn pack_surface(s: Surface) -> vec3<f32> {
    let brightness = pack_light_curve(max(s.block_light, s.sky_light * s.daylight));
    let n = s.normal;
    let shade = select(select(0.8, 0.6, n.x != 0.0), select(0.5, 1.0, n.y > 0.0), n.y != 0.0);
    return s.albedo.rgb * brightness * shade * 0.7;
}
",
        ),
    )
    .expect("pack");
    let (name, eye, dir) = cameras()
        .into_iter()
        .find(|c| c.0 == "white_furnace")
        .expect("camera");
    let rgb = shoot(&device, &queue, &mut r, None, &t, eye, dir);
    let err = check(name, "self-test-darker", &rgb).expect_err("a darker shading must not pass");
    println!("{err}");
    assert!(err.contains("of pixels differ") && err.contains("diff (magenta = different)"));
}

// ---------------------------------------------------------------- render graph (T1-22)

const GRAPH_LIMITS: GraphLimits = GraphLimits {
    width: WIDTH,
    height: HEIGHT,
    max_target_bytes: 64 << 20,
    max_color_attachments: 8,
    supported: &SUPPORTED_STAGES,
};

/// The fixed sun of the reference scene (late morning).
const SUN: Vec3 = Vec3::new(0.45, 0.8, 0.35);

fn camera_params(eye: Vec3, dir: Vec3) -> CameraParams {
    CameraParams {
        relative: None,
        view_proj: perspective(
            70f32.to_radians(),
            WIDTH as f32 / HEIGHT as f32,
            0.05,
            256.0,
        ) * look_to(eye, dir.normalize(), Vec3::Y),
        position: eye,
        daylight: 1.0,
        fog: (160.0, 240.0),
        sky: SKY,
    }
}

/// Reads a pack folder from `docs/examples/shaderpacks/`.
fn example_pack(name: &str) -> (GraphPack, [f32; 32]) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/examples/shaderpacks")
        .join(name);
    let manifest = GraphManifest::from_toml(
        &std::fs::read_to_string(dir.join("shaderpack.toml")).expect("manifest"),
    )
    .expect("manifest parses");
    let mut files = std::collections::BTreeMap::new();
    for p in &manifest.passes {
        files.insert(
            p.file.clone(),
            std::fs::read_to_string(dir.join(&p.file)).expect("pass file"),
        );
    }
    let mut options = [0f32; 32];
    for (i, o) in manifest.options.iter().enumerate() {
        options[i] = o.default;
    }
    (GraphPack { manifest, files }, options)
}

fn inline_pack(manifest: &str, files: &[(&str, &str)]) -> GraphPack {
    GraphPack {
        manifest: GraphManifest::from_toml(manifest).expect("manifest"),
        files: files
            .iter()
            .map(|(n, c)| ((*n).to_owned(), (*c).to_owned()))
            .collect(),
    }
}

/// Renders one camera through a graph; returns RGB8, top row first.
fn shoot_graph(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    terrain: &mut TerrainRenderer,
    graph: &mut GraphRenderer,
    t: &Target,
    camera: (Vec3, Vec3),
    options: [f32; 32],
) -> Vec<u8> {
    shoot_graph_with(device, queue, terrain, graph, t, camera, options, None)
}

/// [`shoot_graph`] with entity boxes.
#[allow(clippy::too_many_arguments)]
fn shoot_graph_with(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    terrain: &mut TerrainRenderer,
    graph: &mut GraphRenderer,
    t: &Target,
    (eye, dir): (Vec3, Vec3),
    options: [f32; 32],
    boxes: Option<&BoxRenderer>,
) -> Vec<u8> {
    let camera = camera_params(eye, dir);
    terrain.prepare(queue, &camera, None);
    let mut enc = device.create_command_encoder(&Default::default());
    graph.render_with_entities(
        device,
        queue,
        &mut enc,
        terrain,
        &FrameParams {
            camera,
            time: 0.0,
            sun: SUN,
            options,
        },
        boxes,
        &t.color_view,
    );
    enc.copy_texture_to_buffer(
        t.color.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &t.readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(WIDTH * 4),
                rows_per_image: Some(HEIGHT),
            },
        },
        wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    t.readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(120)),
        })
        .expect("poll");
    let rgba = t
        .readback
        .slice(..)
        .get_mapped_range()
        .expect("mapped")
        .to_vec();
    t.readback.unmap();
    rgba.chunks_exact(4)
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect()
}

/// Acceptance (T1-22): the built-in Default graph (the built-in opaque pass
/// into a 16-bit float colortex0, then the built-in final pass) reproduces
/// the forward look of the golden images on every path.
#[test]
fn built_in_default_graph_matches_the_forward_golden_images() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        return; // the forward test writes these images
    }
    let scene = prepare_scene();
    let t = target(&device);
    let pack = inline_pack(BUILTIN_DEFAULT, &[]);
    let mut failures = Vec::new();
    for path in [
        TerrainPath::PullingIndexed,
        TerrainPath::Pulling,
        TerrainPath::Instanced,
    ] {
        let mut terrain = renderer(&device, &queue, path, &scene);
        let mut graph = GraphRenderer::new(
            &device,
            &mut terrain,
            &pack,
            FORMAT,
            (WIDTH, HEIGHT),
            &GRAPH_LIMITS,
        )
        .expect("built-in graph");
        assert_eq!(graph.graph().slots.len(), 1);
        for (name, eye, dir) in cameras() {
            let rgb = shoot_graph(
                &device,
                &queue,
                &mut terrain,
                &mut graph,
                &t,
                (eye, dir),
                [0.0; 32],
            );
            if let Some(d) = record(
                check(name, &format!("{name}-{path:?}-graph"), &rgb),
                &mut failures,
            ) {
                println!(
                    "graph {path:?} {name}: {:.3}% pixels differ, max channel difference {}",
                    d.share() * 100.0,
                    d.max_channel
                );
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// The example version 2 pack (`docs/examples/shaderpacks/sunlit-deferred`)
/// has its own golden images, and renders the same on every path.
#[test]
fn version_2_pack_has_its_own_golden_images() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let (pack, options) = example_pack("sunlit-deferred");
    let mut failures = Vec::new();
    for path in [
        TerrainPath::PullingIndexed,
        TerrainPath::Pulling,
        TerrainPath::Instanced,
    ] {
        if path != TerrainPath::PullingIndexed && std::env::var_os("UPDATE_GOLDEN").is_some() {
            continue;
        }
        let mut terrain = renderer(&device, &queue, path, &scene);
        let mut graph = GraphRenderer::new(
            &device,
            &mut terrain,
            &pack,
            FORMAT,
            (WIDTH, HEIGHT),
            &GRAPH_LIMITS,
        )
        .unwrap_or_else(|e| panic!("{path:?}: {e}"));
        for (name, eye, dir) in cameras() {
            let rgb = shoot_graph(
                &device,
                &queue,
                &mut terrain,
                &mut graph,
                &t,
                (eye, dir),
                options,
            );
            let golden = format!("sunlit-deferred-{name}");
            record(
                check(&golden, &format!("{golden}-{path:?}"), &rgb),
                &mut failures,
            );
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// The vertex hook moves geometry: lifting everything by half a block
/// changes the picture, and the culling margin follows `max_displacement`.
#[test]
fn the_vertex_hook_displaces_geometry() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let manifest = "hook_version = 2\nmax_displacement = 0.5\n[targets]\ncolortex0 = { format = \"rgba16f\" }\n[[pass]]\nstage = \"gbuffer_opaque\"\nfile = \"g.wgsl\"\nbuckets = [\"voxel_quads\"]\nwrites = [\"colortex0\"]\n";
    let flat = "fn pack_fragment(f: PackFragment) -> PackTargets { var t: PackTargets; t.colortex0 = vec4<f32>(pack_surface(Surface(f.albedo, f.normal, f.world, f.block_light, f.sky_light, f.daylight)), 1.0); return t; }";
    let lifted = format!(
        "{flat}\nfn pack_vertex(v: PackVertex) -> PackVaryings {{ var o: PackVaryings; o.world = v.world + vec3<f32>(0.0, 0.5, 0.0); return o; }}"
    );
    let (name, eye, dir) = cameras()
        .into_iter()
        .find(|c| c.0 == "chunk_border")
        .expect("camera");
    let mut shots = Vec::new();
    for code in [flat.to_owned(), lifted] {
        let mut terrain = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
        let pack = inline_pack(manifest, &[("g.wgsl", &code)]);
        let mut graph = GraphRenderer::new(
            &device,
            &mut terrain,
            &pack,
            FORMAT,
            (WIDTH, HEIGHT),
            &GRAPH_LIMITS,
        )
        .expect("graph");
        assert_eq!(graph.max_displacement(), 0.5);
        shots.push(shoot_graph(
            &device,
            &queue,
            &mut terrain,
            &mut graph,
            &t,
            (eye, dir),
            [0.0; 32],
        ));
    }
    let (d, _) = compare(&shots[0], &shots[1]);
    println!(
        "{name}: lifting by half a block changes {:.1}% of pixels",
        d.share() * 100.0
    );
    assert!(d.share() > 0.05, "the vertex hook had no visible effect");
}

/// A broken graph or shader is refused with a message naming the pass, so
/// the client can fall back to the built-in look.
#[test]
fn errors_name_the_pass_and_nothing_is_built() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let mut terrain = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    let manifest = "hook_version = 2\n[targets]\ncolortex0 = { format = \"rgba16f\" }\n[[pass]]\nstage = \"composite\"\nfile = \"c.wgsl\"\nreads = [\"colortex0\"]\nwrites = [\"colortex0\"]\n";
    let broken = inline_pack(
        manifest,
        &[(
            "c.wgsl",
            "fn pack_fullscreen(uv: vec2<f32>) -> PackTargets { return 1.0; }",
        )],
    );
    let e = GraphRenderer::new(
        &device,
        &mut terrain,
        &broken,
        FORMAT,
        (WIDTH, HEIGHT),
        &GRAPH_LIMITS,
    )
    .err()
    .expect("broken shader");
    assert_eq!(e.pass.as_deref(), Some("composite/c.wgsl"), "{e}");
    let missing = inline_pack(manifest, &[]);
    let e = GraphRenderer::new(
        &device,
        &mut terrain,
        &missing,
        FORMAT,
        (WIDTH, HEIGHT),
        &GRAPH_LIMITS,
    )
    .err()
    .expect("missing file");
    assert!(
        e.to_string().contains("composite/c.wgsl") && e.to_string().contains("no file"),
        "{e}"
    );
}

/// T1-22 part 2: the example pack with sun shadows and TAA
/// (`docs/examples/shaderpacks/sunlit-shadows`). Each camera gets a fresh
/// graph and 4 frames, so the TAA history has settled the same way on every
/// run; the last frame is compared with its golden image.
#[test]
fn shadows_and_taa_pack_has_its_own_golden_images() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let (pack, options) = example_pack("sunlit-shadows");
    let mut failures = Vec::new();
    for path in [
        TerrainPath::PullingIndexed,
        TerrainPath::Pulling,
        TerrainPath::Instanced,
    ] {
        if path != TerrainPath::PullingIndexed && std::env::var_os("UPDATE_GOLDEN").is_some() {
            continue;
        }
        let mut terrain = renderer(&device, &queue, path, &scene);
        for (name, eye, dir) in cameras() {
            let mut graph = GraphRenderer::new(
                &device,
                &mut terrain,
                &pack,
                FORMAT,
                (WIDTH, HEIGHT),
                &GRAPH_LIMITS,
            )
            .unwrap_or_else(|e| panic!("{path:?}: {e}"));
            let mut rgb = Vec::new();
            for _ in 0..4 {
                rgb = shoot_graph(
                    &device,
                    &queue,
                    &mut terrain,
                    &mut graph,
                    &t,
                    (eye, dir),
                    options,
                );
            }
            let golden = format!("sunlit-shadows-{name}");
            record(
                check(&golden, &format!("{golden}-{path:?}"), &rgb),
                &mut failures,
            );
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// T1-22 part 2b: entity boxes are drawn through graphs, both by the
/// built-in Default graph and by a pack's G-buffer pass, where they go
/// through the pack's vertex and fragment hooks.
#[test]
fn entity_boxes_are_drawn_through_graphs() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let (_, eye, dir) = cameras()
        .into_iter()
        .find(|c| c.0 == "chunk_border")
        .expect("camera");
    // A red box in front of the camera, above the checker.
    let mut boxes = BoxRenderer::new(&device, FORMAT);
    let camera = camera_params(eye, dir);
    boxes.prepare(
        &queue,
        &BoxCamera {
            view_proj: camera.view_proj,
            eye,
            fog: camera.fog,
            sky: SKY,
        },
        &[BoxInstance {
            min: [1.5, 66.5, 1.5],
            size: [1.0, 1.0, 1.0],
            color: [1.0, 0.0, 0.0, 1.0],
        }],
    );
    let red_pixels = |img: &[u8]| {
        img.chunks_exact(3)
            .filter(|p| p[0] > 90 && p[1] < 20 && p[2] < 20)
            .count()
    };
    // The pack writes the albedo as it is, and lifts the entities (their
    // layer is 0xffffffff) out of view when option 0 says so.
    let manifest = "hook_version = 2\nmax_displacement = 4.0\n[targets]\ncolortex0 = { format = \"rgba16f\" }\n[[pass]]\nstage = \"gbuffer_opaque\"\nfile = \"g.wgsl\"\nbuckets = [\"voxel_quads\"]\nwrites = [\"colortex0\"]\n";
    let code = "
fn pack_vertex(v: PackVertex) -> PackVaryings {
    var o: PackVaryings;
    o.world = v.world;
    if (v.layer == 0xffffffffu) {
        o.world.y += pack_option(0u);
    }
    return o;
}
fn pack_fragment(f: PackFragment) -> PackTargets {
    var t: PackTargets;
    t.colortex0 = vec4<f32>(f.albedo.rgb, 1.0);
    return t;
}
";
    let builtin = GraphPack {
        manifest: GraphManifest::from_toml(BUILTIN_DEFAULT).expect("manifest"),
        files: Default::default(),
    };
    let custom = inline_pack(manifest, &[("g.wgsl", code)]);
    for path in [
        TerrainPath::PullingIndexed,
        TerrainPath::Pulling,
        TerrainPath::Instanced,
    ] {
        let mut terrain = renderer(&device, &queue, path, &scene);
        for (pack, name) in [(&builtin, "built-in"), (&custom, "pack")] {
            let mut graph = GraphRenderer::new(
                &device,
                &mut terrain,
                pack,
                FORMAT,
                (WIDTH, HEIGHT),
                &GRAPH_LIMITS,
            )
            .unwrap_or_else(|e| panic!("{path:?} {name}: {e}"));
            let mut shoot = |terrain: &mut TerrainRenderer, boxes| {
                shoot_graph_with(
                    &device,
                    &queue,
                    terrain,
                    &mut graph,
                    &t,
                    (eye, dir),
                    [0.0; 32],
                    boxes,
                )
            };
            let without = shoot(&mut terrain, None);
            let with = shoot(&mut terrain, Some(&boxes));
            assert_eq!(red_pixels(&without), 0, "{path:?} {name}");
            let red = red_pixels(&with);
            println!("{path:?} {name}: the box covers {red} pixels");
            assert!(red > 100, "{path:?} {name}: {red}");
            // Nothing but the box changes the picture.
            let changed = with
                .chunks_exact(3)
                .zip(without.chunks_exact(3))
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(changed, red, "{path:?} {name}");
            if name == "pack" {
                // The pack's vertex hook moves entities.
                terrain.set_pack_params_v2(&queue, &std::array::from_fn(|_| 4.0), 0.0);
                let lifted = shoot(&mut terrain, Some(&boxes));
                terrain.set_pack_params_v2(&queue, &[0.0; 32], 0.0);
                assert_ne!(lifted, with, "{path:?}");
                assert!(red_pixels(&lifted) < red, "{path:?}");
            }
        }
    }
}

/// The `block_id` of every state of the scene's registry for a pack's
/// `block_ids`.
fn scene_block_ids(entries: &[String]) -> Vec<u32> {
    let reg = registry();
    let states = (0..reg.len() as u16).map(|i| {
        let id = BlockStateId(i);
        (reg.name(id).unwrap_or(""), reg.tags(id))
    });
    render::graph::pack_block_ids(entries, states)
}

/// T1-22 part 2b: the example pack `breeze` (waving leaves through
/// `block_ids`, tinted water through `gbuffer_translucent`, shadows, TAA)
/// has golden images, the same on every path; without the leaves' block ids
/// the picture of the material stand differs (only the leaves move).
#[test]
fn breeze_pack_has_golden_images_and_only_named_blocks_wave() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let (pack, options) = example_pack("breeze");
    let ids = scene_block_ids(&pack.manifest.block_ids);
    assert!(ids.contains(&1), "the scene has leaves");
    let mut failures = Vec::new();
    for path in [
        TerrainPath::PullingIndexed,
        TerrainPath::Pulling,
        TerrainPath::Instanced,
    ] {
        if path != TerrainPath::PullingIndexed && std::env::var_os("UPDATE_GOLDEN").is_some() {
            continue;
        }
        let mut terrain = renderer(&device, &queue, path, &scene);
        terrain.set_pack_block_ids(&queue, &ids);
        terrain.set_pack_params_v2(&queue, &options, 0.0);
        for (name, eye, dir) in cameras()
            .into_iter()
            .filter(|c| ["overview", "material_stand", "underwater"].contains(&c.0))
        {
            let shoot = |terrain: &mut TerrainRenderer| {
                let mut graph = GraphRenderer::new(
                    &device,
                    terrain,
                    &pack,
                    FORMAT,
                    (WIDTH, HEIGHT),
                    &GRAPH_LIMITS,
                )
                .unwrap_or_else(|e| panic!("{path:?}: {e}"));
                let mut rgb = Vec::new();
                for _ in 0..4 {
                    rgb = shoot_graph(
                        &device,
                        &queue,
                        terrain,
                        &mut graph,
                        &t,
                        (eye, dir),
                        options,
                    );
                }
                rgb
            };
            let rgb = shoot(&mut terrain);
            let golden = format!("breeze-{name}");
            record(
                check(&golden, &format!("{golden}-{path:?}"), &rgb),
                &mut failures,
            );
            if name == "material_stand" && path == TerrainPath::PullingIndexed {
                terrain.set_pack_block_ids(&queue, &[]);
                let still = shoot(&mut terrain);
                terrain.set_pack_block_ids(&queue, &ids);
                let changed = rgb
                    .chunks_exact(3)
                    .zip(still.chunks_exact(3))
                    .filter(|(a, b)| a != b)
                    .count();
                println!(
                    "leaves waving changes {changed} of {} pixels",
                    rgb.len() / 3
                );
                // Three leaf blocks in view: some pixels, not most.
                assert!(changed > 0 && changed < rgb.len() / 3 / 4, "{changed}");
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// The cascades are drawn and the shadows darken part of the picture:
/// the same pack with `pack_shadow` replaced by full light differs.
#[test]
fn shadows_darken_the_scene() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let (pack, options) = example_pack("sunlit-shadows");
    let mut unlit = pack.clone();
    let lighting = unlit.files.get_mut("lighting.wgsl").expect("lighting");
    *lighting = lighting.replace("pack_shadow(world, nl.xyz)", "1.0");
    let mut terrain = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    let (name, eye, dir) = cameras()
        .into_iter()
        .find(|c| c.0 == "overview")
        .expect("overview camera");
    let shoot = |p: &GraphPack, terrain: &mut TerrainRenderer| {
        let mut graph =
            GraphRenderer::new(&device, terrain, p, FORMAT, (WIDTH, HEIGHT), &GRAPH_LIMITS)
                .expect("graph");
        shoot_graph(
            &device,
            &queue,
            terrain,
            &mut graph,
            &t,
            (eye, dir),
            options,
        )
    };
    let with = shoot(&pack, &mut terrain);
    assert!(
        terrain.shadow_quads(0) > 0,
        "the first cascade draws casters"
    );
    let without = shoot(&unlit, &mut terrain);
    let (mut darker, mut lighter) = (0, 0);
    for (a, b) in with.chunks_exact(3).zip(without.chunks_exact(3)) {
        let (sa, sb): (u32, u32) = (
            a.iter().map(|&v| u32::from(v)).sum(),
            b.iter().map(|&v| u32::from(v)).sum(),
        );
        darker += usize::from(sa + 6 < sb);
        lighter += usize::from(sa > sb + 6);
    }
    let n = with.len() / 3;
    println!("{name}: {darker} of {n} pixels in shadow, {lighter} lighter");
    // Measured on software Vulkan: about 1.1% of this small picture.
    assert!(
        darker * 200 > n,
        "shadows darken more than 0.5% of the picture: {darker} of {n}"
    );
    assert_eq!(lighter, 0, "shadows never brighten");
}

/// The engine settings of ADR-0021 on the example pack, with golden images:
/// shadows off draws no casters and leaves no shadowed pixel; anti-aliasing
/// off skips the TAA pass and the jitter, so a still camera gives equal
/// frames.
#[test]
fn pack_settings_turn_off_shadows_and_anti_aliasing() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let (pack, options) = example_pack("sunlit-shadows");
    let mut unlit = pack.clone();
    let lighting = unlit.files.get_mut("lighting.wgsl").expect("lighting");
    *lighting = lighting.replace("pack_shadow(world, nl.xyz)", "1.0");
    let (_, eye, dir) = cameras()
        .into_iter()
        .find(|c| c.0 == "overview")
        .expect("overview camera");
    let mut failures = Vec::new();
    // Four frames; returns the last two and the first cascade's quads.
    let shoot = |p: &GraphPack, settings: PackSettings| {
        let mut terrain = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
        let mut graph = GraphRenderer::new_with(
            &device,
            &mut terrain,
            p,
            FORMAT,
            (WIDTH, HEIGHT),
            &GRAPH_LIMITS,
            settings,
        )
        .expect("graph");
        let mut frames: Vec<Vec<u8>> = (0..4)
            .map(|_| {
                shoot_graph(
                    &device,
                    &queue,
                    &mut terrain,
                    &mut graph,
                    &t,
                    (eye, dir),
                    options,
                )
            })
            .collect();
        let last = frames.pop().expect("frame");
        let before = frames.pop().expect("frame");
        (before, last, terrain.shadow_quads(0))
    };
    let no_shadows = PackSettings::ALL.with(PackSetting::Shadows, false);
    let (_, off, quads) = shoot(&pack, no_shadows);
    assert_eq!(quads, 0, "no casters are drawn");
    let (_, lit, _) = shoot(&unlit, PackSettings::ALL);
    assert_eq!(off, lit, "shadows off equals a pack without the lookup");
    record(
        check("sunlit-shadows-off-overview", "shadows off", &off),
        &mut failures,
    );
    let no_aa = PackSettings::ALL.with(PackSetting::AntiAliasing, false);
    let (before, last, _) = shoot(&pack, no_aa);
    assert_eq!(before, last, "a still camera gives equal frames");
    record(
        check("sunlit-shadows-no-aa-overview", "anti-aliasing off", &last),
        &mut failures,
    );
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// The jitter moves the geometry by less than a pixel each frame: two
/// frames of a static camera differ (edges), and without `jitter` they do
/// not.
#[test]
fn the_taa_jitter_moves_the_geometry_between_frames() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let manifest = |jitter: bool| {
        format!(
            "hook_version = 2\njitter = {jitter}\n[targets]\ncolortex0 = {{ format = \"rgba16f\" }}\n[[pass]]\nstage = \"gbuffer_opaque\"\nfile = \"g.wgsl\"\nbuckets = [\"voxel_quads\"]\nwrites = [\"colortex0\"]\n"
        )
    };
    let flat = "fn pack_fragment(f: PackFragment) -> PackTargets { var t: PackTargets; t.colortex0 = vec4<f32>(pack_surface(Surface(f.albedo, f.normal, f.world, f.block_light, f.sky_light, f.daylight)), 1.0); return t; }";
    let mut terrain = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    let (_, eye, dir) = cameras().remove(0);
    let two_frames = |jitter: bool, terrain: &mut TerrainRenderer| {
        let p = inline_pack(&manifest(jitter), &[("g.wgsl", flat)]);
        let mut graph =
            GraphRenderer::new(&device, terrain, &p, FORMAT, (WIDTH, HEIGHT), &GRAPH_LIMITS)
                .expect("graph");
        let a = shoot_graph(
            &device,
            &queue,
            terrain,
            &mut graph,
            &t,
            (eye, dir),
            [0.0; 32],
        );
        let b = shoot_graph(
            &device,
            &queue,
            terrain,
            &mut graph,
            &t,
            (eye, dir),
            [0.0; 32],
        );
        a.iter().zip(&b).filter(|(x, y)| x != y).count()
    };
    assert!(two_frames(true, &mut terrain) > 0, "jittered frames differ");
    assert_eq!(two_frames(false, &mut terrain), 0, "still frames are equal");
}

/// A pack's `gbuffer_translucent` pass (T1-41) draws the translucent layer
/// itself: blended onto the built-in colortex0, replacing the built-in
/// water. An invisible pass removes the water; an opaque red one covers
/// exactly the pixels where the water was.
#[test]
fn a_translucent_pass_draws_the_water() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let (_, eye, dir) = cameras()
        .into_iter()
        .find(|c| c.0 == "overview")
        .expect("camera");
    let manifest = "hook_version = 2\n[targets]\ncolortex0 = { format = \"rgba16f\" }\n[[pass]]\nstage = \"gbuffer_translucent\"\nfile = \"w.wgsl\"\nbuckets = [\"voxel_quads\"]\nwrites = [\"colortex0\"]\n";
    let fill = |rgba: &str| {
        format!(
            "fn pack_fragment(f: PackFragment) -> PackTargets {{ var t: PackTargets; t.colortex0 = vec4<f32>({rgba}); return t; }}"
        )
    };
    let mut terrain = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    let shoot = |pack: &GraphPack, terrain: &mut TerrainRenderer| {
        let mut graph = GraphRenderer::new(
            &device,
            terrain,
            pack,
            FORMAT,
            (WIDTH, HEIGHT),
            &GRAPH_LIMITS,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        shoot_graph(
            &device,
            &queue,
            terrain,
            &mut graph,
            &t,
            (eye, dir),
            [0.0; 32],
        )
    };
    let builtin = shoot(&inline_pack(BUILTIN_DEFAULT, &[]), &mut terrain);
    let invisible = shoot(
        &inline_pack(manifest, &[("w.wgsl", &fill("0.0, 0.0, 0.0, 0.0"))]),
        &mut terrain,
    );
    let red = shoot(
        &inline_pack(manifest, &[("w.wgsl", &fill("1.0, 0.0, 0.0, 1.0"))]),
        &mut terrain,
    );
    let is_red = |p: &[u8]| p[0] > 250 && p[1] < 5 && p[2] < 5;
    let n = red.len() / 3;
    let red_px: Vec<usize> = (0..n).filter(|&i| is_red(&red[i * 3..i * 3 + 3])).collect();
    let (water_gone, _) = compare(&builtin, &invisible);
    println!(
        "overview: water covers {} of {n} pixels; removing it changes {:.2}%",
        red_px.len(),
        water_gone.share() * 100.0
    );
    assert!(red_px.len() * 200 > n, "the translucent pass drew little");
    assert!(
        red_px.len() * 2 < n,
        "the translucent pass drew over terrain"
    );
    assert!(
        water_gone.share() > 0.0,
        "the built-in water is still drawn"
    );
    // Away from the water the three pictures agree.
    for i in 0..n {
        let px = |img: &[u8]| [img[i * 3], img[i * 3 + 1], img[i * 3 + 2]];
        if !is_red(&px(&red)) {
            assert_eq!(px(&red), px(&invisible), "pixel {i} outside the water");
        }
    }
}

/// GPU timestamps per stage (T1-41): with `TIMESTAMP_QUERY`, every stage
/// the frame runs gets a time, read back without blocking the frame.
#[test]
fn stages_are_timed_on_the_gpu() {
    let Some((_gpu, device, queue, name)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let (pack, options) = example_pack("sunlit-shadows");
    let mut terrain = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    let mut graph = GraphRenderer::new(
        &device,
        &mut terrain,
        &pack,
        FORMAT,
        (WIDTH, HEIGHT),
        &GRAPH_LIMITS,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    if !graph.enable_timestamps(&device, &queue) {
        eprintln!("skipped: {name} has no timestamp queries");
        return;
    }
    let (_, eye, dir) = cameras().remove(0);
    for _ in 0..3 {
        shoot_graph(
            &device,
            &queue,
            &mut terrain,
            &mut graph,
            &t,
            (eye, dir),
            options,
        );
        graph.after_submit();
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(120)),
            })
            .expect("poll");
    }
    let times = graph.stage_times().to_vec();
    println!("{name}: {times:?}");
    let stages: Vec<Stage> = times.iter().map(|t| t.stage).collect();
    assert_eq!(
        stages,
        [
            Stage::Shadow,
            Stage::GbufferOpaque,
            Stage::Deferred,
            Stage::Composite,
            Stage::Final
        ]
    );
    assert!(times.iter().all(|t| t.ms.is_finite() && t.ms >= 0.0));
    assert!(times.iter().map(|t| t.ms).sum::<f32>() > 0.0);
}

/// Translucent water off (T1-50) draws the water solid: some pixels change
/// where water is in view, and back on gives the golden look again.
#[test]
fn solid_water_changes_only_the_water() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let mut r = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    assert!(r.translucent(), "translucent water is on by default");
    let mut changed = 0;
    for (name, eye, dir) in cameras() {
        let blended = shoot(&device, &queue, &mut r, None, &t, eye, dir);
        r.set_translucent(false);
        let solid = shoot(&device, &queue, &mut r, None, &t, eye, dir);
        r.set_translucent(true);
        let again = shoot(&device, &queue, &mut r, None, &t, eye, dir);
        let (d, _) = compare(&blended, &solid);
        println!(
            "{name}: solid water changes {:.2}% of the pixels",
            d.share() * 100.0
        );
        if d.share() > 0.0 {
            changed += 1;
        }
        let (back, _) = compare(&blended, &again);
        assert!(back.share() == 0.0, "{name}: back on is not the same look");
    }
    assert!(changed > 0, "no camera sees the water change");
}

/// Texture filtering (T1-50): the Low profile turns the mip levels off, the
/// renderer swaps its sampler, and back on gives the same look again.
#[test]
fn low_profile_turns_texture_filtering_off() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    assert!(
        !render::terrain::profiles::QualityProfile::Low
            .settings()
            .mipmaps
    );
    assert!(
        render::terrain::profiles::QualityProfile::Default
            .settings()
            .mipmaps
    );
    let scene = prepare_scene();
    let t = target(&device);
    let mut r = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    assert!(r.mipmaps(), "texture filtering is on by default");
    let mut changed = 0;
    for (name, eye, dir) in cameras() {
        let filtered = shoot(&device, &queue, &mut r, None, &t, eye, dir);
        r.set_mipmaps(&device, false);
        assert!(!r.mipmaps());
        let sharp = shoot(&device, &queue, &mut r, None, &t, eye, dir);
        r.set_mipmaps(&device, true);
        let again = shoot(&device, &queue, &mut r, None, &t, eye, dir);
        let (d, _) = compare(&filtered, &sharp);
        println!(
            "{name}: no mipmaps changes {:.2}% of the pixels",
            d.share() * 100.0
        );
        if d.share() > 0.0 {
            changed += 1;
        }
        let (back, _) = compare(&filtered, &again);
        assert!(back.share() == 0.0, "{name}: back on is not the same look");
    }
    assert!(changed > 0, "no camera sees the sampler change");
}

/// Biome tints (T1-46): a layer marked as grass in the layer table takes the
/// tint atlas color of its block column; unmarked layers ignore the atlas.
#[test]
fn biome_tints_color_only_marked_layers() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let mut scene = prepare_scene();
    let t = target(&device);
    let reg = registry();
    let grass = usize::from(reg.state_id("core:grass_block").expect("grass").0);
    let red = [[255, 0, 0, 255]; 256];
    let paint = |r: &TerrainRenderer| {
        for x in -3..=3 {
            for z in -3..=3 {
                r.upload_tints(&queue, x, z, &red, &red);
            }
        }
    };
    // Unmarked: the atlas changes nothing.
    let mut plain = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    let (name, eye, dir) = cameras()[0];
    let before = shoot(&device, &queue, &mut plain, None, &t, eye, dir);
    paint(&plain);
    let after = shoot(&device, &queue, &mut plain, None, &t, eye, dir);
    assert!(
        compare(&before, &after).0.share() == 0.0,
        "{name}: unmarked layers"
    );
    // Marked as grass: red tints change the grass and only make it redder.
    for e in &mut scene.layer_table[grass * 6..grass * 6 + 6] {
        *e |= 1 << 28;
    }
    let mut tinted = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    let default = shoot(&device, &queue, &mut tinted, None, &t, eye, dir);
    paint(&tinted);
    let reds = shoot(&device, &queue, &mut tinted, None, &t, eye, dir);
    let (d, _) = compare(&default, &reds);
    println!(
        "{name}: red grass tint changes {:.2}% of the pixels",
        d.share() * 100.0
    );
    assert!(d.share() > 0.0, "{name}: the tint atlas is not read");
    let greener = default
        .chunks_exact(3)
        .zip(reds.chunks_exact(3))
        .filter(|(a, b)| b[1] > a[1])
        .count();
    assert_eq!(greener, 0, "a red tint never adds green");
}

/// A whole frame's GPU time (T1-66 test mode): two timestamps around every
/// pass of the encoder, each measured frame given once.
#[test]
fn a_whole_frame_is_timed_on_the_gpu() {
    let Some((_gpu, device, queue, name)) = gpu_or_skip() else {
        return;
    };
    let Some(mut timer) = render::graph::timing::FrameTimer::new(&device, &queue) else {
        eprintln!("skipped: {name} has no timestamp queries");
        return;
    };
    let t = target(&device);
    let mut got = Vec::new();
    for _ in 0..3 {
        let mut encoder = device.create_command_encoder(&Default::default());
        timer.begin(&mut encoder);
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &t.color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLUE),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        timer.end(&mut encoder);
        queue.submit([encoder.finish()]);
        timer.after_submit();
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(120)),
            })
            .expect("poll");
        got.extend(timer.take_ms());
        assert_eq!(timer.take_ms(), None, "a measured frame is given once");
    }
    println!("{name}: frame GPU ms {got:?}");
    assert!(!got.is_empty(), "at least one frame was measured");
    assert!(got.iter().all(|ms| ms.is_finite() && *ms >= 0.0));
}

/// T1-63: screen-space ambient occlusion over the built-in opaque pass. At
/// strength 0 the split frame (opaque, occlusion, water) is the image without
/// it; each quality has golden images and darkens some of the scene.
#[test]
fn screen_space_occlusion_has_golden_images_per_quality() {
    let Some((_gpu, device, queue, _)) = gpu_or_skip() else {
        return;
    };
    let scene = prepare_scene();
    let t = target(&device);
    let pack = inline_pack(BUILTIN_DEFAULT, &[]);
    let mut terrain = renderer(&device, &queue, TerrainPath::PullingIndexed, &scene);
    let mut graph = GraphRenderer::new(
        &device,
        &mut terrain,
        &pack,
        FORMAT,
        (WIDTH, HEIGHT),
        &GRAPH_LIMITS,
    )
    .expect("built-in graph");
    let view = |strength| SsaoView {
        fov_y: 70f32.to_radians(),
        aspect: WIDTH as f32 / HEIGHT as f32,
        near: 0.05,
        far: 256.0,
        strength,
        fade_end: render::ssao::FADE_END,
    };
    let mut failures = Vec::new();
    for (name, eye, dir) in cameras() {
        let shot = |graph: &mut GraphRenderer, terrain: &mut TerrainRenderer| {
            shoot_graph(&device, &queue, terrain, graph, &t, (eye, dir), [0.0; 32])
        };
        graph.set_ssao(&device, &queue, None);
        let off = shot(&mut graph, &mut terrain);
        graph.set_ssao(&device, &queue, Some((SsaoQuality::Low, view(0.0))));
        assert!(
            shot(&mut graph, &mut terrain) == off,
            "{name}: strength 0 changes the image"
        );
        if !["material_stand", "chunk_border"].contains(&name) {
            continue;
        }
        for (quality, label) in [
            (SsaoQuality::Low, "low"),
            (SsaoQuality::Medium, "medium"),
            (SsaoQuality::High, "high"),
        ] {
            graph.set_ssao(&device, &queue, Some((quality, view(0.7))));
            let on = shot(&mut graph, &mut terrain);
            assert!(on != off, "{name} {label}: nothing darkened");
            let golden = format!("ssao-{label}-{name}");
            record(check(&golden, &golden, &on), &mut failures);
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
