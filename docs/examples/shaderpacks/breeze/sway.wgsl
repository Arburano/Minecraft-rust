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
