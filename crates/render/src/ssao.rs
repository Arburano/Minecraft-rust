//! Screen-space ambient occlusion (T1-63): one full-screen fragment pass that
//! reads the scene depth and darkens the color target where nearby geometry
//! hides the sky: creases, valleys, the feet of walls. No compute and no
//! normal target, so it runs on every terrain path.
//!
//! The pass multiplies the target by its factor (`out = dst * factor`), so
//! "off" is simply not running it: the image is then bit-identical.

use glam::Vec4;

/// How many samples the pass takes per pixel. "Off" has no value: the pass is
/// not created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SsaoQuality {
    /// 6 samples.
    Low,
    /// 10 samples.
    Medium,
    /// 16 samples.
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
    fn uniform(&self) -> [Vec4; 2] {
        let tan_y = (self.fov_y * 0.5).tan();
        [
            Vec4::new(tan_y * self.aspect, tan_y, self.near, self.far),
            Vec4::new(self.strength, self.fade_end.max(1.0), 0.0, 0.0),
        ]
    }
}

const SHADER: &str = "
struct Ssao {
    // tan(fov_x / 2), tan(fov_y / 2), near, far
    proj: vec4<f32>,
    // strength, fade end
    params: vec4<f32>,
}
@group(0) @binding(0) var scene_depth: texture_depth_2d;
@group(0) @binding(1) var<uniform> ssao: Ssao;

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
    let p = vec2<i32>(pos.xy);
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
";

fn shader(quality: SsaoQuality) -> String {
    format!("const SAMPLES: u32 = {}u;\n{SHADER}", quality.samples())
}

/// The ambient occlusion pass for one output format and quality.
pub struct SsaoPass {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
}

impl SsaoPass {
    /// Builds the pass drawing onto targets of `format`.
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, quality: SsaoQuality) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ssao"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ssao"),
            source: wgpu::ShaderSource::Wgsl(shader(quality).into()),
        });
        // out = src * 0 + dst * src: the target times the factor.
        let multiply = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::Src,
            operation: wgpu::BlendOperation::Add,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ssao"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_ssao"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_ssao"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: multiply,
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Zero,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ssao params"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            pipeline,
            layout,
            params,
        }
    }

    /// The projection of the depth passed to [`Self::render`].
    pub fn set_view(&self, queue: &wgpu::Queue, view: &SsaoView) {
        queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&view.uniform()));
    }

    /// Darkens `target` by the occlusion found in `depth` (same size).
    pub fn render(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth: &wgpu::TextureView,
        target: &wgpu::TextureView,
    ) {
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ssao"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.params.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ssao"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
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
