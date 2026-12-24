// Decoding of an 8-byte quad (terrain and moving grids): low word x 0-5,
// y 6-11, z 12-17, w 18-23, h 24-29 (a stored 0 in a max-corner field
// means 64); high word block state id 0-15, face direction 29-31.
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

/// Corner `corner` (0..3) of a quad in batch coordinates.
fn quad_position(quad: vec2<u32>, corner: u32) -> vec3<u32> {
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
    return vec3<u32>(px, py, pz);
}
