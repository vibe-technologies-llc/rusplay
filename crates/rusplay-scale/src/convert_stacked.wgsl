@group(0) @binding(0) var source: texture_2d<f32>;
@group(1) @binding(0) var<storage, read_write> output: array<u32>;
@group(2) @binding(0) var<uniform> params: Params;

struct StackedQuad {
    upper: vec2<f32>,
    tiles: array<vec2<f32>, 2>,
    lower: vec2<f32>,
}

fn stack_quad(quad: array<array<vec2<f32>, 2>, 2>) -> StackedQuad {
    let top = 0.5 * (quad[0][0] + quad[0][1]);
    let bottom = 0.5 * (quad[1][0] + quad[1][1]);
    return StackedQuad(
        0.5 * (top + bottom),
        array<vec2<f32>, 2>(
            STACKED_GAIN * (quad[0][0] - quad[0][1]),
            STACKED_GAIN * (quad[1][0] - quad[1][1]),
        ),
        STACKED_GAIN * (top - bottom),
    );
}

@compute @workgroup_size(WORKGROUP_X, WORKGROUP_Y)
fn convert_stacked(@builtin(global_invocation_id) id: vec3<u32>) {
    let per_word = samples_per_word();
    let origin = vec2<u32>(id.x * 2u * per_word, id.y * 2u);

    if origin.x >= params.luma_extent.x || origin.y >= params.stacked_row {
        return;
    }

    var luma_words = array<array<u32, 2>, 2>();
    var tile_words = array<vec2<u32>, 2>();
    var upper_words = array<u32, 2>();
    var lower_words = array<u32, 2>();
    for (var index = 0u; index < per_word; index++) {
        var quad = array<array<vec2<f32>, 2>, 2>();
        for (var row = 0u; row < 2u; row++) {
            for (var column = 0u; column < 2u; column++) {
                let sample = 2u * index + column;
                let texel = min(origin + vec2<u32>(sample, row), params.luma_size - 1u);
                let ycc = encoded_ycc(textureLoad(source, vec2<i32>(texel), 0));
                quad[row][column] = ycc.yz;
                luma_words[row][sample / per_word] |=
                    quantize(ycc.x, params.luma_quant) << sample_bit_offset(sample % per_word);
            }
        }

        var stacked = stack_quad(quad);
        for (var row = 0u; row < 2u; row++) {
            tile_words[row] |= quantize_chroma(stacked.tiles[row]) << vec2<u32>(sample_bit_offset(index));
        }

        let upper = quantize_chroma(stacked.upper);
        let lower = quantize_chroma(stacked.lower);
        for (var component = 0u; component < 2u; component++) {
            let sample = 2u * index + component;
            let bit_offset = sample_bit_offset(sample % per_word);
            upper_words[sample / per_word] |= upper[component] << bit_offset;
            lower_words[sample / per_word] |= lower[component] << bit_offset;
        }
    }

    let lower_origin = params.stacked_row + origin.y;
    let has_lower = lower_origin < params.luma_extent.y;
    for (var row = 0u; row < 2u; row++) {
        let upper_line = params.luma_offset + (origin.y + row) * params.luma_stride;
        output[upper_line + 2u * id.x] = luma_words[row][0];
        output[upper_line + 2u * id.x + 1u] = luma_words[row][1];

        if has_lower {
            let lower_line = params.luma_offset + (lower_origin + row) * params.luma_stride;
            output[lower_line + id.x] = tile_words[row].x;
            output[lower_line + params.stacked_tile / per_word + id.x] = tile_words[row].y;
        }
    }

    let upper_line = params.chroma_offsets.x + id.y * params.chroma_stride;
    let lower_line = params.chroma_offsets.x + lower_origin / 2u * params.chroma_stride;
    for (var part = 0u; part < 2u; part++) {
        output[upper_line + 2u * id.x + part] = upper_words[part];
        if has_lower {
            output[lower_line + 2u * id.x + part] = lower_words[part];
        }
    }
}
