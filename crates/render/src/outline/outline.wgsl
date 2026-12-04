// The outline of the targeted block (T1-38): the 12 edges of a box as a
// line list, 24 vertices, no vertex buffers. Depth tested, not written.
// The cracks of a block being dug are the box's 6 faces (36 vertices) with a
// procedural pattern that grows from the face centers with the progress.

struct Outline {
    view_proj: mat4x4<f32>,
    min: vec4<f32>,
    max: vec4<f32>,
    color: vec4<f32>,
    // x: dig progress 0..1 in 10 steps (0 = no cracks).
    crack: vec4<f32>,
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

struct CrackOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_crack(@builtin(vertex_index) vi: u32) -> CrackOut {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    );
    let face = vi / 6u;
    let uv = quad[vi % 6u];
    var p = vec3<f32>(0.0);
    switch face {
        case 0u: { p = vec3<f32>(uv.x, 1.0, uv.y); }
        case 1u: { p = vec3<f32>(uv.y, 0.0, uv.x); }
        case 2u: { p = vec3<f32>(1.0, uv.x, uv.y); }
        case 3u: { p = vec3<f32>(0.0, uv.y, uv.x); }
        case 4u: { p = vec3<f32>(uv.y, uv.x, 1.0); }
        default: { p = vec3<f32>(uv.x, uv.y, 0.0); }
    }
    var out: CrackOut;
    out.clip = outline.view_proj * vec4<f32>(mix(outline.min.xyz, outline.max.xyz, p), 1.0);
    out.uv = uv;
    return out;
}

fn hash2(c: vec2<f32>) -> vec2<f32> {
    let q = vec2<f32>(dot(c, vec2<f32>(127.1, 311.7)), dot(c, vec2<f32>(269.5, 183.3)));
    return fract(sin(q) * 43758.5453);
}

// Distance to the nearest Voronoi cell border (F2 - F1) on a 3x3 grid.
fn border(p: vec2<f32>) -> f32 {
    let cell = floor(p);
    var f1 = 8.0;
    var f2 = 8.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let c = cell + vec2<f32>(f32(x), f32(y));
            let d = distance(p, c + hash2(c));
            if d < f1 { f2 = f1; f1 = d; } else if d < f2 { f2 = d; }
        }
    }
    return f2 - f1;
}

@fragment
fn fs_crack(in: CrackOut) -> @location(0) vec4<f32> {
    let progress = outline.crack.x;
    // 16 texels per block face, like the block textures.
    let t = (floor(in.uv * 16.0) + 0.5) / 16.0;
    let from_center = distance(t, vec2<f32>(0.5)) / 0.7071;
    let lines = border(t * 3.0) < 0.12;
    if progress <= 0.0 || !lines || from_center > progress * 1.1 {
        discard;
    }
    return vec4<f32>(0.0, 0.0, 0.0, 0.35 + 0.4 * progress);
}
