struct Placement {
    origin: vec2<u32>,
    size: vec2<u32>,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var canvas: texture_storage_2d<rgba16float, write>;
@group(0) @binding(2) var<uniform> placement: Placement;

@compute @workgroup_size(8, 8)
fn place(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= placement.size.x || id.y >= placement.size.y) {
        return;
    }

    let texel = textureLoad(source, vec2<i32>(id.xy), 0);

    textureStore(canvas, vec2<i32>(placement.origin + id.xy), texel);
}
