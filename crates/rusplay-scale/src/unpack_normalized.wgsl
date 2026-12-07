@group(0) @binding(0) var luma_plane: texture_2d<f32>;
@group(0) @binding(1) var chroma_plane: texture_2d<f32>;

const BYTE_FULL_SCALE: f32 = 255.0;
const WORD_FULL_SCALE: f32 = 65535.0;

fn plane_bits(normalized: f32) -> u32 {
    let full_scale = select(BYTE_FULL_SCALE, WORD_FULL_SCALE, unpacking.sample_bytes == 2u);
    return u32(round(clamp(normalized, 0.0, 1.0) * full_scale));
}

fn luma_code(x: u32, y: u32) -> u32 {
    let bits = plane_bits(textureLoad(luma_plane, vec2<u32>(x, y), 0).x);
    return min(bits >> unpacking.sample_shift, unpacking.max_code);
}

fn chroma_codes(x: u32, y: u32) -> vec2<u32> {
    let pair = textureLoad(chroma_plane, vec2<u32>(x, y), 0).xy;
    let bits = vec2<u32>(plane_bits(pair.x), plane_bits(pair.y));
    return min(bits >> vec2<u32>(unpacking.sample_shift), vec2<u32>(unpacking.max_code));
}
