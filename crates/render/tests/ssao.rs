//! T1-63: the ambient occlusion pass on a synthetic depth image (software
//! Vulkan is enough). Without an adapter the test skips, unless
//! `REQUIRE_GPU=1` (set in CI) makes that a failure.

use render::ssao::{SsaoPass, SsaoQuality, SsaoView};

const SIZE: u32 = 128;
const NEAR: f32 = 0.1;
const FAR: f32 = 500.0;
const FOV: f32 = 1.2;

/// A floor 2 blocks below the eye running into a wall 8 blocks ahead, with
/// open sky above the wall.
const SCENE: &str = "
@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) p: vec4<f32>) -> @builtin(frag_depth) f32 {
    let ndc_y = 1.0 - p.y / 128.0 * 2.0;
    let up = ndc_y * tan(0.6);
    var d = 8.0;
    if up < 0.0 {
        d = min(d, 2.0 / -up);
    }
    // The wall is 5 blocks high from the floor.
    if d == 8.0 && up * d > 3.0 {
        return 1.0;
    }
    return 500.0 / (500.0 - 0.1) * (1.0 - 0.1 / d);
}
";

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

fn texture(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

/// The factor the pass leaves on a white target, one byte per pixel.
fn occlusion(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    quality: SsaoQuality,
    strength: f32,
) -> Vec<u8> {
    use wgpu::TextureUsages as Usage;
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let depth = texture(
        device,
        wgpu::TextureFormat::Depth32Float,
        Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING,
    );
    let color = texture(device, format, Usage::RENDER_ATTACHMENT | Usage::COPY_SRC);
    let depth_view = depth.create_view(&Default::default());
    let color_view = color.create_view(&Default::default());
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(SCENE.into()),
    });
    let scene = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        multiview_mask: None,
        cache: None,
    });
    let mut pass = SsaoPass::new(device, format, quality);
    pass.set_view(
        queue,
        &SsaoView {
            fov_y: FOV,
            aspect: 1.0,
            near: NEAR,
            far: FAR,
            strength,
            fade_end: render::ssao::FADE_END,
        },
    );
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(SIZE * SIZE * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut p = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        p.set_pipeline(&scene);
        p.draw(0..3, 0..1);
    }
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &color_view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.render(device, &mut encoder, &depth_view, &color_view);
    encoder.copy_texture_to_buffer(
        color.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE * 4),
                rows_per_image: None,
            },
        },
        color.size(),
    );
    queue.submit([encoder.finish()]);
    readback.map_async(wgpu::MapMode::Read, .., |r| r.expect("map"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let data = readback.get_mapped_range(..).expect("mapped");
    data.chunks_exact(4).map(|p| p[0]).collect()
}

/// The mean factor of the rows `rows`.
fn mean(image: &[u8], rows: std::ops::Range<u32>) -> f32 {
    let a = (rows.start * SIZE) as usize;
    let b = (rows.end * SIZE) as usize;
    image[a..b].iter().map(|&v| f32::from(v)).sum::<f32>() / (b - a) as f32
}

/// With timestamp queries the passes report a GPU time after a submit.
#[test]
fn the_passes_report_their_gpu_time() {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let Ok(adapter) =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        assert!(
            std::env::var_os("REQUIRE_GPU").is_none(),
            "REQUIRE_GPU is set but no GPU adapter was found"
        );
        return;
    };
    if !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        eprintln!("skipped: no timestamp queries");
        return;
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::TIMESTAMP_QUERY,
        ..Default::default()
    }))
    .expect("device");
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let depth = texture(
        &device,
        wgpu::TextureFormat::Depth32Float,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
    )
    .create_view(&Default::default());
    let color = texture(&device, format, wgpu::TextureUsages::RENDER_ATTACHMENT)
        .create_view(&Default::default());
    let mut pass = SsaoPass::new(&device, format, SsaoQuality::Low);
    assert!(pass.enable_timing(&device, &queue));
    assert_eq!(pass.gpu_ms(), None, "nothing was drawn yet");
    let mut encoder = device.create_command_encoder(&Default::default());
    pass.render(&device, &mut encoder, &depth, &color);
    queue.submit([encoder.finish()]);
    pass.after_submit();
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let ms = pass.gpu_ms().expect("a measured frame");
    assert!(ms.is_finite() && ms >= 0.0);
}

#[test]
fn the_foot_of_a_wall_darkens_and_open_surfaces_do_not() {
    let Some((device, queue)) = device() else {
        assert!(
            std::env::var_os("REQUIRE_GPU").is_none(),
            "REQUIRE_GPU is set but no GPU adapter was found"
        );
        return;
    };
    // The floor meets the wall where `2 / -up == 8`: row 64 + 64 * 0.25 / tan(0.6).
    let foot = 64 + (64.0 * 0.25 / 0.6f32.tan()) as u32;
    for quality in [SsaoQuality::Low, SsaoQuality::Medium, SsaoQuality::High] {
        let image = occlusion(&device, &queue, quality, 1.0);
        let crease = mean(&image, foot - 4..foot + 4);
        let floor = mean(&image, 110..120);
        let wall = mean(&image, 55..65);
        let sky = mean(&image, 0..16);
        println!("{quality:?}: crease {crease:.0} floor {floor:.0} wall {wall:.0} sky {sky:.0}");
        assert!(crease < 235.0, "{quality:?}: the crease is not darkened");
        assert!(floor > 250.0, "{quality:?}: the open floor is darkened");
        assert!(wall > 250.0, "{quality:?}: the open wall is darkened");
        assert!(sky > 254.0, "{quality:?}: the sky is darkened");
    }
    // The blur removes the per-pixel sampling noise: along the crease (a
    // row of one surface at one depth) neighbors are nearly alike.
    for quality in [SsaoQuality::Low, SsaoQuality::Medium, SsaoQuality::High] {
        let image = occlusion(&device, &queue, quality, 1.0);
        let row = &image[((foot + 2) * SIZE) as usize..((foot + 3) * SIZE) as usize];
        let step = row
            .windows(2)
            .map(|w| f32::from(w[0].abs_diff(w[1])))
            .sum::<f32>()
            / (SIZE - 1) as f32;
        println!("{quality:?}: mean step along the crease {step:.1}");
        assert!(step < 4.0, "{quality:?}: the crease is noisy");
    }
    let off = occlusion(&device, &queue, SsaoQuality::High, 0.0);
    assert!(off.iter().all(|&v| v == 255), "strength 0 changes pixels");
}
