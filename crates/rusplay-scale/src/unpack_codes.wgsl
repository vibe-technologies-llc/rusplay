fn dequantize(code: u32, quant: vec2<f32>) -> f32 {
    return (f32(code) - quant.y) / quant.x;
}

fn luma_at(x: u32, y: u32) -> f32 {
    return dequantize(luma_code(x, y), unpacking.luma_quant);
}

fn dequantize_chroma(codes: vec2<u32>) -> vec2<f32> {
    return vec2<f32>(dequantize(codes.x, unpacking.chroma_quant), dequantize(codes.y, unpacking.chroma_quant));
}

fn stacked_tiles_at(column: u32, row: u32) -> vec2<f32> {
    let line = unpacking.stacked_row + row;
    return dequantize_chroma(vec2<u32>(luma_code(column, line), luma_code(unpacking.stacked_tile + column, line)));
}

fn stacked_chroma_at(x: u32, y: u32) -> vec2<f32> {
    let quad = vec2<u32>(x, y) / 2u;
    let odd = (vec2<u32>(x, y) & vec2<u32>(1u)) == vec2<u32>(1u);
    let restore = 0.5 / STACKED_GAIN;

    let base = dequantize_chroma(chroma_codes(quad.x, quad.y));
    let vertical = restore * dequantize_chroma(chroma_codes(quad.x, unpacking.stacked_row / 2u + quad.y));
    let horizontal = restore * stacked_tiles_at(quad.x, y);
    return base + select(vertical, -vertical, odd.y) + select(horizontal, -horizontal, odd.x);
}

fn chroma_at(x: u32, y: u32) -> vec2<f32> {
    if unpacking.stacked_row != 0u {
        return stacked_chroma_at(x, y);
    }

    return dequantize_chroma(chroma_codes(x, y));
}
