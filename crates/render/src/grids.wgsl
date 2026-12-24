// Moving grids (T4-06): quads meshed in grid space, placed by a model matrix
// per mesh chunk. Positions are relative to the camera's whole-block origin.
// Composed with `terrain/quad-decode.wgsl`.

struct View {
    view_proj: mat4x4<f32>,
    // xyz eye relative to the origin, w daylight 0..1
    eye: vec4<f32>,
    // xyz sky (fog) color, w unused
    sky: vec4<f32>,
    // x fog start, y fog end (blocks)
    fog: vec4<f32>,
}

struct Draw {
    model: mat4x4<f32>,
    // x block light, y sky light (0..15)
    light: vec4<f32>,
    grass: vec4<f32>,
    foliage: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var block_textures: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;
@group(0) @binding(3) var layers: texture_2d<u32>;
@group(1) @binding(0) var<uniform> draw: Draw;

struct GridVertex {
    @builtin(position) clip: vec4<f32>,
    // Camera-relative position.
    @location(0) rel: vec3<f32>,
    // Position in the mesh chunk, for texture coordinates.
    @location(1) local: vec3<f32>,
    @location(2) @interpolate(flat) normal: vec3<f32>,
    @location(3) @interpolate(flat) face: vec3<f32>,
    @location(4) @interpolate(flat) layer: u32,
    @location(5) @interpolate(flat) tint: u32,
}

@vertex
fn vs_main(@builtin(vertex_index) corner: u32, @location(0) quad: vec2<u32>) -> GridVertex {
    let dir = quad.y >> 29u;
    let p = vec3<f32>(quad_position(quad, corner));
    let rel = (draw.model * vec4<f32>(p, 1.0)).xyz;
    var out: GridVertex;
    out.clip = view.view_proj * vec4<f32>(rel, 1.0);
    out.rel = rel;
    out.local = p;
    out.face = NORMALS[dir];
    out.normal = (draw.model * vec4<f32>(NORMALS[dir], 0.0)).xyz;
    let entry = textureLoad(layers, vec2<u32>(dir, quad.y & 65535u), 0).r;
    out.layer = entry & 0x0fffffffu;
    out.tint = entry >> 28u;
    return out;
}

@fragment
fn fs_main(in: GridVertex) -> @location(0) vec4<f32> {
    var uv = vec2<f32>(in.local.x, -in.local.y);
    if (in.face.y != 0.0) {
        uv = in.local.xz;
    } else if (in.face.x != 0.0) {
        uv = vec2<f32>(in.local.z, -in.local.y);
    }
    var color = textureSample(block_textures, block_sampler, uv, in.layer);
    if (in.tint == 1u) {
        color = vec4<f32>(color.rgb * draw.grass.rgb, color.a);
    } else if (in.tint == 2u) {
        color = vec4<f32>(color.rgb * draw.foliage.rgb, color.a);
    } else if (in.tint == 3u) {
        let mask = clamp((1.0 - color.a) * (255.0 / 127.0), 0.0, 1.0);
        color = vec4<f32>(mix(color.rgb, color.rgb * draw.grass.rgb, mask), 1.0);
    }
    if (color.a < 0.5) {
        discard;
    }
    let level = max(draw.light.x, draw.light.y * view.eye.w);
    let brightness = 0.05 + 0.95 * pow(0.8, 15.0 - level);
    // The terrain's per-direction shade, blended for turned faces.
    let n = normalize(in.normal);
    let w = n * n;
    let shade = w.x * 0.6 + w.z * 0.8 + w.y * select(0.5, 1.0, n.y > 0.0);
    let lit = color.rgb * brightness * shade;
    let d = distance(in.rel.xz, view.eye.xz);
    let fog = clamp((d - view.fog.x) / max(view.fog.y - view.fog.x, 1.0), 0.0, 1.0);
    return vec4<f32>(mix(lit, view.sky.rgb, fog), 1.0);
}
