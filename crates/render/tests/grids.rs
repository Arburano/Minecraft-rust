//! T4-06: moving grids drawn offscreen (software Vulkan is enough). Without
//! an adapter the test skips, unless `REQUIRE_GPU=1` (set in CI) makes that a
//! failure.

use std::collections::BTreeMap;

use glam::{DVec3, Mat4, Quat, Vec3};
use mesh::MeshChunkBuilder;
use mesh::grid::mesh_sections;
use render::grids::{GridDraw, GridRenderer};
use render::terrain::camera::perspective;
use render::terrain::renderer::{
    CameraParams, DEPTH_FORMAT, RelativeView, TerrainPath, TerrainRenderer, TerrainTextures,
};
use world::coords::SectionPos;
use world::{BlockStateId, Section};

const SIZE: u32 = 128;
const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .ok()
}

/// A bar of `length` blocks along local x, two high and two deep.
fn bar(length: i32) -> BTreeMap<SectionPos, Section> {
    let mut sections = BTreeMap::new();
    for x in 0..length {
        for (y, z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let s: &mut Section = sections
                .entry(SectionPos {
                    x: x / 16,
                    y: 0,
                    z: 0,
                })
                .or_insert_with(Section::new);
            s.set(((y * 16 + z) * 16 + x % 16) as usize, BlockStateId(1));
        }
    }
    sections
}

struct Scene {
    device: wgpu::Device,
    queue: wgpu::Queue,
    terrain: TerrainRenderer,
    grids: GridRenderer,
}

impl Scene {
    fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        // One white texture layer for every state.
        let levels = [vec![255_u8; 4 * 4 * 4]];
        let terrain = TerrainRenderer::new(
            &device,
            &queue,
            TerrainPath::default_for(wgpu::DownlevelFlags::all()),
            COLOR,
            &TerrainTextures {
                size: 4,
                layers: 1,
                levels: &levels,
            },
            &[0; 12],
            1024,
        );
        let grids = GridRenderer::new(&device, COLOR);
        Self {
            device,
            queue,
            terrain,
            grids,
        }
    }

    fn mesh(&mut self, id: u64, length: i32, draw: GridDraw) {
        let meshed = mesh_sections(&mut MeshChunkBuilder::new(), &bar(length), |_| false);
        let chunks: Vec<_> = meshed.iter().map(|(p, q)| ([p.x, p.y, p.z], q)).collect();
        self.grids.upload(&self.device, id, &chunks, draw);
    }

    /// Red bytes of a frame seen from `eye` looking along -z, over black.
    fn render(&mut self, eye: DVec3) -> Vec<u8> {
        let proj: Mat4 = perspective(1.0, 1.0, 0.1, 500.0);
        let rel = RelativeView::new(proj, eye, Vec3::NEG_Z);
        let camera = CameraParams {
            view_proj: proj,
            position: eye.as_vec3(),
            daylight: 1.0,
            fog: (400.0, 500.0),
            sky: [0.0; 3],
            relative: Some(rel),
        };
        self.grids
            .prepare(&self.device, &self.queue, &self.terrain, &camera);
        let extent = wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        };
        let texture = |format, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let color = texture(
            COLOR,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let depth = texture(DEPTH_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let color_view = color.create_view(&Default::default());
        let depth_view = depth.create_view(&Default::default());
        let row = (SIZE * 4).next_multiple_of(256);
        let out = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * SIZE),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            self.grids.render(&mut pass);
        }
        encoder.copy_texture_to_buffer(
            color.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &out,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(SIZE),
                },
            },
            extent,
        );
        self.queue.submit([encoder.finish()]);
        out.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.expect("map"));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        let bytes = out.slice(..).get_mapped_range().expect("mapped");
        (0..SIZE * SIZE)
            .map(|i| bytes[(i / SIZE * row + i % SIZE * 4) as usize])
            .collect()
    }
}

fn lit(image: &[u8], x: u32, y: u32) -> bool {
    image[(y * SIZE + x) as usize] > 10
}

#[test]
fn a_grid_is_drawn_where_its_pose_says_without_seams() {
    let Some((device, queue)) = device() else {
        assert!(
            std::env::var("REQUIRE_GPU").as_deref() != Ok("1"),
            "REQUIRE_GPU=1 but no adapter"
        );
        return;
    };
    let mut scene = Scene::new(device, queue);
    // A 48-block bar (two mesh chunks) centered ahead of the camera, far
    // from the world origin.
    let base = DVec3::new(1_000_000.0, 64.0, 0.0);
    let eye = base + DVec3::new(0.0, 0.0, 40.0);
    let draw = GridDraw {
        position: base + DVec3::new(-24.0, -1.0, -1.0),
        ..GridDraw::default()
    };
    scene.mesh(7, 48, draw);
    let image = scene.render(eye);
    let row: Vec<bool> = (0..SIZE).map(|x| lit(&image, x, SIZE / 2)).collect();
    let first = row.iter().position(|&l| l).expect("drawn");
    let last = row.iter().rposition(|&l| l).expect("drawn");
    assert!(last - first > 100, "spans the view: {first}..{last}");
    assert!(row[first..=last].iter().all(|&l| l), "no seam: {row:?}");
    assert!(!lit(&image, SIZE / 2, 8) && !lit(&image, SIZE / 2, SIZE - 8));

    // Turned a quarter about the view axis through its middle: upright.
    let turn = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    let middle = base;
    let upright = GridDraw {
        position: middle + (turn * Vec3::new(-24.0, -1.0, -1.0)).as_dvec3(),
        rotation: turn,
        ..draw
    };
    assert!(scene.grids.set_draw(7, upright));
    let image = scene.render(eye);
    assert!(lit(&image, SIZE / 2, 8) && lit(&image, SIZE / 2, SIZE - 8));
    assert!(!lit(&image, 8, SIZE / 2) && !lit(&image, SIZE - 8, SIZE / 2));

    // Dark where the grid gets no light.
    let bright = image[(SIZE / 2 * SIZE + SIZE / 2) as usize];
    scene.grids.set_draw(
        7,
        GridDraw {
            sky_light: 0,
            ..upright
        },
    );
    let dark = scene.render(eye)[(SIZE / 2 * SIZE + SIZE / 2) as usize];
    assert!(dark < bright / 2, "{dark} vs {bright}");

    scene.grids.remove(7);
    assert!(scene.render(eye).iter().all(|&v| v == 0));
}
