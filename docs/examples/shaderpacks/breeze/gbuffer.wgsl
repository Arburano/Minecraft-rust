// Leaves sway in the wind. The offset depends only on the vertex's world
// position, so the corners that neighbor faces share stay together.
// pack_option(5) is the strength (at most max_displacement, the manifest's).
fn pack_vertex(v: PackVertex) -> PackVaryings {
    var o: PackVaryings;
    o.world = v.world;
    if (v.block_id == 1u) {
        let t = pack_time() * 1.7;
        let phase = v.world.x * 2.1 + v.world.y * 1.3 + v.world.z * 1.7;
        let wind = pack_option(5u) * 0.707;
        o.world = v.world + vec3<f32>(sin(t + phase), 0.0, cos(t * 0.8 + phase)) * wind;
    }
    return o;
}

// G-buffer pass: what the deferred pass needs per pixel.
fn pack_fragment(f: PackFragment) -> PackTargets {
    var t: PackTargets;
    t.colortex1 = vec4<f32>(f.albedo.rgb, 1.0);
    t.colortex2 = vec4<f32>(f.normal, f.sky_light / 15.0);
    t.colortex3 = vec4<f32>(f.block_light / 15.0, 0.0, 0.0, 1.0);
    return t;
}
