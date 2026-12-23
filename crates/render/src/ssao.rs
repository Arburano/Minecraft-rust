//! Screen-space ambient occlusion (T1-63): darkens the color target where
//! nearby geometry hides the sky: creases, valleys, the feet of walls. Two
//! full-screen fragment passes, no compute and no normal target, so it runs
//! on every terrain path:
//!
//! 1. the occlusion factor from the scene depth, into an `R8Unorm` target of
//!    half the size on the lower qualities;
//! 2. a depth-aware blur of that target, which removes the sampling noise
//!    without bleeding over depth edges, multiplied into the color
//!    (`out = dst * factor`).
//!
//! "Off" is simply not running it: the image is then bit-identical.

use glam::Vec4;

use crate::graph::Stage;
use crate::graph::timing::StageTimer;

/// How many samples the pass takes per pixel. "Off" has no value: the pass is
/// not created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SsaoQuality {
    /// 6 samples at half resolution.
    Low,
    /// 10 samples at half resolution.
    Medium,
    /// 16 samples at full resolution.
    High,
}

impl SsaoQuality {
    /// Samples per pixel.
    #[must_use]
    pub const fn samples(self) -> u32 {
        match self {
            Self::Low => 6,
            Self::Medium => 10,
            Self::High => 16,
        }
    }

    /// Target pixels per occlusion pixel along each axis.
    #[must_use]
    pub const fn downscale(self) -> u32 {
        match self {
            Self::Low | Self::Medium => 2,
            Self::High => 1,
        }
    }
}

/// The projection the depth was drawn with (the perspective of
/// [`crate::terrain::camera::perspective`]) and how strong the darkening is.
#[derive(Clone, Copy, Debug)]
pub struct SsaoView {
    /// Vertical field of view in radians.
    pub fov_y: f32,
    /// Width over height.
    pub aspect: f32,
    /// Near plane in blocks.
    pub near: f32,
    /// Far plane in blocks.
    pub far: f32,
    /// `0` = no darkening, `1` = a fully occluded pixel turns black.
    pub strength: f32,
    /// The effect fades out from half this view depth and is gone at it, in
    /// blocks: fogged surfaces must not darken.
    pub fade_end: f32,
}

/// The default [`SsaoView::fade_end`].
pub const FADE_END: f32 = 160.0;

impl SsaoView {
    fn uniform(&self, downscale: u32) -> [Vec4; 2] {
        let tan_y = (self.fov_y * 0.5).tan();
        [
            Vec4::new(tan_y * self.aspect, tan_y, self.near, self.far),
            Vec4::new(self.strength, self.fade_end.max(1.0), downscale as f32, 0.0),
        ]
    }
}

const SHADER: &str = "
struct Ssao {
    // tan(fov_x / 2), tan(fov_y / 2), near, far
    proj: vec4<f32>,
    // strength, fade end, target pixels per occlusion pixel
    params: vec4<f32>,
}
@group(0) @binding(0) var scene_depth: texture_depth_2d;
@group(0) @binding(1) var<uniform> ssao: Ssao;
// The occlusion factors, read by the blur only.
@group(0) @binding(2) var occlusion: texture_2d<f32>;

// Blocks around a point that can hide it.
const RADIUS: f32 = 1.0;

@vertex
fn vs_ssao(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
}

fn distance_of(z: f32) -> f32 {
    let near = ssao.proj.z;
    let far = ssao.proj.w;
    return near * far / (far - z * (far - near));
}

// The view-space position (z = distance ahead) of the pixel `p`.
fn position(p: vec2<i32>, size: vec2<i32>) -> vec3<f32> {
    let q = clamp(p, vec2<i32>(0), size - 1);
    let d = distance_of(textureLoad(scene_depth, q, 0));
    let uv = (vec2<f32>(q) + 0.5) / vec2<f32>(size);
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    return vec3<f32>(ndc * ssao.proj.xy * d, d);
}

// The shorter of the two differences, so an edge does not bend the normal.
fn nearer(a: vec3<f32>, b: vec3<f32>) -> vec3<f32> {
    if abs(a.z) < abs(b.z) {
        return a;
    }
    return b;
}

@fragment
fn fs_ssao(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(scene_depth));
    let p = min(vec2<i32>(pos.xy) * i32(ssao.params.z), size - 1);
    if textureLoad(scene_depth, p, 0) >= 1.0 {
        return vec4<f32>(1.0);
    }
    let c = position(p, size);
    let fade = 1.0 - smoothstep(ssao.params.y * 0.5, ssao.params.y, c.z);
    if fade <= 0.0 {
        return vec4<f32>(1.0);
    }
    let dx = nearer(position(p + vec2<i32>(1, 0), size) - c, c - position(p - vec2<i32>(1, 0), size));
    let dy = nearer(position(p + vec2<i32>(0, 1), size) - c, c - position(p - vec2<i32>(0, 1), size));
    var n = normalize(cross(dx, dy));
    // Towards the camera.
    if dot(n, c) > 0.0 {
        n = -n;
    }
    var side = vec3<f32>(1.0, 0.0, 0.0);
    if abs(n.x) > 0.9 {
        side = vec3<f32>(0.0, 1.0, 0.0);
    }
    let t = normalize(cross(n, side));
    let b = cross(n, t);
    // Interleaved gradient noise: a different rotation per pixel.
    let noise = fract(52.9829189 * fract(dot(pos.xy, vec2<f32>(0.06711056, 0.00583715))));
    var hidden = 0.0;
    for (var i = 0u; i < SAMPLES; i += 1u) {
        // A spiral over the hemisphere, denser near the point.
        let k = (f32(i) + 0.5) / f32(SAMPLES);
        let angle = f32(i) * 2.39996323 + noise * 6.2831853;
        let up = 0.15 + 0.85 * (1.0 - k);
        let flat_len = sqrt(1.0 - up * up);
        let dir = t * cos(angle) * flat_len + b * sin(angle) * flat_len + n * up;
        let s = c + dir * RADIUS * mix(0.15, 1.0, k * k);
        if s.z <= ssao.proj.z {
            continue;
        }
        let ndc = s.xy / (ssao.proj.xy * s.z);
        let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        if any(uv < vec2<f32>(0.0)) || any(uv >= vec2<f32>(1.0)) {
            continue;
        }
        let scene = position(vec2<i32>(uv * vec2<f32>(size)), size);
        let bias = 0.02 + s.z * 0.002;
        if scene.z < s.z - bias {
            // Something far in front is another object, not an occluder.
            hidden += 1.0 - smoothstep(RADIUS, RADIUS * 2.0, c.z - scene.z);
        }
    }
    let ao = 1.0 - ssao.params.x * fade * hidden / f32(SAMPLES);
    return vec4<f32>(vec3<f32>(clamp(ao, 0.0, 1.0)), 1.0);
}

// The mean of the 4x4 occlusion pixels around a target pixel, without those
// whose depth is another surface's.
@fragment
fn fs_blur(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(scene_depth));
    let p = vec2<i32>(pos.xy);
    let z = textureLoad(scene_depth, p, 0);
    if z >= 1.0 {
        return vec4<f32>(1.0);
    }
    let d = distance_of(z);
    if d >= ssao.params.y {
        return vec4<f32>(1.0);
    }
    let scale = i32(ssao.params.z);
    let last = vec2<i32>(textureDimensions(occlusion)) - 1;
    let base = vec2<i32>(floor(pos.xy / f32(scale) - 1.5));
    var sum = 0.0;
    var total = 0.0;
    for (var y = 0; y < 4; y += 1) {
        for (var x = 0; x < 4; x += 1) {
            let q = clamp(base + vec2<i32>(x, y), vec2<i32>(0), last);
            // The depth that occlusion pixel was computed at.
            let there = distance_of(textureLoad(scene_depth, min(q * scale, size - 1), 0));
            let w = clamp(1.0 - abs(there - d) / (0.1 + 0.04 * d), 0.0, 1.0);
            sum += w * textureLoad(occlusion, q, 0).r;
            total += w;
        }
    }
    var ao = textureLoad(occlusion, min(p / scale, last), 0).r;
    if total > 0.001 {
        ao = sum / total;
    }
    return vec4<f32>(vec3<f32>(ao), 1.0);
}
";

fn shader(quality: SsaoQuality) -> String {
    format!("const SAMPLES: u32 = {}u;\n{SHADER}", quality.samples())
}

/// The format of the occlusion factors between the two passes.
const OCCLUSION_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// The ambient occlusion passes for one output format and quality.
pub struct SsaoPass {
    quality: SsaoQuality,
    occlude: wgpu::RenderPipeline,
    occlude_layout: wgpu::BindGroupLayout,
    blur: wgpu::RenderPipeline,
    blur_layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    /// The occlusion target and the depth size it was made for; made again
    /// only when that size changes.
    occlusion: Option<((u32, u32), wgpu::TextureView)>,
    /// GPU timestamps around both passes, when enabled and supported.
    timer: Option<StageTimer>,
}

fn depth_entry() -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Depth,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn params_entry() -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 1,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::BindGroupLayout,
    entry: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ssao"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_ssao"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn full_screen(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    pipeline: &wgpu::RenderPipeline,
    bind: &wgpu::BindGroup,
    target: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        timestamp_writes: timestamps,
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind, &[]);
    pass.draw(0..3, 0..1);
}

impl SsaoPass {
    /// Builds the passes drawing onto targets of `format`.
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, quality: SsaoQuality) -> Self {
        let occlude_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao"),
            entries: &[depth_entry(), params_entry()],
        });
        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao blur"),
            entries: &[
                depth_entry(),
                params_entry(),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ssao"),
            source: wgpu::ShaderSource::Wgsl(shader(quality).into()),
        });
        // out = src * 0 + dst * src: the target times the factor.
        let multiply = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::Src,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let occlude = pipeline(
            device,
            &module,
            &occlude_layout,
            "fs_ssao",
            OCCLUSION_FORMAT,
            None,
        );
        let blur = pipeline(
            device,
            &module,
            &blur_layout,
            "fs_blur",
            format,
            Some(multiply),
        );
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ssao params"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            quality,
            occlude,
            occlude_layout,
            blur,
            blur_layout,
            params,
            occlusion: None,
            timer: None,
        }
    }

    /// Measures the GPU time of the passes when the device was created with
    /// `wgpu::Features::TIMESTAMP_QUERY`; otherwise returns `false`. After
    /// each frame's submission call [`Self::after_submit`].
    pub fn enable_timing(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        if self.timer.is_none() {
            self.timer = StageTimer::new(device, queue);
        }
        self.timer.is_some()
    }

    /// Starts reading back this frame's timestamps; call after submitting
    /// the encoder passed to [`Self::render`].
    pub fn after_submit(&mut self) {
        if let Some(t) = &mut self.timer {
            t.after_submit();
        }
    }

    /// GPU milliseconds of both passes in the last measured frame.
    pub fn gpu_ms(&mut self) -> Option<f32> {
        self.timer.as_mut()?.last().first().map(|t| t.ms)
    }

    /// The projection of the depth passed to [`Self::render`].
    pub fn set_view(&self, queue: &wgpu::Queue, view: &SsaoView) {
        let uniform = view.uniform(self.quality.downscale());
        queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&uniform));
    }

    /// Darkens `target` by the occlusion found in `depth` (same size).
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth: &wgpu::TextureView,
        target: &wgpu::TextureView,
    ) {
        let size = (depth.texture().width(), depth.texture().height());
        if self.occlusion.as_ref().is_none_or(|(s, _)| *s != size) {
            let scale = self.quality.downscale();
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ssao occlusion"),
                size: wgpu::Extent3d {
                    width: size.0.div_ceil(scale),
                    height: size.1.div_ceil(scale),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: OCCLUSION_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            self.occlusion = Some((size, texture.create_view(&Default::default())));
        }
        let Some((_, occlusion)) = &self.occlusion else {
            return;
        };
        let depth_binding = wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(depth),
        };
        let params_binding = wgpu::BindGroupEntry {
            binding: 1,
            resource: self.params.as_entire_binding(),
        };
        let occlude = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ssao"),
            layout: &self.occlude_layout,
            entries: &[depth_binding.clone(), params_binding.clone()],
        });
        let blur = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ssao blur"),
            layout: &self.blur_layout,
            entries: &[
                depth_binding,
                params_binding,
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(occlusion),
                },
            ],
        });
        let timed = self.timer.as_mut().and_then(|t| {
            t.begin_frame();
            // The timer's stage only groups query pairs; there is one here.
            t.pass(Stage::Deferred)
        });
        full_screen(
            encoder,
            "ssao",
            &self.occlude,
            &occlude,
            occlusion,
            wgpu::LoadOp::Clear(wgpu::Color::WHITE),
            timed.as_ref().map(|t| t.begin_writes()),
        );
        full_screen(
            encoder,
            "ssao blur",
            &self.blur,
            &blur,
            target,
            wgpu::LoadOp::Load,
            timed.as_ref().map(|t| t.end_writes()),
        );
        if let Some(t) = &mut self.timer {
            t.end_frame(encoder);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_quality_validates_and_takes_more_samples_than_the_one_below() {
        let all = [SsaoQuality::Low, SsaoQuality::Medium, SsaoQuality::High];
        for q in all {
            crate::terrain::hooks::validate(&shader(q)).expect("valid WGSL");
        }
        assert!(all.windows(2).all(|w| w[0].samples() < w[1].samples()));
    }
}
