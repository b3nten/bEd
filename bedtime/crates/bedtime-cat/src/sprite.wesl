import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::color_operations::{linear_to_srgb, srgb_to_linear};

struct SpritePass {
    unused: f32,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(0) @binding(2) var<uniform> settings: SpritePass;

// A twilight ramp for the grey tabby. Keep the chroma of custom coats,
// the pink ears and the gold in the eyes, but step their lighting too.
fn palette(rgb: vec3<f32>) -> vec3<f32> {
    let value = max(rgb.r, max(rgb.g, rgb.b));
    let shade = floor(value * 6.0 + 0.5) / 6.0;
    let dark = vec3<f32>(0.115, 0.095, 0.19);
    let light = vec3<f32>(1.0, 0.94, 0.83);
    let grey = mix(dark, light, shade) + vec3<f32>(0.0, 0.06, 0.15) * (1.0 - abs(2.0 * shade - 1.0));
    let chroma = value - min(rgb.r, min(rgb.g, rgb.b));
    let tinted = rgb * (shade / max(value, 0.01));
    return mix(grey, tinted, smoothstep(0.04, 0.18, chroma));
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.position.xy);
    let pixel = textureLoad(source, p, 0);
    // Use MSAA coverage to choose whole sprite pixels. A four-connected
    // border keeps the tips of the ears and tail sharp. All output is
    // opaque or clear, so egui needs no gamma-space alpha correction.
    if pixel.a < 0.5 {
        let dx = vec2<i32>(1, 0);
        let dy = vec2<i32>(0, 1);
        let horizontal = max(textureLoad(source, p - dx, 0).a, textureLoad(source, p + dx, 0).a);
        let vertical = max(textureLoad(source, p - dy, 0).a, textureLoad(source, p + dy, 0).a);
        if max(horizontal, vertical) < 0.5 { return vec4<f32>(0.0); }
        return vec4<f32>(srgb_to_linear(vec3<f32>(0.075, 0.055, 0.13)), 1.0);
    }
    let rgb = linear_to_srgb(clamp(pixel.rgb / pixel.a, vec3<f32>(0.0), vec3<f32>(1.0)));
    return vec4<f32>(srgb_to_linear(palette(rgb)), 1.0);
}
