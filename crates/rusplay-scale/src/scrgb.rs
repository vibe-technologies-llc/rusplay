use rusplay_core::{ColorPrimaries, HdrLevels, Matrix3, WhiteAdaptation};
use wgpu::util::DeviceExt;

pub const SCRGB_UNIT_NITS: f64 = 80.0;

const WORKGROUP: u32 = 8;

pub fn scrgb_to_bt2020_nits() -> Matrix3 {
    let matrix = ColorPrimaries::Bt709.chromaticities().rgb_to_rgb(
        &ColorPrimaries::Bt2020.chromaticities(),
        WhiteAdaptation::None,
    );
    let scale = SCRGB_UNIT_NITS / f64::from(HdrLevels::MAX_NITS);

    Matrix3(matrix.rows().map(|row| row.map(|value| value * scale)))
}

#[derive(Debug)]
pub struct ScrgbEncoder {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
}

impl ScrgbEncoder {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rusplay-scrgb-to-pq"),
            source: wgpu::ShaderSource::Wgsl(include_str!("scrgb.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rusplay-scrgb-to-pq"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba16Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rusplay-scrgb-to-pq"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("rusplay-scrgb-to-pq"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("scrgb_to_pq"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rusplay-scrgb-to-pq"),
            contents: &params_bytes(&scrgb_to_bt2020_nits()),
            usage: wgpu::BufferUsages::UNIFORM,
        });

        Self {
            pipeline,
            layout,
            params,
        }
    }

    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
    ) {
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rusplay-scrgb-to-pq"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(target),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.params.as_entire_binding(),
                },
            ],
        });
        let size = target.texture().size();
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("rusplay-scrgb-to-pq"),
            timestamp_writes: None,
        });

        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(
            size.width.div_ceil(WORKGROUP),
            size.height.div_ceil(WORKGROUP),
            1,
        );
    }
}

const PARAMS_BYTES: usize = 48;

fn params_bytes(matrix: &Matrix3) -> [u8; PARAMS_BYTES] {
    let mut bytes = [0; PARAMS_BYTES];

    for (row, chunk) in matrix.rows().iter().zip(bytes.as_chunks_mut::<16>().0) {
        for (value, word) in row.iter().zip(chunk.as_chunks_mut::<4>().0) {
            #[allow(clippy::cast_possible_truncation)]
            let single = *value as f32;

            word.copy_from_slice(&single.to_le_bytes());
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use rusplay_core::pq_from_nits;

    use super::*;
    use crate::testing::{self, Image};

    fn reference(scrgb: [f32; 4]) -> [f32; 3] {
        let bt709_nits =
            [scrgb[0], scrgb[1], scrgb[2]].map(|value| f64::from(value) * SCRGB_UNIT_NITS);
        let bt2020 = ColorPrimaries::Bt709
            .chromaticities()
            .rgb_to_rgb(
                &ColorPrimaries::Bt2020.chromaticities(),
                WhiteAdaptation::None,
            )
            .apply(bt709_nits);

        #[allow(clippy::cast_possible_truncation)]
        bt2020.map(|nits| pq_from_nits(nits) as f32)
    }

    #[test]
    fn white_at_one_is_eighty_nits_in_pq() {
        let white = reference([1.0, 1.0, 1.0, 1.0]);

        for channel in white {
            #[allow(clippy::cast_possible_truncation)]
            let expected = pq_from_nits(SCRGB_UNIT_NITS) as f32;

            assert!((channel - expected).abs() < 1e-5);
        }
    }

    #[test]
    fn the_gpu_pass_matches_the_reference() {
        let Some(gpu) = testing::gpu() else {
            return;
        };

        let image = Image::from_fn(37, 23, |x, y| {
            let red = f32::from(u16::try_from(x).unwrap_or_default()) / 4.0 - 0.5;
            let green = f32::from(u16::try_from(y).unwrap_or_default()) / 2.0;
            [red, green, 0.25, 1.0]
        });
        let source = testing::upload(gpu, &image);
        let target = testing::storage_target(gpu, image.width, image.height);
        let encoder = ScrgbEncoder::new(&gpu.device);

        testing::submit(gpu, |commands| {
            encoder.encode(
                &gpu.device,
                commands,
                &testing::view(&source),
                &testing::view(&target),
            );
        });

        let output = testing::download(gpu, &target);

        for (input, texel) in image.pixels.iter().zip(&output.pixels) {
            let expected = reference(*input);

            for channel in 0..3 {
                assert!(
                    (texel[channel] - expected[channel]).abs() <= testing::RGBA16F_TOLERANCE,
                    "{input:?} gave {texel:?}, expected {expected:?}"
                );
            }

            assert!((texel[3] - 1.0).abs() < f32::EPSILON);
        }
    }
}
