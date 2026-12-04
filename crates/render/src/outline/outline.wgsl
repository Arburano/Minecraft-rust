// The outline of the targeted block (T1-38): the 12 edges of a box as a
// line list, 24 vertices, no vertex buffers. Depth tested, not written.

struct Outline {
    view_proj: mat4x4<f32>,
    min: vec4<f32>,
    max: vec4<f32>,
    color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> outline: Outline;

// Box corners: bit 0 = x, bit 1 = y, bit 2 = z (0 = min, 1 = max).
const EDGES = array<u32, 24>(
    0u, 1u, 2u, 3u, 4u, 5u, 6u, 7u, // along x
    0u, 2u, 1u, 3u, 4u, 6u, 5u, 7u, // along y
    0u, 4u, 1u, 5u, 2u, 6u, 3u, 7u, // along z
);

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let edges = EDGES;
    let c = edges[vi % 24u];
    let pick = vec3<f32>(f32(c & 1u), f32((c >> 1u) & 1u), f32((c >> 2u) & 1u));
    let p = mix(outline.min.xyz, outline.max.xyz, pick);
    return outline.view_proj * vec4<f32>(p, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return outline.color;
}
