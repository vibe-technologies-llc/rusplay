struct Shaping {
    antiringing: f32,
    stages: u32,
    sigmoid_center: f32,
    sigmoid_slope: f32,
    sigmoid_offset: f32,
    sigmoid_scale: f32,
    white_over_pq_peak: f32,
    pq_peak_over_white: f32,
}

const SIGMOIDIZE_INPUT: u32 = 1u;
const UNSIGMOIDIZE_OUTPUT: u32 = 2u;
const PQ_ENCODE_INPUT: u32 = 4u;
const PQ_DECODE_OUTPUT: u32 = 8u;

const SHAPING_PQ_M1: f32 = 0.1593017578125;
const SHAPING_PQ_M2: f32 = 78.84375;
const SHAPING_PQ_C1: f32 = 0.8359375;
const SHAPING_PQ_C2: f32 = 18.8515625;
const SHAPING_PQ_C3: f32 = 18.6875;
const PQ_MID_CODE: f32 = 0.5;

fn sigmoidize(shaping: Shaping, light: vec3<f32>) -> vec3<f32> {
    let linear = clamp(light, vec3<f32>(0.0), vec3<f32>(1.0));
    return shaping.sigmoid_center
        - log(1.0 / (linear * shaping.sigmoid_scale + shaping.sigmoid_offset) - 1.0)
        / shaping.sigmoid_slope;
}

fn unsigmoidize(shaping: Shaping, shaped: vec3<f32>) -> vec3<f32> {
    let logistic = 1.0 / (1.0 + exp(shaping.sigmoid_slope * (shaping.sigmoid_center - shaped)));
    return (logistic - shaping.sigmoid_offset) / shaping.sigmoid_scale;
}

fn centred_pq_encode(light: vec3<f32>) -> vec3<f32> {
    let power = pow(clamp(light, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(SHAPING_PQ_M1));
    return pow(
        (SHAPING_PQ_C1 + SHAPING_PQ_C2 * power) / (1.0 + SHAPING_PQ_C3 * power),
        vec3<f32>(SHAPING_PQ_M2),
    ) - PQ_MID_CODE;
}

fn centred_pq_decode(centred: vec3<f32>) -> vec3<f32> {
    let code = clamp(centred + PQ_MID_CODE, vec3<f32>(0.0), vec3<f32>(1.0));
    let power = pow(code, vec3<f32>(1.0 / SHAPING_PQ_M2));
    return pow(
        max(power - SHAPING_PQ_C1, vec3<f32>(0.0)) / (SHAPING_PQ_C2 - SHAPING_PQ_C3 * power),
        vec3<f32>(1.0 / SHAPING_PQ_M1),
    );
}

fn shape_input(shaping: Shaping, texel: vec4<f32>) -> vec4<f32> {
    if (shaping.stages & SIGMOIDIZE_INPUT) != 0u {
        return vec4<f32>(sigmoidize(shaping, texel.rgb), texel.a);
    }
    if (shaping.stages & PQ_ENCODE_INPUT) != 0u {
        return vec4<f32>(centred_pq_encode(texel.rgb * shaping.white_over_pq_peak), texel.a);
    }
    return texel;
}

fn shape_output(shaping: Shaping, color: vec4<f32>) -> vec4<f32> {
    if (shaping.stages & UNSIGMOIDIZE_OUTPUT) != 0u {
        return vec4<f32>(unsigmoidize(shaping, color.rgb), color.a);
    }
    if (shaping.stages & PQ_DECODE_OUTPUT) != 0u {
        return vec4<f32>(centred_pq_decode(color.rgb) * shaping.pq_peak_over_white, color.a);
    }
    return color;
}

fn antiring(shaping: Shaping, color: vec4<f32>, low: vec4<f32>, high: vec4<f32>) -> vec4<f32> {
    if shaping.antiringing <= 0.0 || low.x > high.x {
        return color;
    }

    return mix(color, clamp(color, low, high), shaping.antiringing);
}
