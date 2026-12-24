@group(1) @binding(0) var fit: texture_storage_2d<rgba16float, write>;
@group(2) @binding(0) var<uniform> unpacking: Params;

override FIT_TILE_X: u32 = 20u;
override FIT_TILE_Y: u32 = 20u;
override FIT_NOISE_VARIANCE: f32 = 0.0;
override FIT_CHANCE_AGREEMENT: f32 = 0.0;

const FIT_RADIUS: u32 = 2u;
const FIT_WINDOW: u32 = 5u;

var<private> fit_weights: array<f32, 5> = array<f32, 5>(0.0625, 0.25, 0.375, 0.25, 0.0625);
var<workgroup> sites: array<vec3<f32>, FIT_TILE_X * FIT_TILE_Y>;

fn site_luma(site: vec2<u32>) -> f32 {
    let luma_last = vec2<i32>(unpacking.luma_size) - 1;
    let step = vec2<u32>(2u, select(1u, 2u, unpacking.chroma_size.y != unpacking.luma_size.y));
    let origin = vec2<i32>(site * step) + unpacking.guide_first;

    var sum = 0.0;
    for (var row = 0u; row < unpacking.guide_taps.y; row++) {
        var line = 0.0;
        for (var column = 0u; column < unpacking.guide_taps.x; column++) {
            let position = vec2<u32>(clamp(origin + vec2<i32>(i32(column), i32(row)), vec2<i32>(0), luma_last));
            line += unpacking.guide_across[column] * luma_at(position.x, position.y);
        }
        sum += unpacking.guide_down[row] * line;
    }
    return sum;
}

fn load_sites(origin: vec2<i32>, local: u32) {
    let chroma_last = vec2<i32>(unpacking.chroma_size) - 1;
    for (var index = local; index < FIT_TILE_X * FIT_TILE_Y; index += WORKGROUP_X * WORKGROUP_Y) {
        let position = origin + vec2<i32>(i32(index % FIT_TILE_X), i32(index / FIT_TILE_X));
        let site = vec2<u32>(clamp(position, vec2<i32>(0), chroma_last));
        sites[index] = vec3<f32>(site_luma(site), chroma_at(site.x, site.y));
    }
}

@compute @workgroup_size(WORKGROUP_X, WORKGROUP_Y)
fn unpack_fit(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_id) local: vec3<u32>,
    @builtin(local_invocation_index) index: u32,
) {
    load_sites(vec2<i32>(group.xy * vec2<u32>(WORKGROUP_X, WORKGROUP_Y)) - i32(FIT_RADIUS), index);
    workgroupBarrier();

    if any(id.xy >= unpacking.chroma_size) {
        return;
    }

    let centre = sites[(local.y + FIT_RADIUS) * FIT_TILE_X + local.x + FIT_RADIUS];

    var mean = vec3<f32>(0.0);
    var squares = vec3<f32>(0.0);
    var products = vec2<f32>(0.0);
    for (var row = 0u; row < FIT_WINDOW; row++) {
        for (var column = 0u; column < FIT_WINDOW; column++) {
            let weight = fit_weights[row] * fit_weights[column];
            let offset = sites[(local.y + row) * FIT_TILE_X + local.x + column] - centre;
            mean += weight * offset;
            squares += weight * offset * offset;
            products += weight * offset.x * offset.yz;
        }
    }

    let variance = max(squares - mean * mean, vec3<f32>(0.0)) + FIT_NOISE_VARIANCE;
    let covariance = products - mean.x * mean.yz;
    let agreement = covariance * covariance / (variance.x * variance.yz);
    let confidence = sqrt(clamp((agreement - FIT_CHANCE_AGREEMENT) / (1.0 - FIT_CHANCE_AGREEMENT), vec2<f32>(0.0), vec2<f32>(1.0)));
    let slope = confidence * covariance / variance.x;

    textureStore(fit, id.xy, vec4<f32>(centre.yz - centre.x * slope, slope));
}
