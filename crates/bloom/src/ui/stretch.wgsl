// Follows Rune's `CLIP_WGSL`.
struct Slot {
    // Left, top, width and height in clip space.
    @location(0) place: vec4<f32>,
    // The part of the picture to show.
    @location(1) part: vec4<f32>,
    // Opacity, whether the target holds sRGB values, and where in the window the target begins.
    @location(2) look: vec4<f32>,
    // Left, top, width and height in the window's pixels.
    @location(3) rect: vec4<f32>,
    @location(4) radii: vec4<f32>,
    @location(5) clip: vec4<f32>,
    @location(6) fade: vec4<u32>,
    // The hairline's colour, and pixels per point.
    @location(7) line: vec4<u32>,
}

struct Point {
    @builtin(position) at: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) look: vec4<f32>,
    @location(2) @interpolate(flat) rect: vec4<f32>,
    @location(3) @interpolate(flat) radii: vec4<f32>,
    @location(4) @interpolate(flat) clip: vec4<f32>,
    @location(5) @interpolate(flat) fade: vec4<u32>,
    @location(6) @interpolate(flat) line: vec4<u32>,
}

@group(0) @binding(0) var picture_texture: texture_2d<f32>;
@group(0) @binding(1) var picture_sampler: sampler;

@vertex fn corner(@builtin(vertex_index) index: u32, slot: Slot) -> Point {
    let side = vec2(f32(index & 1u), f32(index >> 1u));
    return Point(vec4(slot.place.xy + slot.place.zw * side, 0.0, 1.0), slot.part.xy + slot.part.zw * side, slot.look, slot.rect, slot.radii, slot.clip, slot.fade, slot.line);
}

fn taken(uv: vec2<f32>) -> vec4<f32> { return textureSampleLevel(picture_texture, picture_sampler, uv, 0.0); }

fn shown(rgb_stored: vec3<f32>, alpha: f32, holds_srgb: f32) -> vec4<f32> {
    var rgb = clamp(rgb_stored, vec3(0.0), vec3(1.0));
    if holds_srgb < 0.5 { rgb = select(pow((rgb + 0.055) / 1.055, vec3(2.4)), rgb / 12.92, rgb <= vec3(0.04045)); }
    return vec4(rgb * alpha, alpha);
}

// A cubic B-spline in four samples: a small picture shows no squares when it is enlarged.
@fragment fn behind(point: Point) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(picture_texture));
    let at = point.uv * size - 0.5;
    let f = fract(at);
    let g = 1.0 - f;
    let low = g * g * g / 6.0 + (4.0 - 3.0 * f * f * (2.0 - f)) / 6.0;
    let high = 1.0 - low;
    let near = (floor(at) - 0.5 + (4.0 - 3.0 * f * f * (2.0 - f)) / 6.0 / low) / size;
    let far = (floor(at) + 1.5 + f * f * f / 6.0 / high) / size;
    let sampled = (taken(near) * low.x + taken(vec2(far.x, near.y)) * high.x) * low.y + (taken(vec2(near.x, far.y)) * low.x + taken(far) * high.x) * high.y;
    let alpha = sampled.a * point.look.x;
    return vec4(sampled.rgb * alpha, alpha);
}

// Dark, slow gradients would show steps without the noise.
@fragment fn shade(point: Point) -> @location(0) vec4<f32> {
    let sampled = taken(point.uv);
    let noise = fract(52.982918 * fract(dot(point.at.xy, vec2(0.06711056, 0.00583715)))) - 0.5;
    return shown(sampled.rgb + noise / 255.0, clamp(sampled.a + select(0.0, noise / 255.0, sampled.a < 1.0), 0.0, 1.0) * point.look.x, point.look.y);
}

@fragment fn picture(point: Point) -> @location(0) vec4<f32> {
    let sampled = taken(point.uv);
    let at = point.at.xy + point.look.zw;
    let half = point.rect.zw / 2.0;
    let inside = -sd_rounded(at - point.rect.xy - half, half, point.radii);
    let line = unpack4x8unorm(point.line.x);
    let rgb = mix(sampled.rgb, line.rgb, line.a * clamp(bitcast<f32>(point.line.y) - inside + 0.5, 0.0, 1.0));
    var alpha = sampled.a * point.look.x * clamp(inside + 0.5, 0.0, 1.0);
    if any(point.fade != vec4(0u)) { alpha *= clip_alpha(at, point.clip, point.fade); }
    return shown(rgb, alpha, point.look.y);
}
