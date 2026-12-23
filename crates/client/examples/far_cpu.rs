//! CPU time of the far pass per frame (T1-61): culling and recording
//! (`LodRenderer::prepare` and `render`), without and with the screen-space
//! error selection (`lod::traversal`), at far view 256, 512 and 1024
//! chunks. Heights are synthetic and the target is tiny: only the CPU side
//! is timed. `far_cpu [frames]`.

use std::collections::HashMap;
use std::time::Instant;

use glam::{Mat4, Vec3};
use lod::traversal::{Bounds, Detail, Nodes, Selection, select};
use lod::{LodTile, TileKey, mesh_tile, ring_tiles};
use render::far::LodRenderer;
use render::terrain::camera::{look_to, perspective};
use render::terrain::culling::Frustum;

const SIZE: (u32, u32) = (64, 36);
/// 1080p with a vertical field of view of 70°.
const DETAIL: Detail = Detail {
    focal_px: 771.0,
    node_px: 512.0,
};
/// The full-data distance the rings start at: 12 chunks.
const INNER: f64 = 192.0;
const EYE: Vec3 = Vec3::new(100.0, 140.0, 40.0);

fn height(x: i32, z: i32) -> i16 {
    (80.0 + 24.0 * (f64::from(x) / 190.0).sin() + 16.0 * (f64::from(z) / 130.0).cos()) as i16
}

struct Resident<'a> {
    heights: &'a HashMap<TileKey, (f32, f32)>,
    frustum: Option<Frustum>,
}

impl Nodes for Resident<'_> {
    fn resident(&self, key: TileKey) -> bool {
        self.heights.contains_key(&key)
    }
    fn heights(&self, key: TileKey) -> (f32, f32) {
        self.heights.get(&key).copied().unwrap_or((40.0, 130.0))
    }
    fn visible(&self, b: Bounds) -> bool {
        self.frustum
            .as_ref()
            .is_none_or(|f| f.intersects(Vec3::from_array(b.min), Vec3::from_array(b.max)))
    }
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    view: wgpu::TextureView,
}

/// Meshes and uploads `key`; returns its least and greatest height.
fn upload(gpu: &Gpu, far: &mut LodRenderer, key: TileKey) -> (f32, f32) {
    let tile = LodTile::sample(key, |x, z| (height(x, z), 1));
    let mut vertices = Vec::new();
    mesh_tile(&tile, |_| [0xff50_a050; 2], &mut vertices);
    far.set_tile(&gpu.device, &gpu.queue, key, &vertices);
    vertices
        .iter()
        .fold((f32::MAX, f32::MIN), |(low, high), v| {
            (low.min(v.pos[1]), high.max(v.pos[1]))
        })
}

fn view_proj(yaw: f32, reach: f32) -> Mat4 {
    let dir = Vec3::new(yaw.sin(), -0.12, yaw.cos()).normalize();
    // Reversed depth, as the far pass needs.
    perspective(70f32.to_radians(), 16.0 / 9.0, reach + 256.0, 2.0) * look_to(EYE, dir, Vec3::Y)
}

/// Median and 95th percentile in microseconds.
fn percentiles(times: &mut [f64]) -> (f64, f64) {
    times.sort_by(f64::total_cmp);
    (times[times.len() / 2], times[times.len() * 95 / 100])
}

/// Times `frames` frames of a camera turning a full circle. With `heights`,
/// the tiles are selected each frame; without, every resident one is drawn.
fn run(
    gpu: &Gpu,
    far: &mut LodRenderer,
    reach: f32,
    frames: usize,
    heights: Option<&HashMap<TileKey, (f32, f32)>>,
) -> ((f64, f64), usize) {
    let mut times = Vec::with_capacity(frames);
    let mut selection = Selection::default();
    let mut drawn = 0;
    far.set_selected(None);
    for i in 0..frames {
        let vp = view_proj(i as f32 / frames as f32 * std::f32::consts::TAU, reach);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let start = Instant::now();
        if let Some(heights) = heights {
            let nodes = Resident {
                heights,
                frustum: Some(Frustum::from_view_proj(vp)),
            };
            select(EYE.to_array(), DETAIL, reach, &nodes, &mut selection);
            far.set_selected(Some(&selection.draw));
            drawn += selection.draw.len();
        }
        far.prepare(&gpu.queue, vp, EYE, (reach * 0.6, reach), [0.5, 0.7, 0.9]);
        far.render(
            &gpu.device,
            &mut encoder,
            &gpu.view,
            SIZE,
            wgpu::Color::BLACK,
        );
        let commands = encoder.finish();
        times.push(start.elapsed().as_secs_f64() * 1e6);
        gpu.queue.submit([commands]);
        gpu.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(120)),
            })
            .expect("poll");
    }
    (percentiles(&mut times), drawn / frames.max(1))
}

fn main() {
    let frames: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(400)
        .max(20);
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("adapter");
    println!("adapter: {}", adapter.get_info().name);
    let (device, queue) =
        pollster::block_on(adapter.request_device(&Default::default())).expect("device");
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let view = device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIZE.0,
                height: SIZE.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let gpu = Gpu {
        device,
        queue,
        view,
    };
    println!(
        "| far view | path | tiles resident | tiles drawn (mean) | CPU p50 µs | CPU p95 µs |\n\
         | --- | --- | --- | --- | --- | --- |"
    );
    for chunks in [256u32, 512, 1024] {
        let reach = (chunks * 16) as f32;

        let mut far = LodRenderer::new(&gpu.device, format);
        let mut keys = Vec::new();
        ring_tiles(
            f64::from(EYE.x),
            f64::from(EYE.z),
            INNER,
            f64::from(reach),
            &mut keys,
        );
        for &k in &keys {
            upload(&gpu, &mut far, k);
        }
        let ((p50, p95), _) = run(&gpu, &mut far, reach, frames, None);
        println!(
            "| {chunks} | rings | {} | — | {p50:.0} | {p95:.0} |",
            keys.len()
        );

        // Everything the selection rule asks for, coarsest first.
        let mut far = LodRenderer::new(&gpu.device, format);
        let mut heights = HashMap::new();
        let mut selection = Selection::default();
        loop {
            let nodes = Resident {
                heights: &heights,
                frustum: None,
            };
            select(EYE.to_array(), DETAIL, reach, &nodes, &mut selection);
            if selection.request.is_empty() {
                break;
            }
            for &k in &selection.request {
                let h = upload(&gpu, &mut far, k);
                heights.insert(k, h);
            }
        }
        let ((p50, p95), drawn) = run(&gpu, &mut far, reach, frames, Some(&heights));
        println!(
            "| {chunks} | traversal | {} | {drawn} | {p50:.0} | {p95:.0} |",
            heights.len()
        );
        assert_eq!(far.rejected, 0, "the arena holds the far view");
    }
}
