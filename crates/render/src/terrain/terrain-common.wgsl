// Terrain shader shared by paths B (vertex pulling) and C (instancing).
// Quad: low word x 0-5, y 6-11, z 12-17, w 18-23, h 24-29 (batch coordinates
// modulo 64, a stored 0 in a max-corner field means 64); high word block
// state id 0-15, face direction 29-31 (Up, Down, +X, -X, +Z, -Z).

struct Camera {
    view_proj: mat4x4<f32>,
    // xyz camera position, w daylight 0..1
    position: vec4<f32>,
    // x fog start, y fog end (blocks), z flags (1 smooth light, 2 ambient
    // occlusion; T1-36, T1-48), w brightness 0..1 (T1-48)
    fog: vec4<f32>,
    sky: vec4<f32>,
    // Camera-relative drawing (T4-07): projection × view with the eye
    // relative to `origin`, a whole block near the eye. Vertices subtract
    // `origin` in integers, so precision does not depend on the distance
    // from the world origin. `view_proj` above stays absolute for packs.
    view_proj_rel: mat4x4<f32>,
    origin: vec4<i32>,
}

@group(0) @binding(0) var<uniform> camera: Camera;
// Per render batch slot: world origin of the 64³ batch in blocks.
@group(0) @binding(1) var<uniform> batches: array<vec4<i32>, 4096>;
@group(0) @binding(2) var block_textures: texture_2d_array<f32>;
@group(0) @binding(3) var block_sampler: sampler;
// x = face direction, y = block state id -> texture layer (bits 0-27) and
// biome tint kind (bits 28-29: 0 none, 1 grass, 2 foliage, 3 grass where the
// texel's alpha marks an overlay; T1-46).
@group(0) @binding(4) var layers: texture_2d<u32>;
// 16³ light bricks; texel = block | sky << 4. Brick axes: (x, z, y).
@group(0) @binding(5) var light_atlas: texture_3d<u32>;
// Per section (toroidal 64 x 32 x 64): bit 31 = brick slot, else uniform light.
@group(0) @binding(6) var light_index: texture_3d<u32>;
// Biome tints per block column (T1-46): layer 0 grass, layer 1 foliage,
// toroidal over world x, z.
@group(0) @binding(8) var tint_atlas: texture_2d_array<f32>;
const TINT_ATLAS = 1024;

struct VertexOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    // Position relative to `camera.origin` (T4-07): precise at any distance.
    @location(8) rel: vec3<f32>,
    @location(1) @interpolate(flat) normal: vec3<f32>,
    @location(2) @interpolate(flat) layer: u32,
    @location(3) @interpolate(flat) tint: u32,
}

const PLANE_AXIS = array<u32, 6>(1u, 1u, 0u, 0u, 2u, 2u);
const W_AXIS = array<u32, 6>(0u, 0u, 1u, 1u, 0u, 0u);
const H_AXIS = array<u32, 6>(2u, 2u, 2u, 2u, 1u, 1u);
// Bit per axis: the field stores a max corner (0 means 64).
const MAX_CORNER = array<u32, 6>(2u, 1u, 3u, 0u, 5u, 0u);
const W_MAX = array<bool, 6>(false, true, true, false, true, false);
const NORMALS = array<vec3<f32>, 6>(
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, -1.0, 0.0),
    vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(-1.0, 0.0, 0.0),
    vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, -1.0),
);

fn get_component(v: vec3<u32>, idx: u32) -> u32 {
    return select(select(v.z, v.y, idx == 1u), v.x, idx == 0u);
}

fn set_component_by_axes(pa: u32, p_val: u32, wa: u32, w_val: u32, h_val: u32, axis: u32) -> u32 {
    return select(select(h_val, w_val, wa == axis), p_val, pa == axis);
}

fn terrain_vertex(quad: vec2<u32>, corner: u32, slot: u32) -> VertexOutput {
    let dir = quad.y >> 29u;
    var a = vec3<u32>(quad.x & 63u, (quad.x >> 6u) & 63u, (quad.x >> 12u) & 63u);
    let wide = (quad.x >> 18u) & 63u;
    let high = (quad.x >> 24u) & 63u;
    let mc = MAX_CORNER[dir];
    if (a.x == 0u && (mc & 1u) != 0u) {
        a.x = 64u;
    }
    if (a.y == 0u && (mc & 2u) != 0u) {
        a.y = 64u;
    }
    if (a.z == 0u && (mc & 4u) != 0u) {
        a.z = 64u;
    }
    let pa = PLANE_AXIS[dir];
    let wa = W_AXIS[dir];
    let ha = H_AXIS[dir];
    let a_wa = get_component(a, wa);
    var u0 = a_wa;
    if (W_MAX[dir]) {
        u0 = a_wa - wide;
    }
    let plane_val = get_component(a, pa);
    let w_val = u0 + (corner & 1u) * wide;
    let h_val = get_component(a, ha) + (corner >> 1u) * high;
    let px = set_component_by_axes(pa, plane_val, wa, w_val, h_val, 0u);
    let py = set_component_by_axes(pa, plane_val, wa, w_val, h_val, 1u);
    let pz = set_component_by_axes(pa, plane_val, wa, w_val, h_val, 2u);
    let p = vec3<u32>(px, py, pz);
    let world = vec3<f32>(batches[slot].xyz) + vec3<f32>(p);
    let rel = vec3<f32>(batches[slot].xyz - camera.origin.xyz) + vec3<f32>(p);
    var out: VertexOutput;
    out.clip = camera.view_proj_rel * vec4<f32>(rel, 1.0);
    out.world = world;
    out.rel = rel;
    out.normal = NORMALS[dir];
    let entry = textureLoad(layers, vec2<u32>(dir, quad.y & 65535u), 0).r;
    out.layer = entry & 0x0fffffffu;
    out.tint = entry >> 28u;
    return out;
}

/// The texture color with the biome tint of the block column (T1-46):
/// tinted layers are stored gray. Kind 3 tints only the overlay, whose
/// coverage the texel's alpha carries (255 none … 128 full).
fn biome_tint(color: vec4<f32>, kind: u32, world: vec3<f32>, normal: vec3<f32>) -> vec4<f32> {
    return biome_tint_at(color, kind, vec2<i32>(floor(world.xz - normal.xz * 0.5)));
}

/// The block cell holding camera-relative position `rel` (T4-07).
fn rel_cell(rel: vec3<f32>) -> vec3<i32> {
    return camera.origin.xyz + vec3<i32>(floor(rel));
}

/// [`biome_tint`] for the block column `cell` (x, z).
fn biome_tint_at(color: vec4<f32>, kind: u32, cell: vec2<i32>) -> vec4<f32> {
    if (kind == 0u) {
        return color;
    }
    let idx = ((cell % TINT_ATLAS) + TINT_ATLAS) % TINT_ATLAS;
    let tint = textureLoad(tint_atlas, idx, select(0, 1, kind == 2u), 0).rgb;
    if (kind == 3u) {
        let mask = clamp((1.0 - color.a) * (255.0 / 127.0), 0.0, 1.0);
        return vec4<f32>(mix(color.rgb, color.rgb * tint, mask), 1.0);
    }
    return vec4<f32>(color.rgb * tint, color.a);
}

fn light_at(cell: vec3<i32>) -> vec2<f32> {
    let section = cell >> vec3<u32>(4u);
    let dims = vec3<i32>(80, 32, 80);
    let idx = ((section % dims) + dims) % dims;
    let entry = textureLoad(light_index, idx, 0).r;
    var v = entry & 255u;
    if ((entry & 0x80000000u) != 0u) {
        let s = entry & 0x7fffffffu;
        let origin = vec3<u32>(s % 32u, (s / 32u) % 32u, s / 1024u) * 16u;
        let l = vec3<u32>(cell & vec3<i32>(15));
        v = textureLoad(light_atlas, origin + vec3<u32>(l.x, l.z, l.y), 0).r;
    }
    return vec2<f32>(f32(v & 15u), f32(v >> 4u));
}

// Pack uniform (shader packs, ADR-0014): 8 option values and the time.
struct PackParams {
    options: array<vec4<f32>, 2>,
    time: vec4<f32>,
}
@group(0) @binding(7) var<uniform> pack_params: PackParams;

/// Value of pack option `i` (0..7).
fn pack_option(i: u32) -> f32 {
    return pack_params.options[i / 4u][i % 4u];
}

/// Seconds since the world opened.
fn pack_time() -> f32 {
    return pack_params.time.x;
}

/// What the surface hook gets for one fragment.
struct Surface {
    albedo: vec4<f32>,
    normal: vec3<f32>,
    world: vec3<f32>,
    block_light: f32,
    sky_light: f32,
    daylight: f32,
}

/// Texture coordinates of a face fragment (world-aligned, one tile per block).
fn terrain_uv(n: vec3<f32>, world: vec3<f32>) -> vec2<f32> {
    if (n.y != 0.0) {
        return world.xz;
    } else if (n.x != 0.0) {
        return vec2<f32>(world.z, -world.y);
    }
    return vec2<f32>(world.x, -world.y);
}

// Brightness of a face corner by its ambient occlusion level (0 = both
// sides covered, 3 = open).
const AO_CURVE = array<f32, 4>(0.55, 0.7, 0.85, 1.0);

/// Smooth light and ambient occlusion of a face fragment (T1-36,
/// `docs/architecture/lighting.md`, "Smooth light and AO"): returns block
/// light, sky light and the AO factor.
///
/// Each corner of the face's cell takes the average light of the four cells
/// of the layer in front of the face that meet at that corner, and an AO
/// level from how many of them are covered (the classic per-vertex scheme);
/// the fragment blends the four corners bilinearly. A cell counts as covered
/// when its light is 0 while the face's own front cell has 2 or more: an
/// open cell next to it would have at least 1. Covered cells are left out of
/// the average, and a corner whose two sides are both covered ignores its
/// diagonal. Faces in the dark (front light < 2) get no occlusion.
fn smooth_light(world: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    return smooth_light_rel(world - vec3<f32>(camera.origin.xyz), n);
}

/// [`smooth_light`] of a camera-relative position (T4-07): what the
/// built-in look uses, precise far from the world origin.
fn smooth_light_rel(rel: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let front = rel + n * 0.5;
    let c = rel_cell(front);
    // Tangent axes of the face plane and the position within the cell.
    var t1 = vec3<i32>(1, 0, 0);
    var t2 = vec3<i32>(0, 0, 1);
    var f = vec2<f32>(fract(front.x), fract(front.z));
    if (n.x != 0.0) {
        t1 = vec3<i32>(0, 0, 1);
        t2 = vec3<i32>(0, 1, 0);
        f = vec2<f32>(fract(front.z), fract(front.y));
    } else if (n.z != 0.0) {
        t1 = vec3<i32>(1, 0, 0);
        t2 = vec3<i32>(0, 1, 0);
        f = vec2<f32>(fract(front.x), fract(front.y));
    }
    let center = light_at(c);
    let lit = max(center.x, center.y) >= 2.0;
    var v: array<vec2<f32>, 9>;
    var covered: array<bool, 9>;
    for (var j = 0; j < 3; j++) {
        for (var i = 0; i < 3; i++) {
            let l = light_at(c + t1 * (i - 1) + t2 * (j - 1));
            v[j * 3 + i] = l;
            covered[j * 3 + i] = lit && l.x == 0.0 && l.y == 0.0;
        }
    }
    covered[4] = false;
    var light: array<vec2<f32>, 4>;
    var ao: array<f32, 4>;
    for (var k = 0; k < 4; k++) {
        let si = (k & 1) * 2;
        let sj = (k >> 1u) * 2;
        let side1 = covered[3 + si];
        let side2 = covered[sj * 3 + 1];
        let diag = covered[sj * 3 + si] || (side1 && side2);
        var sum = v[4];
        var count = 1.0;
        if (!side1) {
            sum += v[3 + si];
            count += 1.0;
        }
        if (!side2) {
            sum += v[sj * 3 + 1];
            count += 1.0;
        }
        if (!diag) {
            sum += v[sj * 3 + si];
            count += 1.0;
        }
        light[k] = sum / count;
        var level = 3 - select(0, 1, side1) - select(0, 1, side2) - select(0, 1, covered[sj * 3 + si]);
        if (side1 && side2) {
            level = 0;
        }
        ao[k] = AO_CURVE[level];
    }
    let l = mix(mix(light[0], light[1], f.x), mix(light[2], light[3], f.x), f.y);
    let a = mix(mix(ao[0], ao[1], f.x), mix(ao[2], ao[3], f.x), f.y);
    return vec3<f32>(l, a);
}

/// Lit and fogged color of a face fragment with albedo `color`.
fn terrain_shade(in: VertexOutput, color: vec4<f32>) -> vec3<f32> {
    let n = in.normal;
    let flags = u32(camera.fog.z + 0.5);
    var light = vec3<f32>(0.0, 0.0, 1.0);
    if ((flags & 3u) != 0u) {
        light = smooth_light_rel(in.rel, n);
    }
    if ((flags & 1u) == 0u) {
        // The cell in front of the face holds the light that reaches it.
        light = vec3<f32>(light_at(rel_cell(in.rel + n * 0.5)), light.z);
    }
    if ((flags & 2u) == 0u) {
        light.z = 1.0;
    }
    // Brightness (T1-48): lifts dark levels towards full, 0 = unchanged.
    let b = camera.fog.w;
    if (b > 0.0) {
        let lifted = 15.0 * (vec2<f32>(1.0) - pow(vec2<f32>(1.0) - light.xy / 15.0, vec2<f32>(3.0)));
        light = vec3<f32>(mix(light.xy, lifted, b * 0.6), light.z);
    }
    var s: Surface;
    s.albedo = color;
    s.normal = n;
    s.world = in.world;
    s.block_light = light.x;
    s.sky_light = light.y;
    s.daylight = camera.position.w;
    let rgb = pack_surface(s) * light.z;
    return pack_fog(rgb, in.world, camera.position.xyz, camera.sky.rgb, camera.fog.x, camera.fog.y);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let color = biome_tint_at(
        textureSample(block_textures, block_sampler, terrain_uv(in.normal, in.rel), in.layer),
        in.tint, rel_cell(in.rel - in.normal * 0.5).xz,
    );
    if (color.a < 0.5) {
        discard;
    }
    return vec4<f32>(terrain_shade(in, color), 1.0);
}

/// The translucent layer (water, T1-41): blended over the opaque terrain
/// with the texture's alpha.
@fragment
fn fs_translucent(in: VertexOutput) -> @location(0) vec4<f32> {
    let color = biome_tint_at(
        textureSample(block_textures, block_sampler, terrain_uv(in.normal, in.rel), in.layer),
        in.tint, rel_cell(in.rel - in.normal * 0.5).xz,
    );
    if (color.a < 1.0 / 255.0) {
        discard;
    }
    return vec4<f32>(terrain_shade(in, color), color.a);
}
