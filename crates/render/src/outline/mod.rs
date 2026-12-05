//! The outline of the targeted block (T1-38): the 12 edges of its box as
//! lines, drawn after the terrain into the same pass and depth buffer.
//! Only a uniform, no vertex buffers, so it works on render paths B, Bi and
//! C alike. While a block is dug, its faces get cracks: a procedural pattern
//! (no texture) that grows over 10 stages.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};

use crate::terrain::renderer::DEPTH_FORMAT;

/// How far the outline sits outside the block, in blocks, so the lines are
/// not hidden by the block's own faces in the depth test.
pub const INFLATE: f32 = 0.002;

/// The outline color: dark and mostly opaque.
pub const COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.6];

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
struct OutlineBlock {
    view_proj: [[f32; 4]; 4],
    min: [f32; 4],
    max: [f32; 4],
    color: [f32; 4],
    crack: [f32; 4],
}

/// The number of crack stages ([`OutlineRenderer::prepare`]'s `crack`).
pub const CRACK_STAGES: u8 = 10;

/// The box an outline is drawn around: `min` to `max` in world blocks
/// (relative to the same origin as the camera's `view_proj`).
#[must_use]
pub fn outline_box(block_min: Vec3, size: Vec3) -> (Vec3, Vec3) {
    (
        block_min - Vec3::splat(INFLATE),
        block_min + size + Vec3::splat(INFLATE),
    )
}

/// The outline renderer.
pub struct OutlineRenderer {
    pipeline: wgpu::RenderPipeline,
    crack_pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    visible: bool,
    cracked: bool,
}

impl OutlineRenderer {
    /// Creates the pipeline for `color_format` and the terrain's depth format.
    #[must_use]
    pub fn new(device: &wgpu::Device, color_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("block outline"),
            source: wgpu::ShaderSource::Wgsl(include_str!("outline.wgsl").into()),
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block outline"),
            size: std::mem::size_of::<OutlineBlock>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("block outline"),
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
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("block outline"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("block outline"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make = |entry: (&str, &str), topology| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("block outline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(entry.0),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry.1),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: color_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = make(("vs_main", "fs_main"), wgpu::PrimitiveTopology::LineList);
        let crack_pipeline = make(
            ("vs_crack", "fs_crack"),
            wgpu::PrimitiveTopology::TriangleList,
        );
        Self {
            pipeline,
            crack_pipeline,
            uniform,
            bind_group,
            visible: false,
            cracked: false,
        }
    }

    /// Uploads this frame's camera and box; `None` hides the outline.
    /// `crack` is the dig stage `0..CRACK_STAGES` of the same box, `None`
    /// when it is not being dug.
    pub fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        view_proj: Mat4,
        outline: Option<(Vec3, Vec3)>,
        crack: Option<u8>,
    ) {
        self.visible = outline.is_some();
        self.cracked = self.visible && crack.is_some();
        let Some((min, max)) = outline else {
            return;
        };
        let block = OutlineBlock {
            view_proj: view_proj.to_cols_array_2d(),
            min: min.extend(1.0).to_array(),
            max: max.extend(1.0).to_array(),
            color: COLOR,
            crack: [crack_progress(crack), 0.0, 0.0, 0.0],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&block));
    }

    /// Draws the outline into a pass that uses the terrain's depth buffer.
    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        if !self.visible {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..24, 0..1);
        if self.cracked {
            pass.set_pipeline(&self.crack_pipeline);
            pass.draw(0..36, 0..1);
        }
    }
}

/// The shader's crack progress for a stage: stage 0 already shows a little,
/// the last stage covers the face.
fn crack_progress(stage: Option<u8>) -> f32 {
    stage.map_or(0.0, |s| {
        f32::from(s.min(CRACK_STAGES - 1) + 1) / f32::from(CRACK_STAGES)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_validates() {
        let module = naga::front::wgsl::parse_str(include_str!("outline.wgsl")).expect("parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("valid");
    }

    #[test]
    fn crack_progress_grows_with_the_stage() {
        assert_eq!(crack_progress(None), 0.0);
        let p: Vec<f32> = (0..CRACK_STAGES).map(|s| crack_progress(Some(s))).collect();
        assert!(p[0] > 0.0);
        assert!(p.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(p[usize::from(CRACK_STAGES) - 1], 1.0);
        assert_eq!(crack_progress(Some(200)), 1.0);
    }

    #[test]
    fn the_box_encloses_the_block() {
        let (min, max) = outline_box(Vec3::new(1.0, 2.0, 3.0), Vec3::ONE);
        assert!(min.cmplt(Vec3::new(1.0, 2.0, 3.0)).all());
        assert!(max.cmpgt(Vec3::new(2.0, 3.0, 4.0)).all());
        assert!((max - min - Vec3::ONE).max_element() <= 2.0 * INFLATE + 1e-6);
    }
}
