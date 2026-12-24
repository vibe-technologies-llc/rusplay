alias ChromaTexel = vec2<f32>;

@group(1) @binding(0) var chroma: texture_storage_2d<rg32float, write>;

fn store_chroma(position: vec2<u32>, texel: ChromaTexel) {
    textureStore(chroma, position, vec4<f32>(texel, 0.0, 0.0));
}
