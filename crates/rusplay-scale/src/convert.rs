pub use rusplay_core::ChromaSiting;
use rusplay_core::{
    BitDepth, ChromaSubsampling, ColorRange, HdrLevels, MatrixCoefficients, PixelFormat,
    Resolution, ScaleFilter, TransferFunction,
};

use crate::{
    Geometry, Kernel, Reconfigured, ScaleError, TapTable,
    gpu::{
        self, CHROMA_FORMAT, ScalePipelines, buffer_group, storage_buffer, uniform_buffer,
        view_group,
    },
    polar::{PolarGeometry, PolarPlan},
    scaler::{GroupCache, resolution_pair},
    stacked::StackedPicture,
};

pub const DEFAULT_ROW_ALIGNMENT: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;

const MIN_ROW_ALIGNMENT: u32 = 4;
const WORD_BYTES: u64 = 4;
const LEFT_SITING_PHASE: f64 = -0.5;
const SUBSAMPLING_RATIO: f32 = 2.0;
const TRANSFER_NONE: u32 = 0;
const TRANSFER_SRGB: u32 = 1;
const TRANSFER_BT709: u32 = 2;
const TRANSFER_PQ: u32 = 3;
const TRANSFER_HLG: u32 = 4;
const TRANSFER_GAMMA22: u32 = 5;
pub(crate) const HLG_REFERENCE_PEAK_NITS: f64 = 1000.0;
pub(crate) const HLG_REFERENCE_GAMMA: f64 = 1.2;
pub(crate) const HLG_GAMMA_PER_DECADE: f64 = 0.42;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum PlaneLayout {
    Planar,
    PlanarHigh,
    SemiPlanar,
    Stacked,
}

impl PlaneLayout {
    pub(crate) fn stacked(self, picture: Resolution) -> Option<StackedPicture> {
        match self {
            Self::Planar | Self::PlanarHigh | Self::SemiPlanar => None,

            Self::Stacked => Some(StackedPicture::new(picture)),
        }
    }

    pub fn coded_resolution(self, picture: Resolution) -> Resolution {
        self.stacked(picture)
            .map_or(picture, |stacked| stacked.coded)
    }

    pub fn coded_format(self, format: PixelFormat) -> PixelFormat {
        match self {
            Self::Planar | Self::PlanarHigh | Self::SemiPlanar => format,

            Self::Stacked => PixelFormat {
                chroma: ChromaSubsampling::Yuv420,
                ..format
            },
        }
    }

    pub(crate) const fn is_planar(self) -> bool {
        matches!(self, Self::Planar | Self::PlanarHigh)
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum InputLight {
    Linear,
    Encoded,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum SampleAlignment {
    Low,
    High,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum PlaneContent {
    Luma,
    Cb,
    Cr,
    CbCr,
}

impl PlaneContent {
    pub const fn samples_per_pixel(self) -> u32 {
        match self {
            Self::Luma | Self::Cb | Self::Cr => 1,
            Self::CbCr => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConvertSettings {
    pub resolution: Resolution,
    pub format: PixelFormat,
    pub layout: PlaneLayout,
    pub matrix: MatrixCoefficients,
    pub range: ColorRange,
    pub transfer: TransferFunction,
    pub hdr: HdrLevels,
    pub input: InputLight,
    pub chroma_filter: ScaleFilter,
    pub chroma_siting: ChromaSiting,
    pub row_alignment: u32,
    pub extent_alignment: u32,
}

impl ConvertSettings {
    fn validate(&self) -> Result<(), ScaleError> {
        if self.resolution.pixel_count() == 0 {
            return Err(ScaleError::EmptySource(self.resolution));
        }

        if !self.extent_alignment.is_power_of_two() {
            return Err(ScaleError::ExtentAlignmentInvalid(self.extent_alignment));
        }

        if !self.hdr.reference_white_in_range() {
            return Err(ScaleError::ReferenceWhiteOutOfRange(
                self.hdr.reference_white_nits,
            ));
        }

        if !self.hdr.peak_in_range() {
            return Err(ScaleError::PeakLuminanceOutOfRange(self.hdr.peak_nits));
        }

        Ok(())
    }

    fn transfer_code(&self) -> u32 {
        match (self.input, self.transfer) {
            (InputLight::Encoded, _) | (InputLight::Linear, TransferFunction::Linear) => {
                TRANSFER_NONE
            }

            (InputLight::Linear, TransferFunction::Srgb) => TRANSFER_SRGB,
            (InputLight::Linear, TransferFunction::Bt709) => TRANSFER_BT709,
            (InputLight::Linear, TransferFunction::Pq) => TRANSFER_PQ,
            (InputLight::Linear, TransferFunction::Hlg) => TRANSFER_HLG,
            (InputLight::Linear, TransferFunction::Gamma22) => TRANSFER_GAMMA22,
        }
    }

    pub(crate) fn hdr_scale(&self) -> f64 {
        let white = f64::from(self.hdr.reference_white_nits);
        match self.transfer {
            TransferFunction::Hlg => white / f64::from(self.hdr.peak_nits),
            _ => white / f64::from(HdrLevels::MAX_NITS),
        }
    }

    pub(crate) fn hlg_exponent(&self) -> f64 {
        let peak = f64::from(self.hdr.peak_nits);
        let gamma =
            HLG_REFERENCE_GAMMA + HLG_GAMMA_PER_DECADE * (peak / HLG_REFERENCE_PEAK_NITS).log10();

        (1.0 - gamma) / gamma
    }

    pub(crate) fn polar_chroma(&self) -> bool {
        Kernel::new(self.chroma_filter).geometry() == Geometry::Polar
            && self.format.chroma != ChromaSubsampling::Yuv444
    }

    pub(crate) fn polar_chroma_geometry(&self) -> PolarGeometry {
        #[allow(clippy::cast_possible_truncation)]
        let phase = downsample_phase(self.chroma_siting) as f32;

        let vertical_ratio = match self.format.chroma {
            ChromaSubsampling::Yuv420 => SUBSAMPLING_RATIO,
            ChromaSubsampling::Yuv422 | ChromaSubsampling::Yuv444 => 1.0,
        };
        let geometry = PolarGeometry::with_ratio(
            self.chroma_filter,
            resolution_pair(self.resolution),
            self.chroma_size(),
            (SUBSAMPLING_RATIO, vertical_ratio),
            (phase, 0.0),
        );

        match self.format.chroma {
            ChromaSubsampling::Yuv420 => geometry,

            ChromaSubsampling::Yuv422 | ChromaSubsampling::Yuv444 => {
                geometry.with_identity_vertical()
            }
        }
    }

    pub fn chroma_size(&self) -> (u32, u32) {
        chroma_size(self.resolution, self.format.chroma)
    }

    pub fn coded_resolution(&self) -> Resolution {
        self.layout.coded_resolution(self.resolution)
    }

    pub fn coded_format(&self) -> PixelFormat {
        self.layout.coded_format(self.format)
    }

    pub fn extent(&self) -> Resolution {
        padded_extent(self.coded_resolution(), self.extent_alignment)
    }

    pub fn quantization(&self) -> Quantization {
        Quantization::new(self.format.depth, self.range)
    }

    pub(crate) fn chroma_tables(&self) -> (TapTable, TapTable) {
        let kernel = Kernel::new(self.chroma_filter);
        let (width, height) = resolution_pair(self.resolution);
        let (chroma_width, chroma_height) = self.chroma_size();
        let phase = downsample_phase(self.chroma_siting);

        if self.polar_chroma() {
            return (
                TapTable::identity(chroma_width),
                TapTable::identity(chroma_height),
            );
        }

        let horizontal = match self.format.chroma {
            ChromaSubsampling::Yuv444 => TapTable::identity(width),

            ChromaSubsampling::Yuv420 | ChromaSubsampling::Yuv422 => {
                TapTable::build_with_phase(kernel, 2 * chroma_width, chroma_width, phase)
            }
        };
        let vertical = match self.format.chroma {
            ChromaSubsampling::Yuv420 => TapTable::build(kernel, 2 * chroma_height, chroma_height),
            ChromaSubsampling::Yuv422 | ChromaSubsampling::Yuv444 => TapTable::identity(height),
        };

        (horizontal, vertical)
    }
}

pub(crate) const fn downsample_phase(siting: ChromaSiting) -> f64 {
    match siting {
        ChromaSiting::Left => LEFT_SITING_PHASE,
        ChromaSiting::Center => 0.0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quantization {
    pub luma: (f64, f64),
    pub chroma: (f64, f64),
    pub max_code: u32,
}

impl Quantization {
    pub fn new(depth: BitDepth, range: ColorRange) -> Self {
        let bits = depth.bits();
        let max_code = (1_u32 << bits) - 1;
        let step = f64::from(1_u32 << (bits - 8));

        let (luma, chroma) = match range {
            ColorRange::Full => (
                (f64::from(max_code), 0.0),
                (f64::from(max_code), f64::from(1_u32 << (bits - 1))),
            ),
            ColorRange::Limited => ((219.0 * step, 16.0 * step), (224.0 * step, 128.0 * step)),
        };

        Self {
            luma,
            chroma,
            max_code,
        }
    }
}

pub fn padded_extent(resolution: Resolution, alignment: u32) -> Resolution {
    let alignment = alignment.max(1);

    Resolution::new(
        resolution.width.next_multiple_of(alignment),
        resolution.height.next_multiple_of(alignment),
    )
}

pub(crate) fn chroma_size(resolution: Resolution, chroma: ChromaSubsampling) -> (u32, u32) {
    let (width, height) = resolution_pair(resolution);

    match chroma {
        ChromaSubsampling::Yuv420 => (width.div_ceil(2), height.div_ceil(2)),
        ChromaSubsampling::Yuv422 => (width.div_ceil(2), height),
        ChromaSubsampling::Yuv444 => (width, height),
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct Plane {
    pub content: PlaneContent,
    pub offset: u64,
    pub stride: u32,
    pub width: u32,
    pub height: u32,
    pub rows: u32,
}

impl Plane {
    pub fn size(&self) -> u64 {
        u64::from(self.stride) * u64::from(self.rows)
    }
}

#[derive(Clone, Copy, Debug)]
struct PlaneShape {
    visible: (u32, u32),
    padded: (u32, u32),
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct FrameLayout {
    pub planes: Vec<Plane>,
    pub size: u64,
    pub depth: BitDepth,
    pub bytes_per_sample: u32,
    pub alignment: SampleAlignment,
}

impl FrameLayout {
    pub fn new(settings: &ConvertSettings) -> Result<Self, ScaleError> {
        Self::packed(
            settings.resolution,
            settings.format,
            settings.layout,
            settings.row_alignment,
            settings.extent_alignment,
        )
    }

    pub fn packed(
        resolution: Resolution,
        format: PixelFormat,
        layout: PlaneLayout,
        alignment: u32,
        extent_alignment: u32,
    ) -> Result<Self, ScaleError> {
        if alignment < MIN_ROW_ALIGNMENT || !alignment.is_power_of_two() {
            return Err(ScaleError::RowAlignmentInvalid(alignment));
        }

        if !extent_alignment.is_power_of_two() {
            return Err(ScaleError::ExtentAlignmentInvalid(extent_alignment));
        }

        if layout.stacked(resolution).is_some() {
            StackedPicture::check(format, extent_alignment)?;
        }

        let resolution = layout.coded_resolution(resolution);
        let format = layout.coded_format(format);
        let depth = format.depth;
        let bytes_per_sample = if depth.bits() <= 8 { 1 } else { 2 };
        let extent = padded_extent(resolution, extent_alignment);

        let luma = PlaneShape {
            visible: resolution_pair(resolution),
            padded: resolution_pair(extent),
        };
        let chroma = PlaneShape {
            visible: chroma_size(resolution, format.chroma),
            padded: chroma_size(extent, format.chroma),
        };

        let shapes: &[(PlaneContent, PlaneShape)] = match layout {
            PlaneLayout::Planar | PlaneLayout::PlanarHigh => &[
                (PlaneContent::Luma, luma),
                (PlaneContent::Cb, chroma),
                (PlaneContent::Cr, chroma),
            ],

            PlaneLayout::SemiPlanar | PlaneLayout::Stacked => {
                &[(PlaneContent::Luma, luma), (PlaneContent::CbCr, chroma)]
            }
        };

        let mut planes = Vec::with_capacity(shapes.len());
        let mut size = 0_u64;

        for &(content, shape) in shapes {
            let ((plane_width, plane_height), (columns, rows)) = (shape.visible, shape.padded);
            let row_bytes = u64::from(columns)
                * u64::from(content.samples_per_pixel())
                * u64::from(bytes_per_sample);
            let stride = u32::try_from(row_bytes.next_multiple_of(u64::from(alignment)))
                .map_err(|_| ScaleError::FrameTooLarge { bytes: row_bytes })?;

            let plane = Plane {
                content,
                offset: size,
                stride,
                width: plane_width,
                height: plane_height,
                rows,
            };

            size += plane.size();
            planes.push(plane);
        }

        if size / WORD_BYTES > u64::from(u32::MAX) {
            return Err(ScaleError::FrameTooLarge { bytes: size });
        }

        Ok(Self {
            planes,
            size,
            depth,
            bytes_per_sample,
            alignment: match (layout, bytes_per_sample) {
                (PlaneLayout::Planar, _) | (_, 1) => SampleAlignment::Low,
                _ => SampleAlignment::High,
            },
        })
    }

    pub fn sample_shift(&self) -> u32 {
        match self.alignment {
            SampleAlignment::Low => 0,
            SampleAlignment::High => 8 * self.bytes_per_sample - u32::from(self.depth.bits()),
        }
    }

    pub fn plane(&self, content: PlaneContent) -> Option<&Plane> {
        self.planes.iter().find(|plane| plane.content == content)
    }
}

#[derive(Clone, Debug)]
pub struct YuvFrame {
    buffer: wgpu::Buffer,
    layout: FrameLayout,
}

impl YuvFrame {
    pub(crate) fn from_parts(buffer: wgpu::Buffer, layout: FrameLayout) -> Self {
        Self { buffer, layout }
    }

    pub fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }

    pub fn layout(&self) -> &FrameLayout {
        &self.layout
    }
}

#[derive(Debug)]
pub struct ColorConverter {
    pipelines: ScalePipelines,
    settings: ConvertSettings,
    layout: FrameLayout,
    plan: ConvertPlan,
    sources: GroupCache<wgpu::TextureView>,
    outputs: GroupCache<wgpu::Buffer>,
}

impl ColorConverter {
    pub fn new(
        pipelines: &ScalePipelines,
        device: &wgpu::Device,
        settings: ConvertSettings,
    ) -> Result<Self, ScaleError> {
        settings.validate()?;

        let layout = FrameLayout::new(&settings)?;

        Ok(Self {
            pipelines: pipelines.clone(),
            plan: ConvertPlan::new(pipelines, device, &settings, &layout)?,
            settings,
            layout,
            sources: GroupCache::default(),
            outputs: GroupCache::default(),
        })
    }

    pub fn set_frame_capacity(&mut self, frames: usize) {
        self.sources.set_capacity(frames);
        self.outputs.set_capacity(frames);
    }

    pub fn settings(&self) -> ConvertSettings {
        self.settings
    }

    pub fn layout(&self) -> &FrameLayout {
        &self.layout
    }

    pub fn create_frame(&self, device: &wgpu::Device) -> YuvFrame {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rusplay-yuv-frame"),
            size: self.layout.size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        YuvFrame {
            buffer,
            layout: self.layout.clone(),
        }
    }

    pub fn configure(
        &mut self,
        device: &wgpu::Device,
        settings: ConvertSettings,
    ) -> Result<Reconfigured, ScaleError> {
        if settings == self.settings {
            return Ok(Reconfigured::Unchanged);
        }

        settings.validate()?;

        let layout = FrameLayout::new(&settings)?;

        self.plan = ConvertPlan::new(&self.pipelines, device, &settings, &layout)?;
        self.settings = settings;
        self.layout = layout;
        Ok(Reconfigured::Tables)
    }

    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        frame: &YuvFrame,
    ) -> Result<(), ScaleError> {
        if frame.layout != self.layout {
            return Err(ScaleError::FrameLayoutMismatch);
        }

        let pipelines = &self.pipelines;
        let source_group = self
            .sources
            .get_or_create(source, || pipelines.source_group(device, source));
        let output_group = self.outputs.get_or_create(&frame.buffer, || {
            buffer_group(
                device,
                "rusplay-convert-output",
                &pipelines.convert.output_layout,
                &[&frame.buffer],
            )
        });

        self.plan
            .encode(pipelines, encoder, &source_group, &output_group);
        Ok(())
    }
}

#[derive(Debug)]
struct ConvertPlan {
    luma_words: (u32, u32),
    path: ChromaPath,
}

#[derive(Debug)]
enum ChromaPath {
    Direct {
        group: wgpu::BindGroup,
    },
    Stacked {
        group: wgpu::BindGroup,
        blocks: (u32, u32),
    },
    Rows {
        rows_group: wgpu::BindGroup,
        pack: PackStage,
    },
    Polar {
        full_group: wgpu::BindGroup,
        full_target: wgpu::BindGroup,
        full_source: wgpu::BindGroup,
        resample: PolarPlan,
        pack: PackStage,
    },
}

#[derive(Debug)]
struct PackStage {
    target: wgpu::BindGroup,
    source: wgpu::BindGroup,
    group: wgpu::BindGroup,
    words: (u32, u32),
    layers: u32,
}

impl PackStage {
    fn new(
        pipelines: &ScalePipelines,
        device: &wgpu::Device,
        layout: &FrameLayout,
        params: &wgpu::Buffer,
        vertical: &TapTable,
        intermediate_size: (u32, u32),
    ) -> Self {
        let chroma = layout.planes[1];
        let last = layout.planes[layout.planes.len() - 1];
        let intermediate = gpu::storage_texture(
            device,
            "rusplay-convert-chroma",
            intermediate_size,
            CHROMA_FORMAT,
        );
        let firsts = storage_buffer(device, "rusplay-convert-firsts", &vertical.firsts);
        let weights = storage_buffer(device, "rusplay-convert-weights", &vertical.weights);

        Self {
            target: view_group(
                device,
                &pipelines.convert.chroma_target_layout,
                &intermediate,
            ),
            source: pipelines.source_group(device, &intermediate),
            group: buffer_group(
                device,
                "rusplay-pack-chroma",
                &pipelines.convert.table_layout,
                &[params, &firsts, &weights],
            ),
            words: (chroma.stride / 4, chroma.rows),
            layers: if last.content == PlaneContent::Cr {
                2
            } else {
                1
            },
        }
    }

    fn encode(
        &self,
        pipelines: &ScalePipelines,
        encoder: &mut wgpu::CommandEncoder,
        output_group: &wgpu::BindGroup,
    ) {
        gpu::dispatch_layers(
            encoder,
            "rusplay-pack-chroma",
            &pipelines.convert.pack_chroma,
            &[&self.source, output_group, &self.group],
            self.words,
            self.layers,
        );
    }
}

impl ConvertPlan {
    fn new(
        pipelines: &ScalePipelines,
        device: &wgpu::Device,
        settings: &ConvertSettings,
        layout: &FrameLayout,
    ) -> Result<Self, ScaleError> {
        let (horizontal, vertical) = settings.chroma_tables();
        let luma = layout.planes[0];

        let params = uniform_buffer(
            device,
            "rusplay-convert-params",
            &params_bytes(settings, layout, &horizontal, &vertical)?,
        );

        let path = if let Some(stacked) = settings.layout.stacked(settings.resolution) {
            ChromaPath::Stacked {
                group: buffer_group(
                    device,
                    "rusplay-convert-stacked",
                    &pipelines.convert.params_layout,
                    &[&params],
                ),
                blocks: (
                    stacked.tile_width * layout.bytes_per_sample / 4,
                    stacked.lower_row / 2,
                ),
            }
        } else if settings.format.chroma == ChromaSubsampling::Yuv444 {
            ChromaPath::Direct {
                group: buffer_group(
                    device,
                    "rusplay-convert-direct",
                    &pipelines.convert.params_layout,
                    &[&params],
                ),
            }
        } else if settings.polar_chroma() {
            Self::polar_path(pipelines, device, settings, layout, &params, &vertical)
        } else {
            Self::rows_path(
                pipelines,
                device,
                settings,
                layout,
                &params,
                (&horizontal, &vertical),
            )
        };

        Ok(Self {
            luma_words: (luma.stride / 4, luma.rows),
            path,
        })
    }

    fn rows_path(
        pipelines: &ScalePipelines,
        device: &wgpu::Device,
        settings: &ConvertSettings,
        layout: &FrameLayout,
        params: &wgpu::Buffer,
        (horizontal, vertical): (&TapTable, &TapTable),
    ) -> ChromaPath {
        let chroma_width = settings.chroma_size().0;
        let firsts = storage_buffer(device, "rusplay-convert-firsts", &horizontal.firsts);
        let weights = storage_buffer(device, "rusplay-convert-weights", &horizontal.weights);

        ChromaPath::Rows {
            rows_group: buffer_group(
                device,
                "rusplay-convert-rows",
                &pipelines.convert.table_layout,
                &[params, &firsts, &weights],
            ),
            pack: PackStage::new(
                pipelines,
                device,
                layout,
                params,
                vertical,
                (chroma_width, settings.resolution.height),
            ),
        }
    }

    fn polar_path(
        pipelines: &ScalePipelines,
        device: &wgpu::Device,
        settings: &ConvertSettings,
        layout: &FrameLayout,
        params: &wgpu::Buffer,
        vertical: &TapTable,
    ) -> ChromaPath {
        let full = gpu::storage_texture(
            device,
            "rusplay-convert-full-chroma",
            resolution_pair(settings.resolution),
            CHROMA_FORMAT,
        );

        ChromaPath::Polar {
            full_group: buffer_group(
                device,
                "rusplay-convert-full",
                &pipelines.convert.params_layout,
                &[params],
            ),
            full_target: view_group(device, &pipelines.convert.chroma_target_layout, &full),
            full_source: pipelines.source_group(device, &full),
            resample: PolarPlan::chroma(
                pipelines,
                device,
                settings.chroma_filter,
                settings.polar_chroma_geometry(),
            ),
            pack: PackStage::new(
                pipelines,
                device,
                layout,
                params,
                vertical,
                settings.chroma_size(),
            ),
        }
    }

    fn encode(
        &self,
        pipelines: &ScalePipelines,
        encoder: &mut wgpu::CommandEncoder,
        source_group: &wgpu::BindGroup,
        output_group: &wgpu::BindGroup,
    ) {
        match &self.path {
            ChromaPath::Direct { group } => gpu::dispatch(
                encoder,
                "rusplay-convert-direct",
                &pipelines.convert.direct,
                &[source_group, output_group, group],
                self.luma_words,
            ),

            ChromaPath::Stacked { group, blocks } => gpu::dispatch(
                encoder,
                "rusplay-convert-stacked",
                &pipelines.convert.stacked,
                &[source_group, output_group, group],
                *blocks,
            ),

            ChromaPath::Rows { rows_group, pack } => {
                gpu::dispatch(
                    encoder,
                    "rusplay-convert-rows",
                    &pipelines.convert.rows,
                    &[source_group, output_group, rows_group, &pack.target],
                    self.luma_words,
                );
                pack.encode(pipelines, encoder, output_group);
            }

            ChromaPath::Polar {
                full_group,
                full_target,
                full_source,
                resample,
                pack,
            } => {
                gpu::dispatch(
                    encoder,
                    "rusplay-convert-full",
                    &pipelines.convert.full,
                    &[source_group, output_group, full_group, full_target],
                    self.luma_words,
                );
                resample.encode(encoder, full_source, &pack.target);
                pack.encode(pipelines, encoder, output_group);
            }
        }
    }
}

fn params_bytes(
    settings: &ConvertSettings,
    layout: &FrameLayout,
    horizontal: &TapTable,
    vertical: &TapTable,
) -> Result<Vec<u8>, ScaleError> {
    let rows = settings.matrix.rows();
    let quantization = settings.quantization();
    let (width, height) = resolution_pair(settings.resolution);
    let (chroma_width, chroma_height) = settings.chroma_size();
    let extent = settings.extent();
    let (chroma_extent_width, chroma_extent_height) =
        chroma_size(extent, settings.coded_format().chroma);
    let (stacked_tile, stacked_row) = settings
        .layout
        .stacked(settings.resolution)
        .map_or((0, 0), |stacked| (stacked.tile_width, stacked.lower_row));
    let word = |bytes: u64| {
        u32::try_from(bytes / WORD_BYTES).map_err(|_| ScaleError::FrameTooLarge { bytes })
    };
    let float = |value: f64| {
        #[allow(clippy::cast_possible_truncation)]
        let narrowed = value as f32;
        narrowed.to_bits()
    };
    let luma = layout.planes[0];
    let chroma = layout.planes[1];
    let second_chroma = layout.planes.get(2).copied().unwrap_or(chroma);

    let words = [
        float(rows[0][0]),
        float(rows[0][1]),
        float(rows[0][2]),
        0,
        float(rows[1][0]),
        float(rows[1][1]),
        float(rows[1][2]),
        0,
        float(rows[2][0]),
        float(rows[2][1]),
        float(rows[2][2]),
        0,
        float(quantization.luma.0),
        float(quantization.luma.1),
        float(quantization.chroma.0),
        float(quantization.chroma.1),
        width,
        height,
        chroma_width,
        chroma_height,
        settings.transfer_code(),
        layout.bytes_per_sample,
        layout.sample_shift(),
        quantization.max_code,
        word(luma.offset)?,
        luma.stride / 4,
        word(chroma.offset)?,
        word(second_chroma.offset)?,
        chroma.stride / 4,
        u32::from(chroma.content == PlaneContent::CbCr),
        horizontal.taps_per_pixel,
        vertical.taps_per_pixel,
        float(settings.hdr_scale()),
        float(settings.hlg_exponent()),
        0,
        0,
        extent.width,
        extent.height,
        chroma_extent_width,
        chroma_extent_height,
        stacked_tile,
        stacked_row,
        0,
        0,
    ];

    Ok(words.iter().flat_map(|word| word.to_ne_bytes()).collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gpu::MAX_CHROMA_TAPS,
        reference::{self, SamplePlanes},
        testing::{self, Image},
    };

    const CODE_TOLERANCE: u32 = 1;

    fn settings(
        resolution: (u32, u32),
        chroma: ChromaSubsampling,
        depth: BitDepth,
        layout: PlaneLayout,
    ) -> ConvertSettings {
        ConvertSettings {
            resolution: Resolution::new(resolution.0, resolution.1),
            format: PixelFormat { chroma, depth },
            layout,
            matrix: MatrixCoefficients::Bt709,
            range: ColorRange::Limited,
            transfer: TransferFunction::Srgb,
            hdr: HdrLevels::default(),
            input: InputLight::Linear,
            chroma_filter: ScaleFilter::Hermite,
            chroma_siting: ChromaSiting::Left,
            row_alignment: DEFAULT_ROW_ALIGNMENT,
            extent_alignment: 1,
        }
    }

    fn convert_on_gpu(image: &Image, settings: ConvertSettings) -> Option<SamplePlanes> {
        let (bytes, layout) = convert_bytes_on_gpu(image, settings)?;

        Some(reference::unpack(&bytes, &layout))
    }

    fn convert_bytes_on_gpu(
        image: &Image,
        settings: ConvertSettings,
    ) -> Option<(Vec<u8>, FrameLayout)> {
        let gpu = testing::gpu()?;

        let pipelines = ScalePipelines::new(&gpu.device);
        let mut converter = ColorConverter::new(&pipelines, &gpu.device, settings).unwrap();

        let frame = converter.create_frame(&gpu.device);
        let source = testing::upload(gpu, image);

        testing::submit(gpu, |encoder| {
            converter
                .encode(&gpu.device, encoder, &testing::view(&source), &frame)
                .unwrap();
        });

        let bytes = testing::download_buffer(gpu, frame.buffer());

        Some((bytes, frame.layout().clone()))
    }

    fn max_code_difference(actual: &SamplePlanes, expected: &SamplePlanes) -> u32 {
        assert_eq!(actual.len(), expected.len());

        actual
            .iter()
            .zip(expected)
            .flat_map(|(actual_plane, expected_plane)| {
                assert_eq!(actual_plane.len(), expected_plane.len());
                actual_plane.iter().zip(expected_plane)
            })
            .flat_map(|(actual_row, expected_row)| {
                assert_eq!(actual_row.len(), expected_row.len());
                actual_row.iter().zip(expected_row)
            })
            .map(|(actual, expected)| actual.abs_diff(*expected))
            .max()
            .unwrap_or(0)
    }

    fn assert_matches_reference(settings: ConvertSettings) {
        let image = Image::pattern(settings.resolution.width, settings.resolution.height, 21);

        assert_image_matches_reference(&image, settings);
    }

    fn assert_image_matches_reference(image: &Image, settings: ConvertSettings) {
        let Some(actual) = convert_on_gpu(image, settings) else {
            return;
        };
        let difference = max_code_difference(&actual, &reference::convert(image, &settings));

        assert!(
            difference <= CODE_TOLERANCE,
            "{settings:?}: max code difference {difference}"
        );
    }

    #[test]
    fn every_format_matches_reference() {
        let chromas = [
            ChromaSubsampling::Yuv420,
            ChromaSubsampling::Yuv422,
            ChromaSubsampling::Yuv444,
        ];
        let depths = [BitDepth::Eight, BitDepth::Ten, BitDepth::Twelve];
        let layouts = [
            PlaneLayout::Planar,
            PlaneLayout::PlanarHigh,
            PlaneLayout::SemiPlanar,
        ];

        for (index, ((chroma, depth), layout)) in chromas
            .into_iter()
            .flat_map(|chroma| depths.map(|depth| (chroma, depth)))
            .flat_map(|pair| layouts.map(|layout| (pair, layout)))
            .enumerate()
        {
            assert_matches_reference(ConvertSettings {
                matrix: if index % 2 == 0 {
                    MatrixCoefficients::Bt709
                } else {
                    MatrixCoefficients::Bt2020Ncl
                },
                range: if index % 3 == 0 {
                    ColorRange::Full
                } else {
                    ColorRange::Limited
                },
                ..settings((37, 23), chroma, depth, layout)
            });
        }
    }

    #[test]
    fn chroma_filters_sitings_and_transfers_match_reference() {
        let base = settings(
            (64, 36),
            ChromaSubsampling::Yuv420,
            BitDepth::Ten,
            PlaneLayout::SemiPlanar,
        );

        for chroma_filter in [
            ScaleFilter::Bilinear,
            ScaleFilter::CatmullRom,
            ScaleFilter::Mitchell,
            ScaleFilter::Lanczos3,
        ] {
            assert_matches_reference(ConvertSettings {
                chroma_filter,
                chroma_siting: ChromaSiting::Center,
                ..base
            });
        }

        for transfer in [
            TransferFunction::Bt709,
            TransferFunction::Gamma22,
            TransferFunction::Linear,
        ] {
            assert_matches_reference(ConvertSettings { transfer, ..base });
        }

        assert_matches_reference(ConvertSettings {
            matrix: MatrixCoefficients::Bt601,
            ..base
        });
        assert_matches_reference(ConvertSettings {
            input: InputLight::Encoded,
            ..base
        });
        assert_matches_reference(ConvertSettings {
            row_alignment: 4,
            ..base
        });
    }

    #[test]
    fn every_polar_chroma_filter_matches_reference() {
        let polar_filters = [
            ScaleFilter::EwaLanczos,
            ScaleFilter::EwaLanczosSharp,
            ScaleFilter::EwaGinseng,
            ScaleFilter::EwaHann,
            ScaleFilter::EwaRobidoux,
            ScaleFilter::EwaRobidouxSharp,
        ];

        for (index, chroma_filter) in polar_filters.into_iter().enumerate() {
            assert_matches_reference(ConvertSettings {
                chroma_filter,
                chroma_siting: if index % 2 == 0 {
                    ChromaSiting::Left
                } else {
                    ChromaSiting::Center
                },
                ..settings(
                    (37, 23),
                    ChromaSubsampling::Yuv420,
                    BitDepth::Ten,
                    PlaneLayout::SemiPlanar,
                )
            });
        }
    }

    #[test]
    fn polar_chroma_matches_reference_across_depths_and_layouts() {
        for (depth, layout) in [
            (BitDepth::Eight, PlaneLayout::Planar),
            (BitDepth::Twelve, PlaneLayout::Planar),
            (BitDepth::Twelve, PlaneLayout::SemiPlanar),
        ] {
            assert_matches_reference(ConvertSettings {
                chroma_filter: ScaleFilter::EwaLanczos,
                row_alignment: 4,
                ..settings((91, 30), ChromaSubsampling::Yuv420, depth, layout)
            });
        }
    }

    #[test]
    fn polar_chroma_siting_follows_the_setting() {
        let ramp = Image::from_fn(64, 8, |x, _| {
            [f32::from(u8::try_from(x).unwrap()) / 63.0, 0.25, 0.25, 1.0]
        });
        let base = ConvertSettings {
            input: InputLight::Encoded,
            chroma_filter: ScaleFilter::EwaLanczos,
            ..settings(
                (64, 8),
                ChromaSubsampling::Yuv420,
                BitDepth::Ten,
                PlaneLayout::Planar,
            )
        };
        let full_chroma = ConvertSettings {
            format: PixelFormat {
                chroma: ChromaSubsampling::Yuv444,
                depth: BitDepth::Ten,
            },
            ..base
        };

        let Some(full) = convert_on_gpu(&ramp, full_chroma) else {
            return;
        };

        for (siting, offset) in [(ChromaSiting::Left, 0.0), (ChromaSiting::Center, 0.5)] {
            let subsampled = convert_on_gpu(
                &ramp,
                ConvertSettings {
                    chroma_siting: siting,
                    ..base
                },
            )
            .unwrap();

            for (x, actual) in subsampled[2][1].iter().enumerate().take(28).skip(4) {
                let at = |column: usize| f64::from(full[2][3][column]);
                let expected = at(2 * x) + offset * (at(2 * x + 1) - at(2 * x));
                let actual = f64::from(*actual);

                assert!(
                    (actual - expected).abs() <= 2.0,
                    "{siting:?} x {x}: {actual} against {expected}"
                );
            }
        }
    }

    #[test]
    fn every_polar_chroma_filter_matches_reference_on_422() {
        let polar_filters = [
            ScaleFilter::EwaLanczos,
            ScaleFilter::EwaLanczosSharp,
            ScaleFilter::EwaGinseng,
            ScaleFilter::EwaHann,
            ScaleFilter::EwaRobidoux,
            ScaleFilter::EwaRobidouxSharp,
        ];

        for (index, chroma_filter) in polar_filters.into_iter().enumerate() {
            assert_matches_reference(ConvertSettings {
                chroma_filter,
                chroma_siting: if index % 2 == 0 {
                    ChromaSiting::Left
                } else {
                    ChromaSiting::Center
                },
                ..settings(
                    (37, 23),
                    ChromaSubsampling::Yuv422,
                    BitDepth::Ten,
                    PlaneLayout::SemiPlanar,
                )
            });
        }
    }

    #[test]
    fn polar_chroma_422_matches_reference_across_depths_and_layouts() {
        for (depth, layout) in [
            (BitDepth::Eight, PlaneLayout::Planar),
            (BitDepth::Twelve, PlaneLayout::Planar),
            (BitDepth::Twelve, PlaneLayout::SemiPlanar),
        ] {
            assert_matches_reference(ConvertSettings {
                chroma_filter: ScaleFilter::EwaRobidoux,
                row_alignment: 4,
                ..settings((91, 30), ChromaSubsampling::Yuv422, depth, layout)
            });
        }
    }

    #[test]
    fn polar_chroma_422_keeps_the_vertical_axis_unfiltered() {
        let stripes = Image::from_fn(32, 16, |_, y| {
            if y % 2 == 0 {
                [0.9, 0.1, 0.1, 1.0]
            } else {
                [0.1, 0.1, 0.9, 1.0]
            }
        });
        let base = ConvertSettings {
            input: InputLight::Encoded,
            chroma_filter: ScaleFilter::EwaLanczos,
            ..settings(
                (32, 16),
                ChromaSubsampling::Yuv422,
                BitDepth::Ten,
                PlaneLayout::Planar,
            )
        };
        let full_chroma = ConvertSettings {
            format: PixelFormat {
                chroma: ChromaSubsampling::Yuv444,
                depth: BitDepth::Ten,
            },
            ..base
        };

        let Some(full) = convert_on_gpu(&stripes, full_chroma) else {
            return;
        };
        let subsampled = convert_on_gpu(&stripes, base).unwrap();

        for plane in 1..=2 {
            for (y, row) in subsampled[plane].iter().enumerate() {
                for (x, actual) in row.iter().enumerate() {
                    let expected = full[plane][y][2 * x];

                    assert!(
                        actual.abs_diff(expected) <= 1,
                        "plane {plane} ({x}, {y}): {actual} against {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn polar_chroma_422_filters_the_horizontal_axis() {
        let columns = Image::from_fn(32, 4, |x, _| {
            if x % 2 == 0 {
                [0.9, 0.1, 0.1, 1.0]
            } else {
                [0.1, 0.1, 0.9, 1.0]
            }
        });
        let base = ConvertSettings {
            input: InputLight::Encoded,
            chroma_filter: ScaleFilter::EwaLanczos,
            chroma_siting: ChromaSiting::Center,
            ..settings(
                (32, 4),
                ChromaSubsampling::Yuv422,
                BitDepth::Ten,
                PlaneLayout::Planar,
            )
        };
        let full_chroma = ConvertSettings {
            format: PixelFormat {
                chroma: ChromaSubsampling::Yuv444,
                depth: BitDepth::Ten,
            },
            ..base
        };

        let Some(full) = convert_on_gpu(&columns, full_chroma) else {
            return;
        };
        let subsampled = convert_on_gpu(&columns, base).unwrap();

        for plane in 1..=2 {
            let pair_mean = |x: usize| {
                i64::midpoint(
                    i64::from(full[plane][1][2 * x]),
                    i64::from(full[plane][1][2 * x + 1]),
                )
            };

            for (x, &code) in subsampled[plane][1].iter().enumerate().take(12).skip(4) {
                let actual = i64::from(code);

                assert!(
                    (actual - pair_mean(x)).abs() <= 24,
                    "plane {plane} x {x}: {actual} against {}",
                    pair_mean(x)
                );
            }
        }
    }

    #[test]
    fn polar_filter_on_full_chroma_is_ignored() {
        let base = settings(
            (29, 11),
            ChromaSubsampling::Yuv444,
            BitDepth::Ten,
            PlaneLayout::Planar,
        );
        let image = Image::pattern(29, 11, 21);

        let polar = convert_on_gpu(
            &image,
            ConvertSettings {
                chroma_filter: ScaleFilter::EwaLanczos,
                ..base
            },
        );
        let separable = convert_on_gpu(&image, base);

        assert_eq!(polar, separable);
    }

    #[test]
    fn wide_and_unaligned_frames_match_reference() {
        let wide = |chroma, depth, layout| ConvertSettings {
            chroma_filter: ScaleFilter::Lanczos3,
            ..settings((700, 5), chroma, depth, layout)
        };

        assert_matches_reference(wide(
            ChromaSubsampling::Yuv420,
            BitDepth::Eight,
            PlaneLayout::SemiPlanar,
        ));
        assert_matches_reference(wide(
            ChromaSubsampling::Yuv422,
            BitDepth::Ten,
            PlaneLayout::Planar,
        ));
        assert_matches_reference(ConvertSettings {
            row_alignment: 64,
            ..settings(
                (70, 3),
                ChromaSubsampling::Yuv444,
                BitDepth::Eight,
                PlaneLayout::SemiPlanar,
            )
        });
        assert_matches_reference(ConvertSettings {
            row_alignment: 4,
            ..settings(
                (301, 3),
                ChromaSubsampling::Yuv444,
                BitDepth::Ten,
                PlaneLayout::SemiPlanar,
            )
        });
    }

    #[test]
    fn every_separable_chroma_filter_fits_the_row_tile() {
        let filters = [
            ScaleFilter::Bilinear,
            ScaleFilter::Hermite,
            ScaleFilter::CatmullRom,
            ScaleFilter::Mitchell,
            ScaleFilter::Lanczos2,
            ScaleFilter::Lanczos3,
            ScaleFilter::Lanczos4,
        ];

        for chroma_filter in filters {
            let (horizontal, _) = ConvertSettings {
                chroma_filter,
                ..settings(
                    (1920, 1080),
                    ChromaSubsampling::Yuv420,
                    BitDepth::Eight,
                    PlaneLayout::SemiPlanar,
                )
            }
            .chroma_tables();

            assert!(
                horizontal.taps_per_pixel <= MAX_CHROMA_TAPS,
                "{chroma_filter}"
            );
        }
    }

    #[test]
    fn pq_and_hlg_match_reference() {
        let bright = |width, height| {
            Image::from_fn(width, height, |x, y| {
                let base = Image::pattern(width, height, 5).texel(i64::from(x), i64::from(y));
                [base[0] * 6.0, base[1] * 3.0, base[2] * 0.2, 1.0]
            })
        };

        for (index, transfer) in [TransferFunction::Pq, TransferFunction::Hlg]
            .into_iter()
            .enumerate()
        {
            for (hdr, depth) in [
                (HdrLevels::default(), BitDepth::Ten),
                (
                    HdrLevels {
                        reference_white_nits: 100,
                        peak_nits: 600,
                        ..HdrLevels::default()
                    },
                    BitDepth::Twelve,
                ),
                (
                    HdrLevels {
                        reference_white_nits: 400,
                        peak_nits: 4000,
                        ..HdrLevels::default()
                    },
                    BitDepth::Ten,
                ),
            ] {
                assert_image_matches_reference(
                    &bright(45, 21),
                    ConvertSettings {
                        transfer,
                        hdr,
                        matrix: MatrixCoefficients::Bt2020Ncl,
                        range: if index == 0 {
                            ColorRange::Limited
                        } else {
                            ColorRange::Full
                        },
                        ..settings(
                            (45, 21),
                            ChromaSubsampling::Yuv420,
                            depth,
                            PlaneLayout::SemiPlanar,
                        )
                    },
                );
            }
        }
    }

    #[test]
    fn hdr_curves_hit_textbook_codes() {
        let grays = Image::from_fn(8, 2, |x, _| match x / 2 {
            0 => [1.0; 4],
            1 => [0.0, 0.0, 0.0, 1.0],
            2 => [0.050_68, 0.050_68, 0.050_68, 1.0],
            _ => [0.5; 4],
        });
        let base = ConvertSettings {
            matrix: MatrixCoefficients::Bt2020Ncl,
            ..settings(
                (8, 2),
                ChromaSubsampling::Yuv444,
                BitDepth::Ten,
                PlaneLayout::Planar,
            )
        };
        let pq = |reference_white_nits| ConvertSettings {
            transfer: TransferFunction::Pq,
            hdr: HdrLevels {
                reference_white_nits,
                ..HdrLevels::default()
            },
            ..base
        };
        let hlg = ConvertSettings {
            transfer: TransferFunction::Hlg,
            hdr: HdrLevels {
                reference_white_nits: 1000,
                peak_nits: 1000,
                ..HdrLevels::default()
            },
            ..base
        };

        let Some(pq_hundred) = convert_on_gpu(&grays, pq(100)) else {
            return;
        };
        let pq_reference = convert_on_gpu(&grays, pq(203)).unwrap();
        let pq_peak = convert_on_gpu(&grays, pq(10_000)).unwrap();
        let hlg_planes = convert_on_gpu(&grays, hlg).unwrap();

        assert_eq!(pq_hundred[0][0][0], 509);
        assert_eq!(pq_reference[0][0][0], 573);
        assert_eq!(pq_peak[0][0][0], 940);
        assert_eq!(pq_peak[0][0][2], 64);
        assert_eq!(pq_peak[1][0][0], 512);
        assert_eq!(hlg_planes[0][0][0], 940);
        assert_eq!(hlg_planes[0][0][2], 64);
        assert_eq!(hlg_planes[0][0][4], 502);
    }

    #[test]
    fn primaries_convert_to_textbook_codes() {
        let image = Image::from_fn(8, 2, |x, _| match x / 2 {
            0 => [1.0, 1.0, 1.0, 1.0],
            1 => [0.0, 0.0, 0.0, 1.0],
            2 => [1.0, 0.0, 0.0, 1.0],
            _ => [0.0, 0.0, 1.0, 1.0],
        });
        let limited = ConvertSettings {
            input: InputLight::Encoded,
            chroma_filter: ScaleFilter::Bilinear,
            ..settings(
                (8, 2),
                ChromaSubsampling::Yuv444,
                BitDepth::Eight,
                PlaneLayout::Planar,
            )
        };
        let full_ten = ConvertSettings {
            range: ColorRange::Full,
            format: PixelFormat {
                chroma: ChromaSubsampling::Yuv444,
                depth: BitDepth::Ten,
            },
            ..limited
        };

        let Some(limited_planes) = convert_on_gpu(&image, limited) else {
            return;
        };
        let full_planes = convert_on_gpu(&image, full_ten).unwrap();
        let pixel = |planes: &SamplePlanes, x: usize| [0, 1, 2].map(|plane| planes[plane][0][x]);

        assert_eq!(pixel(&limited_planes, 0), [235, 128, 128]);
        assert_eq!(pixel(&limited_planes, 2), [16, 128, 128]);
        assert_eq!(pixel(&limited_planes, 4), [63, 102, 240]);
        assert_eq!(pixel(&limited_planes, 6), [32, 240, 118]);
        assert_eq!(pixel(&full_planes, 0), [1023, 512, 512]);
        assert_eq!(pixel(&full_planes, 2), [0, 512, 512]);
    }

    fn whole_extent(layout: &FrameLayout, settings: &ConvertSettings) -> FrameLayout {
        let extent = settings.extent();
        let (chroma_columns, _) = chroma_size(extent, settings.format.chroma);
        let mut whole = layout.clone();

        for plane in &mut whole.planes {
            plane.width = match plane.content {
                PlaneContent::Luma => extent.width,
                PlaneContent::Cb | PlaneContent::Cr | PlaneContent::CbCr => chroma_columns,
            };
            plane.height = plane.rows;
        }
        whole
    }

    fn edge_sample(plane: &[Vec<u32>], visible: &Plane, sample: usize, row: usize) -> u32 {
        let per_pixel = visible.content.samples_per_pixel() as usize;
        let pixel = (sample / per_pixel).min(visible.width as usize - 1);
        let row = row.min(visible.height as usize - 1);

        plane[row][pixel * per_pixel + sample % per_pixel]
    }

    #[test]
    fn the_padded_extent_repeats_the_picture_edges() {
        let cases = [
            (
                ChromaSubsampling::Yuv420,
                BitDepth::Eight,
                PlaneLayout::SemiPlanar,
                ScaleFilter::Hermite,
            ),
            (
                ChromaSubsampling::Yuv420,
                BitDepth::Ten,
                PlaneLayout::SemiPlanar,
                ScaleFilter::EwaLanczos,
            ),
            (
                ChromaSubsampling::Yuv422,
                BitDepth::Eight,
                PlaneLayout::Planar,
                ScaleFilter::Lanczos3,
            ),
            (
                ChromaSubsampling::Yuv444,
                BitDepth::Ten,
                PlaneLayout::PlanarHigh,
                ScaleFilter::Hermite,
            ),
        ];

        for (chroma, depth, layout, chroma_filter) in cases {
            let unpadded = ConvertSettings {
                chroma_filter,
                ..settings((19, 11), chroma, depth, layout)
            };
            let padded = ConvertSettings {
                extent_alignment: 16,
                ..unpadded
            };
            let image = Image::pattern(19, 11, 7);

            let Some(expected) = convert_on_gpu(&image, unpadded) else {
                return;
            };
            let (bytes, frame_layout) = convert_bytes_on_gpu(&image, padded).unwrap();

            let visible = reference::unpack(&bytes, &frame_layout);
            let whole = reference::unpack(&bytes, &whole_extent(&frame_layout, &padded));

            assert_eq!(padded.extent(), Resolution::new(32, 16));
            assert_eq!(frame_layout.planes[0].rows, 16);
            assert_eq!(visible, expected, "{padded:?}");

            for ((plane, visible_plane), shape) in
                whole.iter().zip(&visible).zip(&frame_layout.planes)
            {
                for (row, samples) in plane.iter().enumerate() {
                    for (sample, value) in samples.iter().enumerate() {
                        assert_eq!(
                            *value,
                            edge_sample(visible_plane, shape, sample, row),
                            "{padded:?} {:?} row {row} sample {sample}",
                            shape.content
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn nv12_and_p010_layouts_are_encoder_ready() {
        let nv12 = FrameLayout::new(&ConvertSettings {
            row_alignment: 64,
            ..settings(
                (1920, 1080),
                ChromaSubsampling::Yuv420,
                BitDepth::Eight,
                PlaneLayout::SemiPlanar,
            )
        })
        .unwrap();
        let p010 = FrameLayout::new(&ConvertSettings {
            row_alignment: 64,
            ..settings(
                (1920, 1080),
                ChromaSubsampling::Yuv420,
                BitDepth::Ten,
                PlaneLayout::SemiPlanar,
            )
        })
        .unwrap();
        let i422 = FrameLayout::new(&settings(
            (1918, 1080),
            ChromaSubsampling::Yuv422,
            BitDepth::Ten,
            PlaneLayout::Planar,
        ))
        .unwrap();
        let q410 = FrameLayout::new(&settings(
            (1918, 1080),
            ChromaSubsampling::Yuv444,
            BitDepth::Ten,
            PlaneLayout::PlanarHigh,
        ))
        .unwrap();

        assert_eq!(nv12.planes.len(), 2);
        assert_eq!(nv12.planes[0].stride, 1920);
        assert_eq!(nv12.planes[1].offset, 1920 * 1080);
        assert_eq!(nv12.planes[1].height, 540);
        assert_eq!(nv12.size, 1920 * 1080 * 3 / 2);
        assert_eq!(p010.planes[0].stride, 3840);
        assert_eq!(p010.alignment, SampleAlignment::High);
        assert_eq!(p010.sample_shift(), 6);
        assert_eq!(i422.alignment, SampleAlignment::Low);
        assert_eq!(i422.sample_shift(), 0);
        assert_eq!(i422.planes[0].stride, 3840);
        assert_eq!(i422.planes[1].width, 959);
        assert_eq!(i422.planes[1].stride, 2048);
        assert_eq!(i422.planes[2].offset, i422.planes[1].offset + 2048 * 1080);
        assert_eq!(q410.alignment, SampleAlignment::High);
        assert_eq!(q410.sample_shift(), 6);
        assert!(q410.planes.iter().all(|plane| plane.stride == 3840));
        assert_eq!(q410.planes[2].offset, 2 * 3840 * 1080);
    }

    #[test]
    fn invalid_settings_are_rejected() {
        let base = settings(
            (16, 16),
            ChromaSubsampling::Yuv420,
            BitDepth::Eight,
            PlaneLayout::SemiPlanar,
        );

        assert_eq!(
            FrameLayout::new(&ConvertSettings {
                row_alignment: 48,
                ..base
            }),
            Err(ScaleError::RowAlignmentInvalid(48))
        );
        assert_eq!(
            ConvertSettings {
                chroma_filter: ScaleFilter::EwaLanczos,
                format: PixelFormat {
                    chroma: ChromaSubsampling::Yuv422,
                    depth: BitDepth::Eight,
                },
                ..base
            }
            .validate(),
            Ok(())
        );
        assert_eq!(
            ConvertSettings {
                chroma_filter: ScaleFilter::EwaLanczos,
                ..base
            }
            .validate(),
            Ok(())
        );
        assert_eq!(
            ConvertSettings {
                chroma_filter: ScaleFilter::EwaRobidoux,
                format: PixelFormat {
                    chroma: ChromaSubsampling::Yuv444,
                    depth: BitDepth::Eight,
                },
                ..base
            }
            .validate(),
            Ok(())
        );
        assert_eq!(
            ConvertSettings {
                hdr: HdrLevels {
                    reference_white_nits: 0,
                    ..HdrLevels::default()
                },
                ..base
            }
            .validate(),
            Err(ScaleError::ReferenceWhiteOutOfRange(0))
        );
        assert_eq!(
            ConvertSettings {
                hdr: HdrLevels {
                    peak_nits: 10_001,
                    ..HdrLevels::default()
                },
                ..base
            }
            .validate(),
            Err(ScaleError::PeakLuminanceOutOfRange(10_001))
        );
        assert_eq!(
            ConvertSettings {
                resolution: Resolution::new(0, 16),
                ..base
            }
            .validate(),
            Err(ScaleError::EmptySource(Resolution::new(0, 16)))
        );
    }

    #[test]
    fn frames_of_another_layout_are_refused() {
        let Some(gpu) = testing::gpu() else {
            return;
        };

        let pipelines = ScalePipelines::new(&gpu.device);
        let eight = settings(
            (16, 16),
            ChromaSubsampling::Yuv420,
            BitDepth::Eight,
            PlaneLayout::SemiPlanar,
        );
        let ten = ConvertSettings {
            format: PixelFormat {
                chroma: ChromaSubsampling::Yuv420,
                depth: BitDepth::Ten,
            },
            ..eight
        };

        let mut converter = ColorConverter::new(&pipelines, &gpu.device, eight).unwrap();

        let stale = converter.create_frame(&gpu.device);
        let source = testing::view(&testing::upload(gpu, &Image::pattern(16, 16, 0)));

        let reconfigured = converter.configure(&gpu.device, ten).unwrap();
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

        let result = converter.encode(&gpu.device, &mut encoder, &source, &stale);

        assert_eq!(reconfigured, Reconfigured::Tables);
        assert_eq!(result, Err(ScaleError::FrameLayoutMismatch));
    }
}
