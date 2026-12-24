fn antiring_chroma(sum: ChromaTexel, low: ChromaTexel, high: ChromaTexel) -> ChromaTexel {
    if unpacking.antiringing <= 0.0 || low.x > high.x {
        return sum;
    }

    return mix(sum, clamp(sum, low, high), unpacking.antiringing);
}
