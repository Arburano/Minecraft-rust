//! A picture of the far LOD alone (T1-28): height tiles of a classic_plus
//! world around a camera, meshed and drawn by `LodRenderer` offscreen, saved
//! as a PNG. For checking rings, skirts, colors and fog without a window:
//! `far_preview <out.png> [seed] [far chunks] [x z height yaw_degrees]`.

use glam::Vec3;
use lod::{LodTile, mesh_tile, ring_tiles};
use render::terrain::camera::{look_to, perspective};
use world::WorldBounds;
use worldgen::{GenContext, WorldgenConfig};

const W: u32 = 1280;
const H: u32 = 720;

fn main() {
    let mut a = std::env::args().skip(1);
    let out = a.next().unwrap_or_else(|| "far.png".into());
    let seed: u64 = a.next().and_then(|s| s.parse().ok()).unwrap_or(2026);
    let far_chunks: f64 = a.next().and_then(|s| s.parse().ok()).unwrap_or(256.0);
    let x: f32 = a.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let z: f32 = a.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let height: f32 = a.next().and_then(|s| s.parse().ok()).unwrap_or(60.0);
    let yaw: f32 = a.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);

    let mods = world::modset::source_build("classic_plus").expect("build");
    let reg = mods.registry_builder().expect("b").build().expect("r");
    let cfg = WorldgenConfig::from_toml(&mods.read("worldgen/overworld.toml").expect("c"), &reg)
        .expect("cfg");
    let ctx = GenContext::new(seed, cfg, WorldBounds::default());
    let faces = client::textures::read_mod_faces(&mods);
    let textures = client::textures::build(&reg, &faces, &mut []);
    let colors = client::textures::lod_colors(&textures, reg.len());

    let ground = ctx.top(x as i32, z as i32).0 as f32;
    let eye = Vec3::new(x, ground + height, z);
    let dir = Vec3::new(-yaw.to_radians().sin(), -0.12, -yaw.to_radians().cos()).normalize();
    let mut keys = Vec::new();
    // The full-data area (12 chunks) is left empty: the terrain covers it.
    ring_tiles(
        f64::from(x),
        f64::from(z),
        12.0 * 16.0,
        far_chunks * 16.0,
        &mut keys,
    );
    let t = std::time::Instant::now();
    let tiles: Vec<LodTile> = keys
        .iter()
        .map(|&k| {
            LodTile::sample(k, |sx, sz| {
                let (h, b) = ctx.top(sx, sz);
                (h as i16, b.0)
            })
        })
        .collect();
    let sampled = t.elapsed();

    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("adapter");
    let (device, queue) =
        pollster::block_on(adapter.request_device(&Default::default())).expect("device");
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let mut far = render::far::LodRenderer::new(&device, format);
    let mut verts = Vec::new();
    let mut total = 0;
    for tile in &tiles {
        mesh_tile(
            tile,
            |b| {
                colors
                    .get(usize::from(b))
                    .copied()
                    .unwrap_or([0xff80_8080; 2])
            },
            &mut verts,
        );
        total += verts.len();
        far.set_tile(&device, &queue, tile.key, &verts);
    }
    let reach = (far_chunks * 16.0) as f32;
    let vp = perspective(70f32.to_radians(), W as f32 / H as f32, 2.0, reach + 256.0)
        * look_to(eye, dir, Vec3::Y);
    let sky = [0.55, 0.72, 0.95];
    far.prepare(&queue, vp, eye, (reach * 0.6, reach), sky);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(W * H * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    let clear = wgpu::Color {
        r: 0.55,
        g: 0.72,
        b: 0.95,
        a: 1.0,
    };
    far.render(&device, &mut enc, &view, (W, H), clear);
    enc.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(W * 4),
                rows_per_image: Some(H),
            },
        },
        wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    buf.slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(120)),
        })
        .expect("poll");
    let data = buf.slice(..).get_mapped_range().expect("mapped").to_vec();
    let file = std::fs::File::create(&out).expect("png");
    let mut png = png::Encoder::new(std::io::BufWriter::new(file), W, H);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()
        .expect("header")
        .write_image_data(&data)
        .expect("data");
    println!(
        "wrote {out}: {} tiles sampled in {sampled:?}, {total} vertices ({:.1} MiB)",
        tiles.len(),
        total as f64 * 16.0 / 1048576.0
    );
}
