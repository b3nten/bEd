// Per-panel angelcore halo shader for Celeste chat panels.
// Renders a domain-warped ethereal halo veil, luminous crescent arc, delicate
// 4-point celestial glints, and subtle 4x4 Bayer dithering + CRT scanlines.

struct Halo {
    resolution: vec2<f32>,
    time: f32,
    intensity: f32,
    // 1=thinking, 2=tool, 3=streaming, 4=compacting, 5=approval, 6=error
    mood: f32,
    scale: f32,
    _pad: vec2<f32>,
    color_a: vec4<f32>,
    color_b: vec4<f32>,
    color_glint: vec4<f32>,
}

@group(0) @binding(0) var<uniform> halo: Halo;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn halo_vertex(@builtin(vertex_index) index: u32) -> VertexOut {
    let uv = vec2<f32>(f32(index >> 1u), f32(index & 1u)) * 2.0;
    return VertexOut(
        vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0),
        uv,
    );
}

fn hash21(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2<f32>(123.34, 456.21));
    q += dot(q, q + 45.32);
    return fract(q.x * q.y);
}

fn noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fbm(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var sum = 0.0;
    var amp = 0.52;
    let rot = mat2x2<f32>(0.80, -0.60, 0.60, 0.80);
    for (var i = 0; i < 4; i++) {
        sum += amp * noise(p);
        p = rot * p * 2.05 + vec2<f32>(1.7, 3.1);
        amp *= 0.5;
    }
    return sum;
}

// 4x4 Bayer ordered dithering threshold in [0, 1).
fn bayer4(cell: vec2<u32>) -> f32 {
    let x = cell.x & 3u;
    let y = cell.y & 3u;
    let idx = y * 4u + x;
    var m = 0.0;
    switch idx {
        case 0u: { m = 0.0; }
        case 1u: { m = 8.0; }
        case 2u: { m = 2.0; }
        case 3u: { m = 10.0; }
        case 4u: { m = 12.0; }
        case 5u: { m = 4.0; }
        case 6u: { m = 14.0; }
        case 7u: { m = 6.0; }
        case 8u: { m = 3.0; }
        case 9u: { m = 11.0; }
        case 10u: { m = 1.0; }
        case 11u: { m = 9.0; }
        case 12u: { m = 15.0; }
        case 13u: { m = 7.0; }
        case 14u: { m = 13.0; }
        default: { m = 5.0; }
    }
    return (m + 0.5) / 16.0;
}

fn star_glint(uv: vec2<f32>, center: vec2<f32>, aspect: f32, size: f32) -> f32 {
    let d = vec2<f32>((uv.x - center.x) * aspect, uv.y - center.y);
    let dist = length(d);
    let rays = (size * 0.00045) / (abs(d.x) * abs(d.y) + size * 0.00032);
    let core = exp(-dist * dist / (size * size * 0.0018));
    let falloff = exp(-dist * 10.0 / max(size, 0.25));
    return clamp((rays * 0.28 + core * 0.85) * falloff, 0.0, 1.0);
}

@fragment
fn halo_fragment(in: VertexOut) -> @location(0) vec4<f32> {
    if halo.intensity <= 0.001 {
        return vec4<f32>(0.0);
    }

    let res = max(halo.resolution, vec2<f32>(1.0));
    let aspect = res.x / res.y;

    // Subtle pixel grid for crisp angelcore/CRT texture without looking blocky.
    let cell_px = max(1.0, round(halo.scale * 1.5));
    let cell = vec2<u32>(floor(in.position.xy / cell_px));
    let uv = (vec2<f32>(cell) * cell_px + cell_px * 0.5) / res;

    let t = halo.time;
    let is_tool = abs(halo.mood - 2.0) < 0.5;
    let is_stream = abs(halo.mood - 3.0) < 0.5;
    let is_compact = abs(halo.mood - 4.0) < 0.5;
    let is_approval = abs(halo.mood - 5.0) < 0.5;
    let is_error = abs(halo.mood - 6.0) < 0.5;

    // Speed & drift tuned per state.
    let speed = select(0.24, 0.42, is_tool || is_stream);
    let drift_x = select(t * speed * 0.55, -t * speed * 0.8, is_tool);
    let warp_t = t * speed;

    // Domain-warped fBM veil: genuine billowing fluid distortion.
    let p = vec2<f32>(uv.x * max(aspect * 0.55, 1.8) + drift_x, uv.y * 2.1);
    let q = vec2<f32>(
        fbm(p + vec2<f32>(warp_t * 0.45, -warp_t * 0.25)),
        fbm(p + vec2<f32>(-warp_t * 0.35 + 5.2, warp_t * 0.40 + 1.3)),
    );
    let r = vec2<f32>(
        fbm(p + q * 1.65 + vec2<f32>(1.7, 9.2) + warp_t * 0.25),
        fbm(p + q * 1.45 + vec2<f32>(8.3, 2.8) - warp_t * 0.20),
    );
    let veil = fbm(p + r * 1.35);

    // Sweeping angelcore halo arc anchored above the top edge, reaching deeper into the panel.
    let arc_center = vec2<f32>(0.5 + sin(t * 0.25) * 0.06, -0.42);
    let arc_delta = vec2<f32>((uv.x - arc_center.x) * min(aspect * 0.42, 1.85), uv.y - arc_center.y);
    let arc_radius = 0.88 + (q.x - 0.5) * 0.18 + select(0.0, sin(t * 2.2) * 0.03, is_approval);
    let arc_dist = abs(length(arc_delta) - arc_radius);
    let arc_width = select(0.24, 0.28, is_approval);
    let halo_arc = exp(-pow(arc_dist / arc_width, 2.0)) * (0.50 + 0.65 * veil);

    // Subtle harmonic ripples drifting gently deeper into the panel.
    let wave = 0.5 + 0.5 * sin(uv.x * 9.5 + q.y * 4.8 - t * select(1.2, 2.4, is_approval || is_tool));
    let crown = exp(-uv.y * 2.1) * (0.35 + 0.65 * veil) * (0.72 + 0.28 * wave);

    // Error state adds crisp horizontal scanline glitch pulses.
    var glitch = 0.0;
    if is_error {
        let band = hash21(vec2<f32>(floor(uv.y * 28.0), floor(t * 9.0)));
        glitch = step(0.84, band) * exp(-uv.y * 2.4) * 0.35;
    }

    // Compacting pulls gently inward toward center.
    var field = max(halo_arc * 0.82, crown * 0.72) + glitch;
    if is_compact {
        let inward = 0.5 + 0.5 * sin(abs(uv.x - 0.5) * 14.0 + t * 2.6);
        field *= 0.72 + 0.38 * inward;
    }

    // Smooth vertical fade that reaches 0 cleanly before the bottom of the band (zero seam).
    let fade_y = pow(smoothstep(0.98, 0.0, uv.y), 1.55);
    let fade_x = smoothstep(0.0, 0.08, uv.x) * smoothstep(1.0, 0.92, uv.x);
    let breath = select(
        0.88 + 0.12 * sin(t * 1.05),
        0.68 + 0.32 * (0.5 + 0.5 * sin(t * 2.8)),
        is_approval,
    );
    var energy = field * fade_y * (0.55 + 0.45 * fade_x) * breath;

    // Delicate 4-point star glints drifting across the upper halo arc.
    var glints = 0.0;
    if !is_error {
        let s1_pos = vec2<f32>(0.24 + sin(t * 0.31) * 0.04, 0.18 + cos(t * 0.43) * 0.06);
        let s2_pos = vec2<f32>(0.53 + cos(t * 0.27) * 0.05, 0.28 + sin(t * 0.37) * 0.07);
        let s3_pos = vec2<f32>(0.78 + sin(t * 0.35 + 1.4) * 0.04, 0.17 + cos(t * 0.29) * 0.06);
        let tw1 = pow(0.5 + 0.5 * sin(t * 1.9 + 0.4), 3.0);
        let tw2 = pow(0.5 + 0.5 * sin(t * 1.5 + 2.3), 3.0);
        let tw3 = pow(0.5 + 0.5 * sin(t * 2.2 + 4.1), 3.0);
        glints += star_glint(uv, s1_pos, aspect, 0.62) * tw1;
        glints += star_glint(uv, s2_pos, aspect, 0.78) * tw2;
        glints += star_glint(uv, s3_pos, aspect, 0.58) * tw3;
        glints *= fade_y * 0.38;
    }

    // Color blend across the warped field: plum/cerulean base -> rose-pearl/silver core.
    let blend = clamp(veil * 0.75 + halo_arc * 0.55, 0.0, 1.0);
    var rgb = mix(halo.color_a.rgb, halo.color_b.rgb, blend);
    rgb = mix(rgb, halo.color_glint.rgb, clamp(glints * 1.2 + pow(halo_arc, 3.0) * 0.26, 0.0, 1.0));

    // Subtle CRT scanline + 4x4 Bayer ordered dithering (angelcore signature).
    let scan = 0.90 + 0.10 * f32(cell.y & 1u);
    let dither = bayer4(cell);

    // Sweet-spot atmospheric alpha: visible even on translucent windows while keeping text crisp.
    let max_alpha = select(0.11, 0.18, is_approval);
    let raw_alpha = clamp((energy * max_alpha + glints * 0.22) * halo.intensity * scan, 0.0, 0.25);

    // Soft Bayer dithering for crisp dithered falloff without banding.
    let levels = 12.0;
    let dithered_alpha = floor(raw_alpha * levels + dither * 0.85) / levels;
    let alpha = mix(raw_alpha, dithered_alpha, 0.55);

    // Calibrated gamma compensation on premultiplied RGB for Rgba8UnormSrgb.
    let premul = pow(alpha, 1.50);
    return vec4<f32>(max(rgb, vec3<f32>(0.0)) * premul, alpha);
}
