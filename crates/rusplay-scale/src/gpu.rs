#[cfg(test)]
mod tests;

use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use wgpu::util::DeviceExt;

use crate::{
    color::{
        BOUNDARY_APPROACH_STEPS, BOUNDARY_COARSE_STEPS, BOUNDARY_HEADROOM, BOUNDARY_HUE_SLOPE,
        BOUNDARY_LOWER_TOLERANCE, BOUNDARY_RAMP_CENTRE, BOUNDARY_REACH, BOUNDARY_SUBSTEPS,
        BOUNDARY_UPPER_TOLERANCE, BOUNDARY_WINDOW_START, BOUNDARY_WINDOW_STEPS, COMPRESSION_POWER,
        HISTOGRAM_BINS, boundary_erosion_columns,
    },
    guide::{FIT_CHANCE_AGREEMENT, FIT_NOISE_VARIANCE, FIT_RADIUS},
};

const RESAMPLE_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("shaping.wgsl"),
    include_str!("resample.wgsl")
);
const CONVERT_DIRECT_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("convert_common.wgsl"),
    include_str!("convert_direct.wgsl")
);
const CONVERT_STACKED_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("convert_common.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("convert_stacked.wgsl")
);
const CONVERT_ROWS_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("convert_common.wgsl"),
    include_str!("convert_rows.wgsl")
);
const PACK_CHROMA_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("convert_common.wgsl"),
    include_str!("convert_pack.wgsl")
);
const UNPACK_CHROMA_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_buffer.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_texel_pair.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_chroma.wgsl")
);
const UNPACK_CHROMA_POLAR_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_buffer.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_texel_pair.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_chroma_polar.wgsl")
);
const UNPACK_RGB_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_buffer.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_output_transfer.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const UNPACK_RGB_LUT_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_buffer.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("transfer_decode.wgsl"),
    include_str!("color_lut_storage.wgsl"),
    include_str!("color_lut_sample.wgsl"),
    include_str!("unpack_output_lut.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const UNPACK_PLANES_CHROMA_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_planes.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_texel_pair.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_chroma.wgsl")
);
const UNPACK_PLANES_CHROMA_POLAR_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_planes.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_texel_pair.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_chroma_polar.wgsl")
);
const UNPACK_PLANES_RGB_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_planes.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_output_transfer.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const UNPACK_PLANES_RGB_LUT_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_planes.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("transfer_decode.wgsl"),
    include_str!("color_lut_storage.wgsl"),
    include_str!("color_lut_sample.wgsl"),
    include_str!("unpack_output_lut.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const UNPACK_RGB_CHAIN_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_buffer.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("color_common.wgsl"),
    include_str!("color_tone.wgsl"),
    include_str!("color_gamut.wgsl"),
    include_str!("color_light.wgsl"),
    include_str!("transfer_decode.wgsl"),
    include_str!("unpack_output_chain.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const UNPACK_PLANES_RGB_CHAIN_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_planes.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("color_common.wgsl"),
    include_str!("color_tone.wgsl"),
    include_str!("color_gamut.wgsl"),
    include_str!("color_light.wgsl"),
    include_str!("transfer_decode.wgsl"),
    include_str!("unpack_output_chain.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const UNPACK_NORMALIZED_CHROMA_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_normalized.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_texel_pair.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_chroma.wgsl")
);
const UNPACK_NORMALIZED_CHROMA_POLAR_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_normalized.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_texel_pair.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_chroma_polar.wgsl")
);
const UNPACK_NORMALIZED_RGB_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_normalized.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_output_transfer.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const UNPACK_NORMALIZED_RGB_LUT_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_normalized.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("transfer_decode.wgsl"),
    include_str!("color_lut_storage.wgsl"),
    include_str!("color_lut_sample.wgsl"),
    include_str!("unpack_output_lut.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const UNPACK_NORMALIZED_RGB_CHAIN_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_normalized.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("color_common.wgsl"),
    include_str!("color_tone.wgsl"),
    include_str!("color_gamut.wgsl"),
    include_str!("color_light.wgsl"),
    include_str!("transfer_decode.wgsl"),
    include_str!("unpack_output_chain.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const UNPACK_DEBANDED_CHROMA_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_debanded.wgsl"),
    include_str!("unpack_texel_pair.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_chroma.wgsl")
);
const UNPACK_DEBANDED_CHROMA_POLAR_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_debanded.wgsl"),
    include_str!("unpack_texel_pair.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_chroma_polar.wgsl")
);
const UNPACK_DEBANDED_RGB_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_debanded.wgsl"),
    include_str!("unpack_output_transfer.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const UNPACK_DEBANDED_RGB_LUT_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_debanded.wgsl"),
    include_str!("transfer_decode.wgsl"),
    include_str!("color_lut_storage.wgsl"),
    include_str!("color_lut_sample.wgsl"),
    include_str!("unpack_output_lut.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const UNPACK_DEBANDED_RGB_CHAIN_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_debanded.wgsl"),
    include_str!("color_common.wgsl"),
    include_str!("color_tone.wgsl"),
    include_str!("color_gamut.wgsl"),
    include_str!("color_light.wgsl"),
    include_str!("transfer_decode.wgsl"),
    include_str!("unpack_output_chain.wgsl"),
    include_str!("unpack_texel_wide.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_rgb.wgsl")
);
const DEBAND_BUFFER_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_buffer.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("deband.wgsl")
);
const DEBAND_PLANES_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_planes.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("deband.wgsl")
);
const DEBAND_NORMALIZED_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_normalized.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("deband.wgsl")
);
const UNPACK_FIT_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_buffer.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_fit.wgsl")
);
const UNPACK_PLANES_FIT_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_planes.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_fit.wgsl")
);
const UNPACK_NORMALIZED_FIT_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_normalized.wgsl"),
    include_str!("stacked.wgsl"),
    include_str!("unpack_codes.wgsl"),
    include_str!("unpack_fit.wgsl")
);
const UNPACK_DEBANDED_FIT_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_debanded.wgsl"),
    include_str!("unpack_fit.wgsl")
);
const UNPACK_GUIDED_CHROMA_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_texel_fit.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_chroma.wgsl")
);
const UNPACK_GUIDED_CHROMA_POLAR_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("unpack_common.wgsl"),
    include_str!("unpack_texel_fit.wgsl"),
    include_str!("unpack_antiring.wgsl"),
    include_str!("unpack_chroma_polar.wgsl")
);
const POLAR_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("shaping.wgsl"),
    include_str!("destination_rgba16float.wgsl"),
    include_str!("polar.wgsl")
);
const POLAR_CHROMA_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("shaping.wgsl"),
    include_str!("destination_rg32float.wgsl"),
    include_str!("polar.wgsl")
);
const CONVERT_FULL_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("convert_common.wgsl"),
    include_str!("convert_full.wgsl")
);

const COLOR_MAP_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("color_common.wgsl"),
    include_str!("color_tone.wgsl"),
    include_str!("color_gamut.wgsl"),
    include_str!("color_light.wgsl"),
    include_str!("color_map.wgsl")
);
const COLOR_LUT_BAKE_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("color_common.wgsl"),
    include_str!("color_tone.wgsl"),
    include_str!("color_gamut.wgsl"),
    include_str!("color_light.wgsl"),
    include_str!("transfer_decode.wgsl"),
    include_str!("color_lut_storage.wgsl"),
    include_str!("color_lut_bake.wgsl")
);

const COLOR_BOUNDARY_BAKE_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("color_common.wgsl"),
    include_str!("color_gamut.wgsl"),
    include_str!("color_boundary_bake.wgsl")
);
const COLOR_BOUNDARY_ERODE_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("color_common.wgsl"),
    include_str!("color_gamut.wgsl"),
    include_str!("color_boundary_erode.wgsl")
);
const COLOR_HISTOGRAM_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("color_common.wgsl"),
    include_str!("color_tone.wgsl"),
    include_str!("color_histogram.wgsl")
);
const COLOR_PEAK_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("color_common.wgsl"),
    include_str!("color_tone.wgsl"),
    include_str!("color_peak.wgsl")
);

const LINEARISE_FLOAT_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("destination_rgba16float.wgsl"),
    include_str!("linearise_float.wgsl"),
    include_str!("transfer_decode.wgsl"),
    include_str!("linearise_common.wgsl")
);
const LINEARISE_PACKED_SHADER: &str = concat!(
    include_str!("workgroup.wgsl"),
    include_str!("destination_rgba16float.wgsl"),
    include_str!("linearise_packed.wgsl"),
    include_str!("transfer_decode.wgsl"),
    include_str!("linearise_common.wgsl")
);

const SEPARABLE_WORKGROUP: (u32, u32) = (8, 8);
const POLAR_WORKGROUP: (u32, u32) = (64, 1);
const CONVERT_WORKGROUP: (u32, u32) = (8, 8);
pub(crate) const POLAR_CHROMA_WORKGROUP: (u32, u32) = (16, 16);
pub(crate) const POLAR_CHROMA_TILE: u32 = 24;
const CONVERT_ROWS_WORKGROUP: (u32, u32) = (64, 1);
const DEBAND_WORKGROUP: (u32, u32) = (16, 16);
const FIT_WORKGROUP: (u32, u32) = (16, 16);
const COLOR_WORKGROUP: (u32, u32) = (8, 8);
const LUT_BAKE_WORKGROUP: (u32, u32) = (8, 8);
const BOUNDARY_BAKE_WORKGROUP: (u32, u32) = (16, 4);
const BOUNDARY_ERODE_WORKGROUP: (u32, u32) = (64, 1);
const LINEARISE_WORKGROUP: (u32, u32) = (8, 8);
const HISTOGRAM_WORKGROUP: (u32, u32) = (16, 16);
const PEAK_WORKGROUP: (u32, u32) = (1, 1);

const _: () = assert!(HISTOGRAM_WORKGROUP.0 * HISTOGRAM_WORKGROUP.1 == HISTOGRAM_BINS);

pub(crate) const MAX_CHROMA_TAPS: u32 = 32;

pub(crate) const INTERMEDIATE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub(crate) const CHROMA_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;
pub(crate) const FITTED_CHROMA_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub(crate) const DEBANDED_LUMA_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
pub(crate) const LUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub(crate) const BOUNDARY_TABLE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;

#[derive(Clone, Debug)]
pub(crate) struct ShaderPass {
    pipeline: Arc<ShaderPipeline>,
    pub workgroup: (u32, u32),
}

#[derive(Debug)]
struct ShaderPipeline {
    device: wgpu::Device,
    label: String,
    layouts: Vec<wgpu::BindGroupLayout>,
    shader: &'static str,
    entry_point: &'static str,
    constants: Vec<(&'static str, f64)>,
    compiled: OnceLock<wgpu::ComputePipeline>,
}

impl ShaderPass {
    fn pipeline(&self) -> &wgpu::ComputePipeline {
        let pipeline = &self.pipeline;

        pipeline.compiled.get_or_init(|| {
            let device = &pipeline.device;
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(&pipeline.label),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(pipeline.shader)),
            });
            let bind_group_layouts: Vec<_> = pipeline.layouts.iter().map(Some).collect();

            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(&pipeline.label),
                bind_group_layouts: &bind_group_layouts,
                immediate_size: 0,
            });

            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(&pipeline.label),
                layout: Some(&layout),
                module: &module,
                entry_point: Some(pipeline.entry_point),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &pipeline.constants,
                    ..wgpu::PipelineCompilationOptions::default()
                },
                cache: None,
            })
        })
    }
}

#[derive(Clone, Debug)]
pub struct ScalePipelines {
    pub(crate) source_layout: wgpu::BindGroupLayout,
    pub(crate) destination_layout: wgpu::BindGroupLayout,
    pub(crate) separable_layout: wgpu::BindGroupLayout,
    pub(crate) separable: ShaderPass,
    pub(crate) polar_layout: wgpu::BindGroupLayout,
    pub(crate) polar: ShaderPass,
    pub(crate) convert: ConvertPipelines,
    pub(crate) unpack: UnpackPasses,
    pub(crate) color: ColorPipelines,
    pub(crate) linearise: LinearisePipelines,
}

#[derive(Clone, Debug)]
pub(crate) struct LinearisePipelines {
    pub params_layout: wgpu::BindGroupLayout,
    pub packed_source_layout: wgpu::BindGroupLayout,
    pub float: ShaderPass,
    pub packed: ShaderPass,
}

impl LinearisePipelines {
    fn new(
        device: &wgpu::Device,
        source_layout: &wgpu::BindGroupLayout,
        destination_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let params_layout = layout(device, "rusplay-linearise-params", &[uniform_entry(0)]);
        let packed_source_layout = layout(
            device,
            "rusplay-linearise-packed-source",
            &[uint_texture_entry(0)],
        );
        let float = compute_pipeline(
            device,
            "rusplay-linearise",
            &[source_layout, destination_layout, &params_layout],
            LINEARISE_FLOAT_SHADER,
            "linearise",
            LINEARISE_WORKGROUP,
            &[],
        );

        let packed = compute_pipeline(
            device,
            "rusplay-linearise-packed",
            &[&packed_source_layout, destination_layout, &params_layout],
            LINEARISE_PACKED_SHADER,
            "linearise",
            LINEARISE_WORKGROUP,
            &[],
        );

        Self {
            params_layout,
            packed_source_layout,
            float,
            packed,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnpackSource {
    Buffer,
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    Planes,
    Debanded,
    Normalized,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnpackOutput {
    Transfer,
    Lut,
    Chain,
}

#[derive(Clone, Debug)]
pub(crate) struct UnpackPasses {
    pub input_layout: wgpu::BindGroupLayout,
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    pub planes_layout: wgpu::BindGroupLayout,
    pub debanded_layout: wgpu::BindGroupLayout,
    pub table_layout: wgpu::BindGroupLayout,
    pub chroma: [ChromaPasses; 4],
    pub rgb: [ShaderPass; 4],
    pub lut: FusedUnpack,
    pub chain: FusedUnpack,
    pub deband: DebandPasses,
    pub guide: GuidePasses,
}

impl UnpackPasses {
    pub fn chroma(&self, source: UnpackSource) -> &ChromaPasses {
        &self.chroma[source as usize]
    }

    pub fn rgb(&self, source: UnpackSource, output: UnpackOutput) -> &ShaderPass {
        match output {
            UnpackOutput::Transfer => &self.rgb[source as usize],
            UnpackOutput::Lut => &self.lut.rgb[source as usize],
            UnpackOutput::Chain => &self.chain.rgb[source as usize],
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ChromaPasses {
    pub separable: ShaderPass,
    pub polar: ShaderPass,
}

#[derive(Clone, Debug)]
pub(crate) struct GuidePasses {
    pub target_layout: wgpu::BindGroupLayout,
    fit: [ShaderPass; 4],
    pub chroma: ChromaPasses,
}

impl GuidePasses {
    fn new(
        device: &wgpu::Device,
        inputs: [&wgpu::BindGroupLayout; 4],
        source_layout: &wgpu::BindGroupLayout,
        table_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let target_layout = layout(
            device,
            "rusplay-unpack-fit-target",
            &[storage_texture_entry(0, FITTED_CHROMA_FORMAT)],
        );
        let tile = |length: u32| f64::from(length + 2 * FIT_RADIUS);
        let shaders = [
            UNPACK_FIT_SHADER,
            UNPACK_PLANES_FIT_SHADER,
            UNPACK_DEBANDED_FIT_SHADER,
            UNPACK_NORMALIZED_FIT_SHADER,
        ];

        let fit = [0, 1, 2, 3].map(|index| {
            compute_pipeline(
                device,
                "rusplay-unpack-fit",
                &[inputs[index], &target_layout, table_layout],
                shaders[index],
                "unpack_fit",
                FIT_WORKGROUP,
                &[
                    ("FIT_TILE_X", tile(FIT_WORKGROUP.0)),
                    ("FIT_TILE_Y", tile(FIT_WORKGROUP.1)),
                    ("FIT_NOISE_VARIANCE", FIT_NOISE_VARIANCE),
                    ("FIT_CHANCE_AGREEMENT", FIT_CHANCE_AGREEMENT),
                ],
            )
        });
        let chroma = chroma_passes(
            device,
            "rusplay-unpack-guided",
            &[source_layout, &target_layout, table_layout],
            [
                UNPACK_GUIDED_CHROMA_SHADER,
                UNPACK_GUIDED_CHROMA_POLAR_SHADER,
            ],
        );

        Self {
            target_layout,
            fit,
            chroma,
        }
    }

    pub fn fit(&self, source: UnpackSource) -> &ShaderPass {
        &self.fit[source as usize]
    }
}

#[derive(Clone, Debug)]
pub(crate) struct DebandPasses {
    pub target_layout: wgpu::BindGroupLayout,
    pub params_layout: wgpu::BindGroupLayout,
    pub buffer: DebandPlanes,
    pub planes: DebandPlanes,
    pub normalized: DebandPlanes,
}

impl DebandPasses {
    fn new(
        device: &wgpu::Device,
        input_layout: &wgpu::BindGroupLayout,
        planes_layout: &wgpu::BindGroupLayout,
        normalized_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let target_layout = layout(
            device,
            "rusplay-deband-target",
            &[
                storage_texture_entry(0, DEBANDED_LUMA_FORMAT),
                storage_texture_entry(1, CHROMA_FORMAT),
            ],
        );
        let params_layout = layout(
            device,
            "rusplay-deband-params",
            &[uniform_entry(0), uniform_entry(1)],
        );

        let planes = |label: &str, input: &wgpu::BindGroupLayout, shader: &'static str| {
            let layouts = [input, &target_layout, &params_layout];
            let [luma, chroma] = ["deband_luma", "deband_chroma"].map(|entry_point| {
                compute_pipeline(
                    device,
                    &format!("{label}-{entry_point}"),
                    &layouts,
                    shader,
                    entry_point,
                    DEBAND_WORKGROUP,
                    &[],
                )
            });
            DebandPlanes { luma, chroma }
        };

        let buffer = planes("rusplay-deband", input_layout, DEBAND_BUFFER_SHADER);
        let normalized = planes(
            "rusplay-deband-normalized",
            normalized_layout,
            DEBAND_NORMALIZED_SHADER,
        );
        let planes = planes("rusplay-deband-planes", planes_layout, DEBAND_PLANES_SHADER);

        Self {
            target_layout,
            params_layout,
            buffer,
            planes,
            normalized,
        }
    }

    pub fn of(&self, source: UnpackSource) -> Option<&DebandPlanes> {
        match source {
            UnpackSource::Buffer => Some(&self.buffer),
            UnpackSource::Planes => Some(&self.planes),
            UnpackSource::Normalized => Some(&self.normalized),
            UnpackSource::Debanded => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct DebandPlanes {
    pub luma: ShaderPass,
    pub chroma: ShaderPass,
}

#[derive(Clone, Debug)]
pub(crate) struct FusedUnpack {
    pub target_layout: wgpu::BindGroupLayout,
    pub rgb: [ShaderPass; 4],
}

struct FusedUnpackDescriptor<'a> {
    label: &'a str,
    target_entries: &'a [wgpu::BindGroupLayoutEntry],
    shaders: [&'static str; 4],
    constants: &'a [(&'static str, f64)],
}

impl FusedUnpack {
    fn new(
        device: &wgpu::Device,
        inputs: [&wgpu::BindGroupLayout; 4],
        layouts: [&wgpu::BindGroupLayout; 4],
        descriptor: &FusedUnpackDescriptor<'_>,
    ) -> Self {
        let [source_layout, _, _, table_layout] = layouts;
        let target_layout = layout(device, descriptor.label, descriptor.target_entries);

        let rgb = [0, 1, 2, 3].map(|index| {
            compute_pipeline(
                device,
                descriptor.label,
                &[inputs[index], source_layout, &target_layout, table_layout],
                descriptor.shaders[index],
                "unpack_rgb",
                CONVERT_WORKGROUP,
                descriptor.constants,
            )
        });

        Self { target_layout, rgb }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ColorPipelines {
    pub params_layout: wgpu::BindGroupLayout,
    pub analysis_layout: wgpu::BindGroupLayout,
    pub map: ShaderPass,
    pub histogram: ShaderPass,
    pub peak: ShaderPass,
    pub lut_store_layout: wgpu::BindGroupLayout,
    pub lut_bake_layout: wgpu::BindGroupLayout,
    pub lut_bake: ShaderPass,
    pub boundary: BoundaryPipelines,
}

#[derive(Clone, Debug)]
pub(crate) struct BoundaryPipelines {
    pub store_layout: wgpu::BindGroupLayout,
    pub params_layout: wgpu::BindGroupLayout,
    pub bake: ShaderPass,
    pub erosion_layout: wgpu::BindGroupLayout,
    pub erode: ShaderPass,
}

impl BoundaryPipelines {
    fn new(device: &wgpu::Device, gamut_constants: &[(&'static str, f64)]) -> Self {
        let store_layout = layout(
            device,
            "rusplay-color-boundary-store",
            &[storage_texture_entry(0, BOUNDARY_TABLE_FORMAT)],
        );
        let params_layout = layout(device, "rusplay-color-boundary-params", &[uniform_entry(0)]);
        let erosion_layout = layout(
            device,
            "rusplay-color-boundary-erosion",
            &[uniform_entry(0), texture_entry(2)],
        );

        Self {
            bake: compute_pipeline(
                device,
                "rusplay-color-boundary-bake",
                &[&store_layout, &params_layout],
                COLOR_BOUNDARY_BAKE_SHADER,
                "bake_boundary",
                BOUNDARY_BAKE_WORKGROUP,
                gamut_constants,
            ),
            erode: compute_pipeline(
                device,
                "rusplay-color-boundary-erode",
                &[&store_layout, &erosion_layout],
                COLOR_BOUNDARY_ERODE_SHADER,
                "erode_boundary",
                BOUNDARY_ERODE_WORKGROUP,
                gamut_constants,
            ),
            store_layout,
            params_layout,
            erosion_layout,
        }
    }
}

fn gamut_constants() -> [(&'static str, f64); 13] {
    [
        ("BOUNDARY_COARSE_STEPS", f64::from(BOUNDARY_COARSE_STEPS)),
        (
            "BOUNDARY_APPROACH_STEPS",
            f64::from(BOUNDARY_APPROACH_STEPS),
        ),
        ("BOUNDARY_WINDOW_STEPS", f64::from(BOUNDARY_WINDOW_STEPS)),
        ("BOUNDARY_WINDOW_START", BOUNDARY_WINDOW_START),
        ("BOUNDARY_SUBSTEPS", f64::from(BOUNDARY_SUBSTEPS)),
        ("BOUNDARY_LOWER_TOLERANCE", BOUNDARY_LOWER_TOLERANCE),
        ("BOUNDARY_UPPER_TOLERANCE", BOUNDARY_UPPER_TOLERANCE),
        ("BOUNDARY_RAMP_CENTRE", BOUNDARY_RAMP_CENTRE),
        ("BOUNDARY_REACH", BOUNDARY_REACH),
        ("BOUNDARY_HEADROOM", BOUNDARY_HEADROOM),
        ("BOUNDARY_HUE_SLOPE", BOUNDARY_HUE_SLOPE),
        (
            "BOUNDARY_EROSION_COLUMNS",
            f64::from(boundary_erosion_columns()),
        ),
        ("COMPRESSION_POWER", COMPRESSION_POWER),
    ]
}

impl ColorPipelines {
    fn new(
        device: &wgpu::Device,
        source_layout: &wgpu::BindGroupLayout,
        destination_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let params_layout = layout(
            device,
            "rusplay-color-params",
            &[uniform_entry(0), storage_buffer_entry(1), texture_entry(2)],
        );
        let analysis_layout = layout(
            device,
            "rusplay-color-analysis",
            &[
                uniform_entry(0),
                writable_storage_buffer_entry(1),
                writable_storage_buffer_entry(2),
            ],
        );
        let gamut_constants = gamut_constants();

        let map = compute_pipeline(
            device,
            "rusplay-color-map",
            &[source_layout, destination_layout, &params_layout],
            COLOR_MAP_SHADER,
            "map_color",
            COLOR_WORKGROUP,
            &gamut_constants,
        );
        let lut_store_layout = layout(
            device,
            "rusplay-color-lut-store",
            &[storage_texture_3d_entry(0, LUT_FORMAT)],
        );
        let lut_bake_layout = layout(device, "rusplay-color-lut-bake", &[uniform_entry(0)]);

        let lut_bake = compute_pipeline(
            device,
            "rusplay-color-lut-bake",
            &[&lut_store_layout, &params_layout, &lut_bake_layout],
            COLOR_LUT_BAKE_SHADER,
            "bake_lut",
            LUT_BAKE_WORKGROUP,
            &gamut_constants,
        );
        let bins = [("HISTOGRAM_BINS", f64::from(HISTOGRAM_BINS))];
        let histogram = compute_pipeline(
            device,
            "rusplay-color-histogram",
            &[source_layout, &analysis_layout],
            COLOR_HISTOGRAM_SHADER,
            "measure_histogram",
            HISTOGRAM_WORKGROUP,
            &bins,
        );
        let peak = compute_pipeline(
            device,
            "rusplay-color-peak",
            &[&analysis_layout],
            COLOR_PEAK_SHADER,
            "detect_peak",
            PEAK_WORKGROUP,
            &bins,
        );

        Self {
            params_layout,
            analysis_layout,
            map,
            histogram,
            peak,
            lut_store_layout,
            lut_bake_layout,
            lut_bake,
            boundary: BoundaryPipelines::new(device, &gamut_constants),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ConvertPipelines {
    pub output_layout: wgpu::BindGroupLayout,
    pub chroma_target_layout: wgpu::BindGroupLayout,
    pub params_layout: wgpu::BindGroupLayout,
    pub table_layout: wgpu::BindGroupLayout,
    pub direct: ShaderPass,
    pub stacked: ShaderPass,
    pub rows: ShaderPass,
    pub full: ShaderPass,
    pub polar_chroma: ShaderPass,
    pub pack_chroma: ShaderPass,
}

impl ConvertPipelines {
    fn new(
        device: &wgpu::Device,
        source_layout: &wgpu::BindGroupLayout,
        polar_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let output_layout = layout(
            device,
            "rusplay-convert-output",
            &[writable_storage_buffer_entry(0)],
        );
        let chroma_target_layout = layout(
            device,
            "rusplay-convert-chroma-target",
            &[storage_texture_entry(0, CHROMA_FORMAT)],
        );
        let params_layout = layout(device, "rusplay-convert-params", &[uniform_entry(0)]);
        let table_layout = layout(
            device,
            "rusplay-convert-table",
            &[
                uniform_entry(0),
                storage_buffer_entry(1),
                storage_buffer_entry(2),
            ],
        );

        let direct = compute_pipeline(
            device,
            "rusplay-convert-direct",
            &[source_layout, &output_layout, &params_layout],
            CONVERT_DIRECT_SHADER,
            "convert_direct",
            CONVERT_WORKGROUP,
            &[],
        );
        let stacked = compute_pipeline(
            device,
            "rusplay-convert-stacked",
            &[source_layout, &output_layout, &params_layout],
            CONVERT_STACKED_SHADER,
            "convert_stacked",
            CONVERT_WORKGROUP,
            &[],
        );
        let rows = compute_pipeline(
            device,
            "rusplay-convert-rows",
            &[
                source_layout,
                &output_layout,
                &table_layout,
                &chroma_target_layout,
            ],
            CONVERT_ROWS_SHADER,
            "convert_rows",
            CONVERT_ROWS_WORKGROUP,
            &[("MAX_CHROMA_TAPS", f64::from(MAX_CHROMA_TAPS))],
        );
        let full = compute_pipeline(
            device,
            "rusplay-convert-full",
            &[
                source_layout,
                &output_layout,
                &params_layout,
                &chroma_target_layout,
            ],
            CONVERT_FULL_SHADER,
            "convert_full",
            CONVERT_WORKGROUP,
            &[],
        );
        let polar_chroma = compute_pipeline(
            device,
            "rusplay-resample-polar-chroma",
            &[source_layout, &chroma_target_layout, polar_layout],
            POLAR_CHROMA_SHADER,
            "resample_polar",
            POLAR_WORKGROUP,
            &[],
        );
        let pack_chroma = compute_pipeline(
            device,
            "rusplay-pack-chroma",
            &[source_layout, &output_layout, &table_layout],
            PACK_CHROMA_SHADER,
            "pack_chroma",
            CONVERT_WORKGROUP,
            &[],
        );

        Self {
            output_layout,
            chroma_target_layout,
            params_layout,
            table_layout,
            direct,
            stacked,
            rows,
            full,
            polar_chroma,
            pack_chroma,
        }
    }
}

impl ScalePipelines {
    pub fn new(device: &wgpu::Device) -> Self {
        let source_layout = layout(device, "rusplay-scale-source", &[texture_entry(0)]);
        let destination_layout = layout(
            device,
            "rusplay-scale-destination",
            &[storage_texture_entry(0, INTERMEDIATE_FORMAT)],
        );
        let separable_layout = layout(
            device,
            "rusplay-scale-separable",
            &[
                storage_buffer_entry(0),
                storage_buffer_entry(1),
                storage_buffer_entry(2),
                uniform_entry(3),
            ],
        );

        let separable = compute_pipeline(
            device,
            "rusplay-resample",
            &[&source_layout, &destination_layout, &separable_layout],
            RESAMPLE_SHADER,
            "resample",
            SEPARABLE_WORKGROUP,
            &[],
        );

        let polar_layout = layout(
            device,
            "rusplay-scale-polar",
            &[storage_buffer_entry(0), uniform_entry(1)],
        );
        let polar = compute_pipeline(
            device,
            "rusplay-resample-polar",
            &[&source_layout, &destination_layout, &polar_layout],
            POLAR_SHADER,
            "resample_polar",
            POLAR_WORKGROUP,
            &[],
        );

        let convert = ConvertPipelines::new(device, &source_layout, &polar_layout);
        let color = ColorPipelines::new(device, &source_layout, &destination_layout);
        let linearise = LinearisePipelines::new(device, &source_layout, &destination_layout);

        let unpack = unpack_passes(
            device,
            [
                &source_layout,
                &destination_layout,
                &convert.chroma_target_layout,
            ],
        );

        Self {
            source_layout,
            destination_layout,
            separable_layout,
            separable,
            polar_layout,
            polar,
            convert,
            unpack,
            color,
            linearise,
        }
    }

    pub(crate) fn source_group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        view_group(device, &self.source_layout, view)
    }

    pub(crate) fn destination_group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        view_group(device, &self.destination_layout, view)
    }
}

fn unpack_passes(device: &wgpu::Device, layouts: [&wgpu::BindGroupLayout; 3]) -> UnpackPasses {
    let input_layout = layout(device, "rusplay-unpack-input", &[storage_buffer_entry(0)]);
    let planes_layout = layout(
        device,
        "rusplay-unpack-planes",
        &[uint_texture_entry(0), uint_texture_entry(1)],
    );
    let debanded_layout = layout(
        device,
        "rusplay-unpack-debanded",
        &[texture_entry(0), texture_entry(1)],
    );
    let table_layout = layout(
        device,
        "rusplay-unpack-table",
        &[
            uniform_entry(0),
            storage_buffer_entry(1),
            storage_buffer_entry(2),
            storage_buffer_entry(3),
        ],
    );
    let [source_layout, destination_layout, chroma_target_layout] = layouts;

    let layouts = [
        source_layout,
        destination_layout,
        chroma_target_layout,
        &table_layout,
    ];

    let (buffer_chroma, buffer_rgb) = unpack_pair(
        device,
        "rusplay-unpack",
        &input_layout,
        layouts,
        [
            UNPACK_CHROMA_SHADER,
            UNPACK_CHROMA_POLAR_SHADER,
            UNPACK_RGB_SHADER,
        ],
    );
    let (planes_chroma, planes_rgb) = unpack_pair(
        device,
        "rusplay-unpack-planes",
        &planes_layout,
        layouts,
        [
            UNPACK_PLANES_CHROMA_SHADER,
            UNPACK_PLANES_CHROMA_POLAR_SHADER,
            UNPACK_PLANES_RGB_SHADER,
        ],
    );
    let (debanded_chroma, debanded_rgb) = unpack_pair(
        device,
        "rusplay-unpack-debanded",
        &debanded_layout,
        layouts,
        [
            UNPACK_DEBANDED_CHROMA_SHADER,
            UNPACK_DEBANDED_CHROMA_POLAR_SHADER,
            UNPACK_DEBANDED_RGB_SHADER,
        ],
    );
    let (normalized_chroma, normalized_rgb) = unpack_pair(
        device,
        "rusplay-unpack-normalized",
        &debanded_layout,
        layouts,
        [
            UNPACK_NORMALIZED_CHROMA_SHADER,
            UNPACK_NORMALIZED_CHROMA_POLAR_SHADER,
            UNPACK_NORMALIZED_RGB_SHADER,
        ],
    );
    let inputs = [
        &input_layout,
        &planes_layout,
        &debanded_layout,
        &debanded_layout,
    ];

    let (lut, chain) = fused_unpacks(device, inputs, layouts);
    let deband = DebandPasses::new(device, &input_layout, &planes_layout, &debanded_layout);
    let guide = GuidePasses::new(device, inputs, source_layout, &table_layout);

    UnpackPasses {
        input_layout,
        planes_layout,
        debanded_layout,
        table_layout,
        chroma: [
            buffer_chroma,
            planes_chroma,
            debanded_chroma,
            normalized_chroma,
        ],
        rgb: [buffer_rgb, planes_rgb, debanded_rgb, normalized_rgb],
        lut,
        chain,
        deband,
        guide,
    }
}

fn fused_unpacks(
    device: &wgpu::Device,
    inputs: [&wgpu::BindGroupLayout; 4],
    layouts: [&wgpu::BindGroupLayout; 4],
) -> (FusedUnpack, FusedUnpack) {
    let lut = FusedUnpack::new(
        device,
        inputs,
        layouts,
        &FusedUnpackDescriptor {
            label: "rusplay-unpack-lut",
            target_entries: &[
                storage_texture_entry(0, INTERMEDIATE_FORMAT),
                texture_3d_entry(1),
                uniform_entry(2),
            ],
            shaders: [
                UNPACK_RGB_LUT_SHADER,
                UNPACK_PLANES_RGB_LUT_SHADER,
                UNPACK_DEBANDED_RGB_LUT_SHADER,
                UNPACK_NORMALIZED_RGB_LUT_SHADER,
            ],
            constants: &[],
        },
    );
    let chain = FusedUnpack::new(
        device,
        inputs,
        layouts,
        &FusedUnpackDescriptor {
            label: "rusplay-unpack-chain",
            target_entries: &[
                storage_texture_entry(0, INTERMEDIATE_FORMAT),
                uniform_entry(1),
                storage_buffer_entry(2),
                texture_entry(3),
                uniform_entry(4),
            ],
            shaders: [
                UNPACK_RGB_CHAIN_SHADER,
                UNPACK_PLANES_RGB_CHAIN_SHADER,
                UNPACK_DEBANDED_RGB_CHAIN_SHADER,
                UNPACK_NORMALIZED_RGB_CHAIN_SHADER,
            ],
            constants: &gamut_constants(),
        },
    );

    (lut, chain)
}

fn unpack_pair(
    device: &wgpu::Device,
    label: &str,
    input_layout: &wgpu::BindGroupLayout,
    layouts: [&wgpu::BindGroupLayout; 4],
    shaders: [&'static str; 3],
) -> (ChromaPasses, ShaderPass) {
    let [
        source_layout,
        destination_layout,
        chroma_target_layout,
        table_layout,
    ] = layouts;
    let [separable_shader, polar_shader, rgb_shader] = shaders;

    let chroma = chroma_passes(
        device,
        label,
        &[input_layout, chroma_target_layout, table_layout],
        [separable_shader, polar_shader],
    );
    let rgb = compute_pipeline(
        device,
        &format!("{label}-rgb"),
        &[
            input_layout,
            source_layout,
            destination_layout,
            table_layout,
        ],
        rgb_shader,
        "unpack_rgb",
        CONVERT_WORKGROUP,
        &[],
    );

    (chroma, rgb)
}

fn chroma_passes(
    device: &wgpu::Device,
    label: &str,
    layouts: &[&wgpu::BindGroupLayout],
    [separable_shader, polar_shader]: [&'static str; 2],
) -> ChromaPasses {
    let separable = compute_pipeline(
        device,
        &format!("{label}-chroma"),
        layouts,
        separable_shader,
        "unpack_chroma",
        CONVERT_WORKGROUP,
        &[],
    );
    let polar = compute_pipeline(
        device,
        &format!("{label}-chroma-polar"),
        layouts,
        polar_shader,
        "unpack_chroma_polar",
        POLAR_CHROMA_WORKGROUP,
        &[("POLAR_CHROMA_TILE", f64::from(POLAR_CHROMA_TILE))],
    );

    ChromaPasses { separable, polar }
}

pub(crate) fn layout(
    device: &wgpu::Device,
    label: &str,
    entries: &[wgpu::BindGroupLayoutEntry],
) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries,
    })
}

pub(crate) fn compute_pipeline(
    device: &wgpu::Device,
    label: &str,
    layouts: &[&wgpu::BindGroupLayout],
    shader: &'static str,
    entry_point: &'static str,
    workgroup: (u32, u32),
    overrides: &[(&'static str, f64)],
) -> ShaderPass {
    let constants = [
        ("WORKGROUP_X", f64::from(workgroup.0)),
        ("WORKGROUP_Y", f64::from(workgroup.1)),
    ]
    .into_iter()
    .chain(overrides.iter().copied())
    .collect();

    ShaderPass {
        pipeline: Arc::new(ShaderPipeline {
            device: device.clone(),
            label: label.to_owned(),
            layouts: layouts.iter().map(|layout| (*layout).clone()).collect(),
            shader,
            entry_point,
            constants,
            compiled: OnceLock::new(),
        }),
        workgroup,
    }
}

pub(crate) fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    compute_entry(
        binding,
        wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
    )
}

fn texture_3d_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    compute_entry(
        binding,
        wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D3,
            multisampled: false,
        },
    )
}

fn storage_texture_3d_entry(
    binding: u32,
    format: wgpu::TextureFormat,
) -> wgpu::BindGroupLayoutEntry {
    compute_entry(
        binding,
        wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format,
            view_dimension: wgpu::TextureViewDimension::D3,
        },
    )
}

fn uint_texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    compute_entry(
        binding,
        wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Uint,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
    )
}

pub(crate) fn storage_texture_entry(
    binding: u32,
    format: wgpu::TextureFormat,
) -> wgpu::BindGroupLayoutEntry {
    compute_entry(
        binding,
        wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format,
            view_dimension: wgpu::TextureViewDimension::D2,
        },
    )
}

pub(crate) fn storage_buffer_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    buffer_entry(
        binding,
        wgpu::BufferBindingType::Storage { read_only: true },
    )
}

pub(crate) fn writable_storage_buffer_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    buffer_entry(
        binding,
        wgpu::BufferBindingType::Storage { read_only: false },
    )
}

pub(crate) fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    buffer_entry(binding, wgpu::BufferBindingType::Uniform)
}

fn buffer_entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    compute_entry(
        binding,
        wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
    )
}

fn compute_entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty,
        count: None,
    }
}

pub(crate) fn view_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("rusplay-scale-view"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(view),
        }],
    })
}

pub(crate) fn buffer_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    buffers: &[&wgpu::Buffer],
) -> wgpu::BindGroup {
    let entries: Vec<wgpu::BindGroupEntry<'_>> = (0..)
        .zip(buffers)
        .map(|(binding, buffer)| wgpu::BindGroupEntry {
            binding,
            resource: buffer.as_entire_binding(),
        })
        .collect();

    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}

pub(crate) trait NativeBytes: Copy {
    fn native_bytes(self) -> [u8; 4];
}

impl NativeBytes for i32 {
    fn native_bytes(self) -> [u8; 4] {
        self.to_ne_bytes()
    }
}

impl NativeBytes for f32 {
    fn native_bytes(self) -> [u8; 4] {
        self.to_ne_bytes()
    }
}

impl NativeBytes for u32 {
    fn native_bytes(self) -> [u8; 4] {
        self.to_ne_bytes()
    }
}

pub(crate) fn to_bytes<T: NativeBytes>(values: &[T]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.native_bytes())
        .collect()
}

pub(crate) fn storage_buffer<T: NativeBytes>(
    device: &wgpu::Device,
    label: &str,
    values: &[T],
) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: &to_bytes(values),
        usage: wgpu::BufferUsages::STORAGE,
    })
}

pub(crate) fn uniform_buffer(device: &wgpu::Device, label: &str, contents: &[u8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents,
        usage: wgpu::BufferUsages::UNIFORM,
    })
}

pub(crate) fn storage_texture(
    device: &wgpu::Device,
    label: &str,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

pub(crate) fn dispatch(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    pass: &ShaderPass,
    groups: &[&wgpu::BindGroup],
    size: (u32, u32),
) {
    dispatch_layers(encoder, label, pass, groups, size, 1);
}

pub(crate) fn dispatch_layers(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    pass: &ShaderPass,
    groups: &[&wgpu::BindGroup],
    size: (u32, u32),
    layers: u32,
) {
    let pipeline = pass.pipeline();
    let mut compute = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some(label),
        timestamp_writes: None,
    });

    compute.set_pipeline(pipeline);

    for (index, group) in (0..).zip(groups) {
        compute.set_bind_group(index, *group, &[]);
    }

    compute.dispatch_workgroups(
        size.0.div_ceil(pass.workgroup.0),
        size.1.div_ceil(pass.workgroup.1),
        layers,
    );
}
