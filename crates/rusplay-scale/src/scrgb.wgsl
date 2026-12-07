struct ScrgbParams {
    row0: vec4<f32>,
    row1: vec4<f32>,
    row2: vec4<f32>,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var destination: texture_storage_2d<rgba16float, write>;
@group(0) @binding(2) var<uniform> params: ScrgbParams;

const PQ_M1: f32 = 0.1593017578125;
const PQ_M2: f32 = 78.84375;
const PQ_C1: f32 = 0.8359375;
const PQ_C2: f32 = 18.8515625;
const PQ_C3: f32 = 18.6875;

fn pq_encode(normalized: vec3<f32>) -> vec3<f32> {
    let power = pow(clamp(normalized, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(PQ_M1));
    return pow((PQ_C1 + PQ_C2 * power) / (1.0 + PQ_C3 * power), vec3<f32>(PQ_M2));
}

@compute @workgroup_size(8, 8)
fn scrgb_to_pq(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(destination);
    if id.x >= size.x || id.y >= size.y {
        return;
    }

    let scrgb = textureLoad(source, vec2<i32>(id.xy), 0).rgb;
    let wide = vec3<f32>(dot(params.row0.xyz, scrgb), dot(params.row1.xyz, scrgb), dot(params.row2.xyz, scrgb));
    textureStore(destination, vec2<i32>(id.xy), vec4<f32>(pq_encode(wide), 1.0));
}
