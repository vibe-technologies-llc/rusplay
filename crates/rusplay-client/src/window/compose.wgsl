struct Rows {
    x: vec4<f32>,
    y: vec4<f32>,
    z: vec4<f32>,
}

struct Params {
    cursor_origin: vec2<i32>,
    cursor_size: vec2<i32>,
    cursor_to_target: Rows,
    target_to_signal: Rows,
    luma: vec4<f32>,
    levels: vec4<f32>,
    transfer: u32,
    dither: u32,
    noise_size: u32,
    bayer_bits: u32,
    overlay_origin: vec2<i32>,
    overlay_size: vec2<i32>,
    indicator_plate_origin: vec2<i32>,
    indicator_plate_size: vec2<i32>,
    indicator_label_origin: vec2<i32>,
    indicator_label_size: vec2<i32>,
    indicator_bar_origin: vec2<i32>,
    indicator_bar_size: vec2<i32>,
    indicator_fill: i32,
    indicator_plate_radius: i32,
    indicator_bar_radius: i32,
    overlay_radius: i32,
}

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var cursor: texture_2d<f32>;
@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var noise: texture_2d<f32>;
@group(0) @binding(4) var overlay: texture_2d<f32>;
@group(0) @binding(5) var indicator_label: texture_2d<f32>;

const TRANSFER_LINEAR: u32 = 0u;
const TRANSFER_SRGB: u32 = 1u;
const TRANSFER_BT709: u32 = 2u;
const TRANSFER_GAMMA22: u32 = 3u;
const TRANSFER_PQ: u32 = 4u;
const TRANSFER_HLG: u32 = 5u;
const TRANSFER_EXTENDED_LINEAR: u32 = 6u;

const OVERLAY_PLATE: f32 = 0.62;
const INDICATOR_PLATE: f32 = 0.72;
const INDICATOR_TRACK: f32 = 0.2;
const TEXT_CONTRAST: f32 = 1.6;

const DITHER_ORDERED: u32 = 1u;
const DITHER_BLUE_NOISE: u32 = 2u;

const PQ_M1: f32 = 0.1593017578125;
const PQ_M2: f32 = 78.84375;
const PQ_C1: f32 = 0.8359375;
const PQ_C2: f32 = 18.8515625;
const PQ_C3: f32 = 18.6875;

const HLG_A: f32 = 0.17883277;
const HLG_B: f32 = 0.28466892;
const HLG_C: f32 = 0.55991073;

fn apply(m: Rows, v: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(m.x.xyz, v), dot(m.y.xyz, v), dot(m.z.xyz, v));
}

fn srgb_oetf(x: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(x, vec3<f32>(1.0 / 2.4)) - 0.055, x * 12.92, x <= vec3<f32>(0.0031308));
}

fn bt709_oetf(x: vec3<f32>) -> vec3<f32> {
    return select(1.099 * pow(x, vec3<f32>(0.45)) - 0.099, x * 4.5, x < vec3<f32>(0.018));
}

fn pq_oetf(normalized: vec3<f32>) -> vec3<f32> {
    let power = pow(normalized, vec3<f32>(PQ_M1));
    return pow((PQ_C1 + PQ_C2 * power) / (1.0 + PQ_C3 * power), vec3<f32>(PQ_M2));
}

fn hlg_oetf(scene: vec3<f32>) -> vec3<f32> {
    let curve = HLG_A * log(max(12.0 * scene - HLG_B, vec3<f32>(1e-6))) + HLG_C;
    return select(curve, sqrt(3.0 * scene), scene <= vec3<f32>(1.0 / 12.0));
}

fn hlg_encode(display: vec3<f32>) -> vec3<f32> {
    let luminance = dot(params.luma.xyz, display);
    if luminance <= 0.0 {
        return vec3<f32>(0.0);
    }
    let scene = clamp(display * pow(luminance, params.levels.y), vec3<f32>(0.0), vec3<f32>(1.0));
    return hlg_oetf(scene);
}

fn encode(light: vec3<f32>) -> vec3<f32> {
    let signal = apply(params.target_to_signal, light);
    let unit = clamp(signal, vec3<f32>(0.0), vec3<f32>(1.0));

    switch params.transfer {
        case TRANSFER_SRGB: {
            return srgb_oetf(unit);
        }
        case TRANSFER_BT709: {
            return bt709_oetf(unit);
        }
        case TRANSFER_GAMMA22: {
            return pow(unit, vec3<f32>(1.0 / 2.2));
        }
        case TRANSFER_PQ: {
            return pq_oetf(clamp(signal * params.levels.x, vec3<f32>(0.0), vec3<f32>(1.0)));
        }
        case TRANSFER_HLG: {
            return hlg_encode(max(signal * params.levels.x, vec3<f32>(0.0)));
        }
        case TRANSFER_EXTENDED_LINEAR: {
            return signal * params.levels.x;
        }
        default: {
            return unit;
        }
    }
}

fn bayer_threshold(pixel: vec2<u32>) -> f32 {
    var rank = 0u;
    for (var bit = 0u; bit < params.bayer_bits; bit++) {
        let x_bit = (pixel.x >> bit) & 1u;
        let y_bit = (pixel.y >> bit) & 1u;
        rank = (rank << 2u) | (((x_bit ^ y_bit) << 1u) | y_bit);
    }
    return (f32(rank) + 0.5) / f32(1u << (2u * params.bayer_bits));
}

fn threshold(pixel: vec2<u32>) -> f32 {
    switch params.dither {
        case DITHER_ORDERED: {
            return bayer_threshold(pixel);
        }
        case DITHER_BLUE_NOISE: {
            return textureLoad(noise, vec2<i32>(pixel % params.noise_size), 0).r;
        }
        default: {
            return 0.5;
        }
    }
}

fn quantize(encoded: vec3<f32>, pixel: vec2<u32>) -> vec3<f32> {
    if params.dither == 0u {
        return encoded;
    }
    let steps = params.levels.z;
    let code = floor(clamp(encoded, vec3<f32>(0.0), vec3<f32>(1.0)) * steps + threshold(pixel));
    return min(code, vec3<f32>(steps)) / steps;
}

fn with_cursor(pixel: vec2<i32>, below: vec3<f32>) -> vec3<f32> {
    let local = pixel - params.cursor_origin;
    let inside = all(local >= vec2<i32>(0)) && all(local < params.cursor_size);

    if !inside {
        return below;
    }

    let over = textureLoad(cursor, local, 0);
    let coverage = clamp(over.a, 0.0, 1.0);
    return apply(params.cursor_to_target, max(over.rgb, vec3<f32>(0.0))) + below * (1.0 - coverage);
}

fn within(local: vec2<i32>, size: vec2<i32>) -> bool {
    return all(local >= vec2<i32>(0)) && all(local < size);
}

fn rounded(pixel: vec2<i32>, origin: vec2<i32>, size: vec2<i32>, radius: i32) -> f32 {
    if !within(pixel - origin, size) {
        return 0.0;
    }

    let half = vec2<f32>(size) * 0.5;
    let corner = min(f32(radius), min(half.x, half.y));
    let offset = abs(vec2<f32>(pixel - origin) + 0.5 - half) - half + corner;
    let distance = length(max(offset, vec2<f32>(0.0))) + min(max(offset.x, offset.y), 0.0) - corner;
    return clamp(0.5 - distance, 0.0, 1.0);
}

fn ink(coverage: f32) -> f32 {
    return pow(clamp(coverage, 0.0, 1.0), TEXT_CONTRAST);
}

fn with_overlay(pixel: vec2<i32>, below: vec3<f32>) -> vec3<f32> {
    let plate = rounded(pixel, params.overlay_origin, params.overlay_size, params.overlay_radius);

    if plate <= 0.0 {
        return below;
    }

    let dimmed = below * (1.0 - OVERLAY_PLATE * plate);
    let coverage = textureLoad(overlay, pixel - params.overlay_origin, 0).r;
    return mix(dimmed, vec3<f32>(1.0), ink(coverage));
}

fn with_indicator(pixel: vec2<i32>, below: vec3<f32>) -> vec3<f32> {
    let plate = rounded(
        pixel,
        params.indicator_plate_origin,
        params.indicator_plate_size,
        params.indicator_plate_radius,
    );

    if plate <= 0.0 {
        return below;
    }

    var light = below * (1.0 - INDICATOR_PLATE * plate);

    let label = pixel - params.indicator_label_origin;
    if within(label, params.indicator_label_size) {
        light = mix(light, vec3<f32>(1.0), ink(textureLoad(indicator_label, label, 0).r));
    }

    let track = rounded(
        pixel,
        params.indicator_bar_origin,
        params.indicator_bar_size,
        params.indicator_bar_radius,
    );
    let filled = rounded(
        pixel,
        params.indicator_bar_origin,
        vec2<i32>(params.indicator_fill, params.indicator_bar_size.y),
        params.indicator_bar_radius,
    );
    light = mix(light, vec3<f32>(1.0), INDICATOR_TRACK * track);
    return mix(light, vec3<f32>(1.0), filled);
}

fn composed(pixel: vec2<i32>) -> vec3<f32> {
    let below = textureLoad(picture, pixel, 0).rgb;
    return with_indicator(pixel, with_overlay(pixel, with_cursor(pixel, below)));
}

@vertex
fn cover(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn compose(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let encoded = encode(composed(pixel));
    return vec4<f32>(quantize(encoded, vec2<u32>(pixel)), 1.0);
}
