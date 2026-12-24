use rusplay_config::StreamColorMode;
use rusplay_core::{HdrLevels, WhiteAdaptation, pq_to_nits};

use super::*;

const TEXEL_BYTES: u64 = 16;
const F16_TOLERANCE: f64 = 2.0 / 1024.0;
const RED_CORNER_TOLERANCE: f64 = 0.015;
const RED_COLUMN: u32 = 2;
const SECOND_DISPLAY: (u32, u32) = (SIZE.width, 0);
const READ_SHADER: &str = "
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> texels: array<vec4<f32>>;

@compute @workgroup_size(1)
fn read(@builtin(global_invocation_id) id: vec3<u32>) {
    let width = textureDimensions(source).x;
    texels[id.y * width + id.x] = textureLoad(source, vec2<i32>(id.xy), 0);
}
";

type Texel = [f32; 4];

fn display_p3() -> ColorSpace {
    ColorSpace {
        primaries: ColorPrimaries::DisplayP3,
        ..srgb()
    }
}

fn pq_with_white(white: u32) -> ColorSpace {
    ColorSpace {
        hdr: HdrLevels {
            reference_white_nits: white,
            ..HdrLevels::default()
        },
        ..pq_bt2020()
    }
}

fn following(depth: BitDepth) -> Option<GpuPipeline> {
    let mut config = config(ColorSpace::default(), depth);

    config.video.color_mode = StreamColorMode::Source;
    pipeline(config)
}

fn sdr_codes(column: u32) -> [u32; 3] {
    const CORNERS: [[u32; 3]; 8] = [
        [0, 0, 0],
        [255, 255, 255],
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [255, 255, 0],
        [0, 255, 255],
        [255, 0, 255],
    ];

    CORNERS.get(column as usize).copied().unwrap_or([
        column * 16,
        255 - column * 9,
        column * column % 256,
    ])
}

fn pq_codes(column: u32) -> [u32; 3] {
    [column * 50, 760 - column * 40, column * column * 3]
}

fn sdr_frame(color: ColorSpace) -> Frame {
    frame(*b"XR24", color, |column| {
        let [red, green, blue] = sdr_codes(column);
        xrgb8888(red, green, blue)
    })
}

fn pq_frame(color: ColorSpace) -> Frame {
    frame(*b"XR30", color, |column| {
        let [red, green, blue] = pq_codes(column);
        xrgb2101010(red, green, blue)
    })
}

fn srgb_light(code: u32) -> f64 {
    let encoded = f64::from(code) / EIGHT_BIT_MAX;

    if encoded <= 0.04045 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}

fn converted_light(column: u32, from: ColorPrimaries, to: ColorPrimaries) -> [f64; 3] {
    from.rgb_to_rgb(to, WhiteAdaptation::Bradford)
        .apply(sdr_codes(column).map(srgb_light))
}

fn read_texels(gpu: &Gpu, view: &wgpu::TextureView) -> Vec<Texel> {
    let device = &gpu.device;
    let size = view.texture().size();
    let bytes = u64::from(size.width) * u64::from(size.height) * TEXEL_BYTES;

    let buffer = |usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage,
            mapped_at_creation: false,
        })
    };
    let texels = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let readback = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(READ_SHADER.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: None,
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    });

    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: texels.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());

        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(size.width, size.height, 1);
    }

    encoder.copy_buffer_to_buffer(&texels, 0, &readback, 0, bytes);
    gpu.queue.submit([encoder.finish()]);
    readback.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .unwrap();

    let mapped = readback.get_mapped_range(..).unwrap();

    mapped
        .as_chunks::<{ size_of::<Texel>() }>()
        .0
        .iter()
        .map(|bytes| {
            let (channels, _) = bytes.as_chunks::<{ size_of::<f32>() }>();

            std::array::from_fn(|channel| f32::from_ne_bytes(channels[channel]))
        })
        .collect()
}

struct Composed {
    color: ColorSpace,
    displays: [Vec<Texel>; 2],
    linear: [Vec<Texel>; 2],
}

fn compose(pipeline: &mut GpuPipeline, frames: [Frame; 2]) -> Composed {
    let canvas = Resolution::new(SIZE.width * 2, SIZE.height);
    let layout = crate::displays::Layout {
        canvas,
        origins: vec![(0, 0), SECOND_DISPLAY],
    };
    let composite = Composite::new(frames.map(std::sync::Arc::new).into(), &layout);

    let color = pipeline.hold_canvas_color(&composite);
    let source = pipeline.compose(&composite, color).unwrap().unwrap();
    let texels = read_texels(&pipeline.gpu, &source.view);

    let half = |first: usize| {
        texels
            .chunks_exact(canvas.width as usize)
            .flat_map(|row| &row[first..first + SIZE.width as usize])
            .copied()
            .collect()
    };
    let linear = |display: usize| {
        let linear = pipeline.display_stages[display].linear.as_ref().unwrap();

        read_texels(&pipeline.gpu, &linear.view)
    };

    pipeline.gpu.faults.check().unwrap();

    assert_eq!(source.key.color, color);

    Composed {
        color,
        displays: [half(0), half(SIZE.width as usize)],
        linear: [linear(0), linear(1)],
    }
}

fn difference(texel: &Texel, expected: [f64; 3]) -> f64 {
    texel
        .iter()
        .zip(expected)
        .map(|(light, want)| (f64::from(*light) - want).abs() / want.abs().max(1.0))
        .fold(0.0, f64::max)
}

fn worst_difference(texels: &[Texel], expected: impl Fn(u32) -> [f64; 3]) -> f64 {
    texels
        .as_chunks::<{ SIZE.width as usize }>()
        .0
        .iter()
        .flat_map(|row| (0..).zip(row))
        .map(|(column, texel)| difference(texel, expected(column)))
        .fold(0.0, f64::max)
}

fn converts(pipeline: &GpuPipeline, display: usize) -> bool {
    let stage = pipeline.display_stages[display].canvas_stage.as_ref();

    !matches!(stage.unwrap().step, CanvasStep::Copy)
}

#[test]
fn an_srgb_display_beside_a_bt2020_pq_one_matches_the_cpu_reference() {
    let Some(mut pipeline) = following(BitDepth::Ten) else {
        return;
    };
    let pq = pq_with_white(240);

    let sdr_light = |column| converted_light(column, ColorPrimaries::Bt709, ColorPrimaries::Bt2020);
    let hdr_light =
        |column| pq_codes(column).map(|code| pq_to_nits(f64::from(code) / TEN_BIT_MAX) / 240.0);

    for sdr in [0, 1] {
        let hdr = 1 - sdr;
        let mut frames = [sdr_frame(srgb()), pq_frame(pq)];

        if sdr == 1 {
            frames.swap(0, 1);
        }

        let composed = compose(&mut pipeline, frames);

        assert_eq!(composed.color, pq);
        assert!(worst_difference(&composed.displays[sdr], sdr_light) < F16_TOLERANCE);
        assert!(worst_difference(&composed.displays[hdr], hdr_light) < F16_TOLERANCE);
        assert_eq!(composed.displays[hdr], composed.linear[hdr]);
        assert!(converts(&pipeline, sdr) && !converts(&pipeline, hdr));
    }
}

#[test]
fn an_srgb_display_beside_a_display_p3_one_matches_the_cpu_reference() {
    let Some(mut pipeline) = following(BitDepth::Eight) else {
        return;
    };

    let composed = compose(&mut pipeline, [sdr_frame(srgb()), sdr_frame(display_p3())]);
    let converted =
        |column| converted_light(column, ColorPrimaries::Bt709, ColorPrimaries::DisplayP3);

    assert_eq!(composed.color, display_p3());
    assert!(worst_difference(&composed.displays[0], converted) < F16_TOLERANCE);
    assert_eq!(composed.displays[1], composed.linear[1]);
}

#[test]
fn displays_that_match_the_canvas_are_copied_bit_for_bit() {
    let Some(mut pipeline) = following(BitDepth::Ten) else {
        return;
    };

    for (frames, color) in [
        ([sdr_frame(srgb()), sdr_frame(srgb())], srgb()),
        ([pq_frame(pq_bt2020()), pq_frame(pq_bt2020())], pq_bt2020()),
    ] {
        pipeline.canvas_color = None;

        let composed = compose(&mut pipeline, frames);

        assert_eq!(composed.color, color);
        assert_eq!(composed.displays, composed.linear);
        assert!(!converts(&pipeline, 0) && !converts(&pipeline, 1));
    }
}

#[test]
fn a_display_reaching_past_the_canvas_gamut_is_mapped_into_it_not_clipped() {
    let Some(mut pipeline) = following(BitDepth::Ten) else {
        return;
    };

    let composed = compose(
        &mut pipeline,
        [sdr_frame(display_p3()), pq_frame(pq_bt2020())],
    );
    let unmapped =
        |column| converted_light(column, ColorPrimaries::DisplayP3, ColorPrimaries::Bt2020);

    assert_eq!(sdr_codes(RED_COLUMN), [255, 0, 0]);
    assert!(unmapped(RED_COLUMN)[2] < 0.0);

    for (column, texel) in (0..SIZE.width).zip(&composed.displays[0]) {
        let tolerance = if column == RED_COLUMN {
            RED_CORNER_TOLERANCE
        } else {
            F16_TOLERANCE
        };

        assert!(texel.iter().all(|light| *light >= 0.0), "{texel:?}");
        assert!(
            difference(texel, unmapped(column)) < tolerance,
            "column {column}: {texel:?}"
        );
    }

    assert!(matches!(
        pipeline.display_stages[0]
            .canvas_stage
            .as_ref()
            .unwrap()
            .step,
        CanvasStep::Map(_)
    ));
    assert_eq!(composed.displays[1], composed.linear[1]);
}

#[test]
fn sdr_white_is_coded_at_the_reference_white_of_the_hdr_canvas() {
    let Some(mut pipeline) = following(BitDepth::Ten) else {
        return;
    };
    let pq = pq_with_white(300);
    let white = || frame(*b"XR24", srgb(), |_| xrgb8888(255, 255, 255));
    let bright = frame(*b"XR30", pq, |_| xrgb2101010(700, 700, 700));

    pipeline.config.video.color = pq;

    let row = composite_row(
        &mut pipeline,
        vec![white(), bright],
        vec![(0, 0), SECOND_DISPLAY],
    );

    assert_codes(
        &row[..16],
        ten_bit_code(pq_from_nits(300.0)),
        1,
        "sdr white",
    );
    assert_codes(&row[16..], 700, 1, "pq grey");
}

#[test]
fn the_stream_keeps_the_widest_canvas_once_a_display_leaves_hdr() {
    let Some(mut pipeline) = following(BitDepth::Ten) else {
        return;
    };

    let mixed = compose(&mut pipeline, [sdr_frame(srgb()), pq_frame(pq_bt2020())]);
    let settled = compose(&mut pipeline, [sdr_frame(srgb()), sdr_frame(srgb())]);

    assert_eq!(mixed.color, pq_bt2020());
    assert_eq!(settled.color, pq_bt2020());
    assert_eq!(settled.displays[0], settled.displays[1]);
    assert_eq!(settled.displays[0], mixed.displays[0]);
}
