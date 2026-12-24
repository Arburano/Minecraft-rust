//! T1-55: the gamma pass on one flat color (software Vulkan is enough).
//! Without an adapter the test skips, unless `REQUIRE_GPU=1` (set in CI)
//! makes that a failure.

use render::gamma::GammaPass;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

/// The stored byte after the pass over an image holding the stored byte `v`.
fn through(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    v: u8,
    gamma: f32,
) -> u8 {
    use wgpu::TextureUsages as Usage;
    let size = wgpu::Extent3d {
        width: 4,
        height: 4,
        depth_or_array_layers: 1,
    };
    let texture = |usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let image = texture(Usage::TEXTURE_BINDING | Usage::COPY_DST);
    let target = texture(Usage::RENDER_ATTACHMENT | Usage::COPY_SRC);
    let layout = wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(16),
        rows_per_image: Some(4),
    };
    queue.write_texture(image.as_image_copy(), &[v; 64], layout, size);
    let out = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256 * 4,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    GammaPass::new(device, format).render(
        device,
        queue,
        &mut encoder,
        &image.create_view(&Default::default()),
        &target.create_view(&Default::default()),
        gamma,
    );
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &out,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(4),
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    out.slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    out.slice(..).get_mapped_range().expect("mapped")[0]
}

#[test]
fn gamma_bends_display_values_and_keeps_black_and_white() {
    let Some((device, queue)) = device() else {
        assert!(
            std::env::var("REQUIRE_GPU").as_deref() != Ok("1"),
            "REQUIRE_GPU=1 but no adapter"
        );
        return;
    };
    for format in [
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ] {
        let run = |v, g| through(&device, &queue, format, v, g);
        for g in [0.5, 1.0, 1.5] {
            assert_eq!(run(0, g), 0);
            assert_eq!(run(255, g), 255);
        }
        // Neutral: the same byte (±1 for the sRGB round trip).
        assert!(run(100, 1.0).abs_diff(100) <= 1, "{format:?}");
        // 255 · (100 / 255)^(1 / 1.5) = 137; ^2 = 39.
        assert!(run(100, 1.5).abs_diff(137) <= 2, "{format:?}");
        assert!(run(100, 0.5).abs_diff(39) <= 2, "{format:?}");
    }
}
