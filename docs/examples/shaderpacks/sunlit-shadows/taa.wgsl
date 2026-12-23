// Temporal anti-aliasing: the jittered frames blend into colortex0 and are
// kept in colortex4 (a history target). The last result is found by reprojecting this pixel's
// world position with the previous frame's matrix, and clamped to the
// colors around the pixel now, so moving things do not leave trails.
// pack_option(4) is the weight of the history.
fn pack_fullscreen(uv: vec2<f32>) -> PackTargets {
    var t: PackTargets;
    let px = pack_pixel(uv);
    let size = vec2<i32>(pack_frame.viewport.xy);
    let current = textureLoad(colortex0, px, 0).rgb;
    var lo = current;
    var hi = current;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let q = clamp(px + vec2<i32>(x, y), vec2<i32>(0), size - vec2<i32>(1));
            let c = textureLoad(colortex0, q, 0).rgb;
            lo = min(lo, c);
            hi = max(hi, c);
        }
    }
    let depth = textureLoad(depth0, px, 0);
    let at = uv - pack_frame.jitter.xy * vec2<f32>(0.5, -0.5);
    let world = pack_world_at(at, depth);
    let prev = pack_frame.prev_view_proj * vec4<f32>(world, 1.0);
    let prev_uv = prev.xy / prev.w * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5, 0.5);
    var weight = pack_option(4u);
    if (pack_frame.frame.x < 0.5 || any(prev_uv < vec2<f32>(0.0)) || any(prev_uv > vec2<f32>(1.0))) {
        weight = 0.0;
    }
    let history = clamp(textureSample(colortex4, pack_sampler, prev_uv).rgb, lo, hi);
    let resolved = vec4<f32>(mix(current, history, weight), 1.0);
    t.colortex0 = resolved;
    t.colortex4 = resolved;
    return t;
}
