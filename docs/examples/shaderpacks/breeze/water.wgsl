// The water: its texture tinted teal and lit by the sky and torches,
// blended over the lit scene behind it.
fn pack_fragment(f: PackFragment) -> PackTargets {
    let sky = f.sky_light / 15.0 * f.daylight;
    let torch = f.block_light / 15.0;
    let light = max(0.2 + 0.8 * sky, torch * torch);
    let tint = vec3<f32>(0.5, 0.9, 1.0);
    var t: PackTargets;
    t.colortex0 = vec4<f32>(f.albedo.rgb * tint * light, f.albedo.a);
    return t;
}
