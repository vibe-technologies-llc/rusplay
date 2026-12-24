alias ChromaTexel = vec4<f32>;

@group(0) @binding(0) var fit: texture_2d<f32>;
@group(1) @binding(0) var chroma: texture_storage_2d<rgba16float, write>;

fn chroma_at(x: u32, y: u32) -> ChromaTexel {
    return textureLoad(fit, vec2<u32>(x, y), 0);
}

fn store_chroma(position: vec2<u32>, texel: ChromaTexel) {
    textureStore(chroma, position, texel);
}
