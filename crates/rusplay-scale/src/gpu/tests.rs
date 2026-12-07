use super::*;
use crate::testing::gpu;

const SHADER: &str = "
override WORKGROUP_X: u32 = 1;
override WORKGROUP_Y: u32 = 1;

@compute @workgroup_size(WORKGROUP_X, WORKGROUP_Y)
fn run() {}
";

#[test]
fn an_unused_shader_does_not_compile_until_its_first_dispatch() {
    let Some(gpu) = gpu() else {
        return;
    };
    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);

    let pass = compute_pipeline(
        &gpu.device,
        "rusplay-test-unused-shader",
        &[],
        SHADER,
        "missing",
        (1, 1),
        &[],
    );

    assert!(pollster::block_on(scope.pop()).is_none());

    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

    dispatch(
        &mut encoder,
        "rusplay-test-first-dispatch",
        &pass,
        &[],
        (1, 1),
    );

    assert!(pollster::block_on(scope.pop()).is_some());
}

#[test]
fn cloned_passes_share_the_pipeline_compiled_on_first_use() {
    let Some(gpu) = gpu() else {
        return;
    };
    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let pass = compute_pipeline(
        &gpu.device,
        "rusplay-test-shared-shader",
        &[],
        SHADER,
        "run",
        (1, 1),
        &[],
    );
    let cloned = pass.clone();

    assert!(pass.pipeline.compiled.get().is_none());
    assert!(cloned.pipeline.compiled.get().is_none());

    let compiled = pass.pipeline();

    assert!(std::ptr::eq(compiled, cloned.pipeline()));
    assert!(pollster::block_on(scope.pop()).is_none());
}
