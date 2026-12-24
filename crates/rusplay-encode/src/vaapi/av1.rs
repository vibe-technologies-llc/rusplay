use rusplay_core::{BitDepth, ChromaSubsampling, PixelFormat, Resolution};

use crate::{
    EncodeError, OutputIndex,
    bitstream::leb128,
    vaapi::{
        CodecBuffers, INFINITE_INTRA_PERIOD, PackedKind, Picture, StreamInfo,
        bits::{BitWriter, packed},
        codec_buffers, ffi,
        format::{colour_primaries, full_range, matrix_coefficients, transfer_characteristics},
        hdr::metadata_obus,
        level::{self, Demand, Level},
        packed_buffers, sequence_buffer,
        va::{Context, INVALID_SURFACE, Profile},
    },
};

const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_FRAME_HEADER: u8 = 3;
const FRAME_TYPE_KEY: u8 = 0;
const FRAME_TYPE_INTER: u8 = 1;
const PRIMARY_REF_NONE: u8 = 7;
const REFS_PER_FRAME: usize = 7;
const ALL_FRAMES: u8 = 0xff;
const ORDER_HINT_BITS: u32 = 8;
const SUPERBLOCK_LOG2: u32 = 6;
const MAX_TILE_WIDTH: u32 = 4096;
const MAX_TILE_AREA: u32 = 4096 * 2304;
const MAX_TILE_COLS: u32 = 64;
const MAX_TILE_ROWS: u32 = 64;
const TILE_SIZE_BYTES: u64 = 4;
const TX_MODE_SELECT: u32 = 2;
const DEFAULT_QINDEX: u8 = 128;
const QINDEX_PER_QP: u32 = 5;
const MIN_QINDEX: u8 = 1;
const MAX_QINDEX: u8 = 255;
const FRAME_HEADER_SIZE_FIELD_BYTES: usize = 2;
const LAST_FRAME_SEARCH: u32 = 1;
const LAST_SLOT: usize = 0;
const LONG_TERM_SLOTS: [usize; 2] = [1, 2];
const HELD_SLOTS: usize = 3;
pub(super) const RECONSTRUCTED_SURFACES: usize = HELD_SLOTS + 1;
const LONG_TERM_INTERVAL: u64 = 8;
const LONG_TERM_STALE: u64 = 60;
const MAX_RECOVERY_DISTANCE: u64 = 120;

const fn level(
    id: u8,
    max_picture_samples: u64,
    max_sample_rate: u64,
    max_kbps: u64,
    max_kbps_high_tier: Option<u64>,
) -> Level {
    Level {
        id,
        max_picture_samples,
        max_sample_rate,
        max_kbps,
        max_kbps_high_tier,
    }
}

const LEVELS: [Level; 14] = [
    level(0, 147_456, 4_423_680, 1_500, None),
    level(1, 278_784, 8_363_520, 3_000, None),
    level(4, 665_856, 19_975_680, 6_000, None),
    level(5, 1_065_024, 31_950_720, 10_000, None),
    level(8, 2_359_296, 70_778_880, 12_000, Some(30_000)),
    level(9, 2_359_296, 141_557_760, 20_000, Some(50_000)),
    level(12, 8_912_896, 267_386_880, 30_000, Some(100_000)),
    level(13, 8_912_896, 534_773_760, 40_000, Some(160_000)),
    level(14, 8_912_896, 1_069_547_520, 60_000, Some(240_000)),
    level(15, 8_912_896, 1_069_547_520, 60_000, Some(240_000)),
    level(16, 35_651_584, 1_069_547_520, 60_000, Some(240_000)),
    level(17, 35_651_584, 2_139_095_040, 100_000, Some(480_000)),
    level(18, 35_651_584, 4_278_190_080, 160_000, Some(800_000)),
    level(19, 35_651_584, 4_278_190_080, 160_000, Some(800_000)),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Av1Profile {
    Main,
    High,
}

impl Av1Profile {
    pub(super) const fn for_format(format: PixelFormat) -> Option<Self> {
        match (format.chroma, format.depth) {
            (_, BitDepth::Twelve) | (ChromaSubsampling::Yuv422, _) => None,
            (ChromaSubsampling::Yuv420, _) => Some(Self::Main),
            (ChromaSubsampling::Yuv444, _) => Some(Self::High),
        }
    }

    pub(super) const fn va(self) -> Profile {
        match self {
            Self::Main => ffi::VAProfile_VAProfileAV1Profile0,
            Self::High => ffi::VAProfile_VAProfileAV1Profile1,
        }
    }

    const fn seq_profile(self) -> u8 {
        match self {
            Self::Main => 0,
            Self::High => 1,
        }
    }

    const fn bitrate_percent(self) -> u64 {
        match self {
            Self::Main => 100,
            Self::High => 200,
        }
    }
}

fn tile_log2(block: u32, target: u32) -> u32 {
    let mut k = 0;

    while (block << k) < target {
        k += 1;
    }
    k
}

fn bit_length(value: u32) -> u32 {
    value.bit_width().max(1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TileLayout {
    sb_cols: u32,
    sb_rows: u32,
    cols_log2: u32,
    rows_log2: u32,
    max_cols_log2: u32,
    max_rows_log2: u32,
    widths: Vec<u32>,
    heights: Vec<u32>,
}

impl TileLayout {
    pub(super) fn new(resolution: Resolution) -> Self {
        let mi_cols = 2 * resolution.width.div_ceil(8);
        let mi_rows = 2 * resolution.height.div_ceil(8);
        let sb_cols = mi_cols.div_ceil(16);
        let sb_rows = mi_rows.div_ceil(16);
        let max_tile_width_sb = MAX_TILE_WIDTH >> SUPERBLOCK_LOG2;
        let max_tile_area_sb = MAX_TILE_AREA >> (2 * SUPERBLOCK_LOG2);

        let min_cols_log2 = tile_log2(max_tile_width_sb, sb_cols);
        let max_cols_log2 = tile_log2(1, sb_cols.min(MAX_TILE_COLS));
        let max_rows_log2 = tile_log2(1, sb_rows.min(MAX_TILE_ROWS));
        let min_tiles_log2 = min_cols_log2.max(tile_log2(max_tile_area_sb, sb_rows * sb_cols));

        let cols_log2 = min_cols_log2;
        let rows_log2 = min_tiles_log2.saturating_sub(cols_log2);

        Self {
            sb_cols,
            sb_rows,
            cols_log2,
            rows_log2,
            max_cols_log2,
            max_rows_log2,
            widths: Self::split(sb_cols, cols_log2),
            heights: Self::split(sb_rows, rows_log2),
        }
    }

    fn split(total: u32, log2: u32) -> Vec<u32> {
        let size = total.div_ceil(1 << log2);
        let count = total.div_ceil(size);

        (0..count)
            .map(|index| size.min(total - index * size))
            .collect()
    }

    pub(super) fn tile_count(&self) -> usize {
        self.widths.len() * self.heights.len()
    }

    fn write(&self, header: &mut BitWriter) {
        header.flag(true);

        if self.cols_log2 < self.max_cols_log2 {
            header.flag(false);
        }

        if self.rows_log2 < self.max_rows_log2 {
            header.flag(false);
        }

        if self.cols_log2 > 0 || self.rows_log2 > 0 {
            header.bits(0, self.cols_log2 + self.rows_log2);
            header.bits(TILE_SIZE_BYTES - 1, 2);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FrameHeaderOffsets {
    pub(super) qindex: u32,
    pub(super) segmentation: u32,
    pub(super) loop_filter: u32,
    pub(super) cdef: u32,
    pub(super) cdef_bits: u32,
    pub(super) total_bits: u32,
}

pub(super) fn offers_palette(av1_features: Option<u32>) -> bool {
    let features = ffi::VAConfigAttribValEncAV1 {
        value: av1_features.unwrap_or(0),
    };

    unsafe { features.bits.support_palette_mode() != 0 }
}

pub(super) fn obu(kind: u8, payload: Vec<u8>, size_field_bytes: usize) -> Vec<u8> {
    let mut bytes = vec![(kind << 3) | 0b010];

    bytes.extend(leb128(payload.len(), size_field_bytes));
    bytes.extend(payload);
    bytes
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slot {
    surface: u32,
    output: OutputIndex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FramePlan {
    reference: usize,
    refresh: u8,
    recovery: bool,
}

impl FramePlan {
    const PREVIOUS: Self = Self {
        reference: LAST_SLOT,
        refresh: 1 << LAST_SLOT,
        recovery: false,
    };
}

pub(super) struct Av1Stream {
    profile: Av1Profile,
    level: level::Selected,
    tiles: TileLayout,
    info: StreamInfo,
    slots: [Option<Slot>; HELD_SLOTS],
    next_output: OutputIndex,
    acknowledged: Option<OutputIndex>,
    recovering_from: Option<usize>,
    plan: FramePlan,
}

impl Av1Stream {
    pub(super) fn new(profile: Av1Profile, info: StreamInfo) -> Self {
        let demand = Demand::new(info.resolution, info.frame_rate, info.peak_kbps);

        Self {
            profile,
            level: level::select(&LEVELS, demand, profile.bitrate_percent()),
            tiles: TileLayout::new(info.resolution),
            info,
            slots: [None; HELD_SLOTS],
            next_output: OutputIndex(0),
            acknowledged: None,
            recovering_from: None,
            plan: FramePlan::PREVIOUS,
        }
    }

    pub(super) fn holds(&self, surface: u32) -> bool {
        self.slots
            .iter()
            .flatten()
            .any(|slot| slot.surface == surface)
    }

    pub(super) fn acknowledge(&mut self, output: OutputIndex) {
        if output < self.next_output && self.acknowledged.is_none_or(|known| output > known) {
            self.acknowledged = Some(output);
        }
    }

    pub(super) fn recover(&mut self, last_good: OutputIndex) -> Option<OutputIndex> {
        self.acknowledge(last_good);

        let next = self.next_output.0;

        let (slot, reference) = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| slot.map(|slot| (index, slot.output)))
            .filter(|&(_, output)| {
                output <= last_good && next.saturating_sub(output.0) <= MAX_RECOVERY_DISTANCE
            })
            .max_by_key(|&(_, output)| output)?;

        self.recovering_from = Some(slot);

        Some(reference)
    }

    fn age(&self, slot: Slot) -> u64 {
        self.next_output.0.saturating_sub(slot.output.0)
    }

    fn confirmed(&self, slot: Slot) -> bool {
        self.acknowledged.is_some_and(|known| slot.output <= known)
    }

    fn long_term_refresh(&self) -> Option<usize> {
        let keeper = LONG_TERM_SLOTS
            .into_iter()
            .filter(|&index| self.slots[index].is_some_and(|slot| self.confirmed(slot)))
            .max_by_key(|&index| self.slots[index].map(|slot| slot.output));
        let candidate = LONG_TERM_SLOTS
            .into_iter()
            .filter(|&index| Some(index) != keeper)
            .min_by_key(|&index| self.slots[index].map(|slot| slot.output))?;

        let Some(held) = self.slots[candidate] else {
            return Some(candidate);
        };
        let newest = LONG_TERM_SLOTS
            .into_iter()
            .filter_map(|index| self.slots[index])
            .map(|slot| self.age(slot))
            .min()
            .unwrap_or(u64::MAX);
        let replaceable = self.acknowledged.is_none() || self.confirmed(held);
        let due = newest >= LONG_TERM_INTERVAL;

        (due && (replaceable || self.age(held) >= LONG_TERM_STALE)).then_some(candidate)
    }

    fn plan(&self, keyframe: bool) -> FramePlan {
        if keyframe {
            return FramePlan {
                reference: LAST_SLOT,
                refresh: ALL_FRAMES,
                recovery: false,
            };
        }

        if let Some(reference) = self.recovering_from {
            return FramePlan {
                reference,
                refresh: 1 << LAST_SLOT,
                recovery: true,
            };
        }

        FramePlan {
            refresh: self
                .long_term_refresh()
                .map_or(1 << LAST_SLOT, |slot| (1 << LAST_SLOT) | (1 << slot)),
            ..FramePlan::PREVIOUS
        }
    }

    pub(super) const fn refresh_block_size() -> u32 {
        1 << SUPERBLOCK_LOG2
    }

    fn high_bitdepth(&self) -> bool {
        self.info.format.depth != BitDepth::Eight
    }

    fn qindex(&self) -> u8 {
        self.info.qp.map_or(DEFAULT_QINDEX, |qp| {
            u8::try_from(u32::from(qp) * QINDEX_PER_QP)
                .unwrap_or(MAX_QINDEX)
                .max(MIN_QINDEX)
        })
    }

    pub(super) fn sequence_header(&self) -> Vec<u8> {
        let mut header = BitWriter::new();
        let Resolution { width, height } = self.info.resolution;
        let width_bits = bit_length(width - 1);
        let height_bits = bit_length(height - 1);
        let color = self.info.color;

        header.bits(u64::from(self.profile.seq_profile()), 3);
        header.flag(false);
        header.flag(false);
        header.flag(false);
        header.flag(false);
        header.bits(0, 5);
        header.bits(0, 12);
        header.bits(u64::from(self.level.id), 5);

        if self.level.id > 7 {
            header.flag(self.level.high_tier);
        }

        header.bits(u64::from(width_bits - 1), 4);
        header.bits(u64::from(height_bits - 1), 4);
        header.bits(u64::from(width - 1), width_bits);
        header.bits(u64::from(height - 1), height_bits);
        header.flag(false);
        header.flag(false);
        header.flag(false);
        header.flag(false);
        header.flag(false);
        header.flag(false);
        header.flag(false);
        header.flag(false);
        header.flag(true);
        header.flag(false);
        header.flag(false);
        header.flag(false);
        header.flag(self.info.palette);

        if self.info.palette {
            header.flag(false);
            header.flag(false);
        }

        header.bits(u64::from(ORDER_HINT_BITS - 1), 3);
        header.flag(false);
        header.flag(true);
        header.flag(false);

        header.flag(self.high_bitdepth());

        if self.profile == Av1Profile::Main {
            header.flag(false);
        }

        header.flag(true);
        header.bits(u64::from(colour_primaries(color.primaries)), 8);
        header.bits(u64::from(transfer_characteristics(color.transfer)), 8);
        header.bits(
            u64::from(matrix_coefficients(color.matrix_coefficients())),
            8,
        );
        header.flag(full_range(color.range));

        if self.profile == Av1Profile::Main {
            header.bits(u64::from(self.info.siting.av1_chroma_position()), 2);
        }

        header.flag(false);
        header.flag(false);
        header.trailing_bits();

        obu(OBU_SEQUENCE_HEADER, header.into_bytes(), 1)
    }

    fn render_size(&self, header: &mut BitWriter) {
        let Resolution { width, height } = self.info.resolution;

        header.flag(true);
        header.bits(u64::from(width - 1), 16);
        header.bits(u64::from(height - 1), 16);
    }

    pub(super) fn frame_header(
        &self,
        keyframe: bool,
        order_hint: u8,
    ) -> (Vec<u8>, FrameHeaderOffsets) {
        let mut header = BitWriter::new();
        let mut offsets = FrameHeaderOffsets::default();
        let prefix_bits = 8 * (1 + FRAME_HEADER_SIZE_FIELD_BYTES);
        let at = |header: &BitWriter| u32::try_from(prefix_bits + header.position()).unwrap_or(0);

        header.flag(false);
        header.bits(
            u64::from(if keyframe {
                FRAME_TYPE_KEY
            } else {
                FRAME_TYPE_INTER
            }),
            2,
        );
        header.flag(true);

        if !keyframe {
            header.flag(false);
        }

        header.flag(false);
        header.flag(false);
        header.bits(u64::from(order_hint), ORDER_HINT_BITS);

        if keyframe {
            self.render_size(&mut header);

            if self.info.palette {
                header.flag(false);
            }
        } else {
            header.bits(0, 3);
            header.bits(u64::from(self.plan.refresh), 8);
            header.flag(false);

            for _ in 0..REFS_PER_FRAME {
                header.bits(u64::try_from(self.plan.reference).unwrap_or(0), 3);
            }

            self.render_size(&mut header);
            header.flag(false);
            header.flag(false);
            header.bits(0, 2);
            header.flag(false);
        }

        header.flag(false);

        self.tiles.write(&mut header);

        offsets.qindex = at(&header);
        header.bits(u64::from(self.qindex()), 8);
        header.flag(false);
        header.flag(false);
        header.flag(false);
        header.flag(false);

        offsets.segmentation = at(&header);
        header.flag(false);
        header.flag(false);

        offsets.loop_filter = at(&header);
        header.bits(0, 6);
        header.bits(0, 6);
        header.bits(0, 3);
        header.flag(false);

        offsets.cdef = at(&header);
        header.bits(0, 2);
        header.bits(0, 2);
        header.bits(0, 4);
        header.bits(0, 2);
        header.bits(0, 4);
        header.bits(0, 2);
        offsets.cdef_bits = at(&header) - offsets.cdef;

        header.flag(true);

        if !keyframe {
            header.flag(false);
        }

        header.flag(false);

        if !keyframe {
            for _ in 0..REFS_PER_FRAME {
                header.flag(false);
            }
        }

        header.trailing_bits();

        let bytes = obu(
            OBU_FRAME_HEADER,
            header.into_bytes(),
            FRAME_HEADER_SIZE_FIELD_BYTES,
        );

        offsets.total_bits = u32::try_from(bytes.len() * 8).unwrap_or(0);

        (bytes, offsets)
    }

    pub(super) fn sequence_parameters(
        &self,
        bits_per_second: u32,
    ) -> ffi::VAEncSequenceParameterBufferAV1 {
        let mut parameters = ffi::VAEncSequenceParameterBufferAV1 {
            seq_profile: self.profile.seq_profile(),
            seq_level_idx: self.level.id,
            seq_tier: u8::from(self.level.high_tier),
            intra_period: INFINITE_INTRA_PERIOD,
            ip_period: 1,
            bits_per_second,
            order_hint_bits_minus_1: u8::try_from(ORDER_HINT_BITS - 1).unwrap_or(7),
            ..Default::default()
        };

        let subsampled = u32::from(self.info.format.chroma == ChromaSubsampling::Yuv420);
        let fields = unsafe { &mut parameters.seq_fields.bits };

        fields.set_enable_order_hint(1);
        fields.set_enable_cdef(1);
        fields.set_bit_depth_minus8(u32::from(self.info.format.depth.bits()) - 8);
        fields.set_subsampling_x(subsampled);
        fields.set_subsampling_y(subsampled);

        parameters
    }

    pub(super) fn picture_parameters(
        &self,
        picture: &Picture,
        order_hint: u8,
        offsets: FrameHeaderOffsets,
    ) -> ffi::VAEncPictureParameterBufferAV1 {
        let Resolution { width, height } = self.info.resolution;

        let mut parameters = ffi::VAEncPictureParameterBufferAV1 {
            frame_width_minus_1: u16::try_from(width - 1).unwrap_or(u16::MAX),
            frame_height_minus_1: u16::try_from(height - 1).unwrap_or(u16::MAX),
            reconstructed_frame: picture.recon,
            coded_buf: picture.coded,
            reference_frames: [INVALID_SURFACE; 8],
            primary_ref_frame: if picture.keyframe {
                PRIMARY_REF_NONE
            } else {
                0
            },
            order_hint,
            refresh_frame_flags: if picture.keyframe {
                ALL_FRAMES
            } else {
                self.plan.refresh
            },
            base_qindex: self.qindex(),
            min_base_qindex: MIN_QINDEX,
            max_base_qindex: MAX_QINDEX,
            tile_cols: u8::try_from(self.tiles.widths.len()).unwrap_or(1),
            tile_rows: u8::try_from(self.tiles.heights.len()).unwrap_or(1),
            bit_offset_qindex: offsets.qindex,
            bit_offset_segmentation: offsets.segmentation,
            bit_offset_loopfilter_params: offsets.loop_filter,
            bit_offset_cdef_params: offsets.cdef,
            size_in_bits_cdef_params: offsets.cdef_bits,
            byte_offset_frame_hdr_obu_size: 1,
            size_in_bits_frame_hdr_obu: offsets.total_bits,
            ..Default::default()
        };

        if !picture.keyframe && self.slots[self.plan.reference].is_some() {
            for (entry, slot) in parameters.reference_frames.iter_mut().zip(&self.slots) {
                if let Some(slot) = slot {
                    *entry = slot.surface;
                }
            }

            parameters.ref_frame_idx = [u8::try_from(self.plan.reference).unwrap_or(0); 7];
            parameters.ref_frame_ctrl_l0.value = LAST_FRAME_SEARCH;
        }

        for (slot, width) in parameters
            .width_in_sbs_minus_1
            .iter_mut()
            .zip(&self.tiles.widths)
        {
            *slot = u16::try_from(width - 1).unwrap_or(0);
        }

        for (slot, height) in parameters
            .height_in_sbs_minus_1
            .iter_mut()
            .zip(&self.tiles.heights)
        {
            *slot = u16::try_from(height - 1).unwrap_or(0);
        }

        let flags = unsafe { &mut parameters.picture_flags.bits };

        flags.set_frame_type(u32::from(if picture.keyframe {
            FRAME_TYPE_KEY
        } else {
            FRAME_TYPE_INTER
        }));
        flags.set_error_resilient_mode(u32::from(picture.keyframe));
        flags.set_palette_mode_enable(u32::from(self.info.palette));
        flags.set_allow_screen_content_tools(u32::from(self.info.palette));

        let modes = unsafe { &mut parameters.mode_control_flags.bits };

        modes.set_tx_mode(TX_MODE_SELECT);

        let tile_group_header = unsafe { &mut parameters.tile_group_obu_hdr_info.bits };

        tile_group_header.set_obu_has_size_field(1);

        parameters
    }

    pub(super) fn buffers(
        &mut self,
        context: &Context,
        picture: &Picture,
    ) -> Result<CodecBuffers, EncodeError> {
        self.begin(picture);

        let order_hint = Self::order_hint(picture);
        let (frame_header, offsets) = self.frame_header(picture.keyframe, order_hint);
        let tile_group = ffi::VAEncTileGroupBufferAV1 {
            tg_start: 0,
            tg_end: u8::try_from(self.tiles.tile_count() - 1).unwrap_or(0),
            ..Default::default()
        };

        let sequence = sequence_buffer(context, picture, || {
            self.sequence_parameters(picture.bits_per_second)
        })?;
        let headers = packed_buffers(
            context,
            picture,
            [
                (
                    PackedKind::Sequence,
                    picture.keyframe.then(|| packed(self.sequence_header())),
                ),
                (
                    PackedKind::Raw,
                    picture
                        .keyframe
                        .then(|| metadata_obus(&self.info.color.hdr))
                        .flatten(),
                ),
                (PackedKind::Picture, Some(packed(frame_header))),
            ],
        )?;

        let buffers = codec_buffers(
            context,
            sequence,
            &self.picture_parameters(picture, order_hint, offsets),
            headers,
            &tile_group,
        )?;

        self.commit(picture);

        Ok(buffers)
    }

    pub(super) fn begin(&mut self, picture: &Picture) {
        if picture.keyframe {
            self.slots = [None; HELD_SLOTS];
            self.acknowledged = None;
            self.recovering_from = None;
        }

        self.plan = self.plan(picture.keyframe);
    }

    pub(super) fn order_hint(picture: &Picture) -> u8 {
        u8::try_from(picture.index % (1 << ORDER_HINT_BITS)).unwrap_or(0)
    }

    pub(super) fn commit(&mut self, picture: &Picture) {
        let output = self.next_output;
        let committed = Slot {
            surface: picture.recon,
            output,
        };

        if self.plan.recovery {
            let reference = self.slots[self.plan.reference].map(|slot| slot.output);

            for slot in &mut self.slots {
                if slot
                    .zip(reference)
                    .is_some_and(|(held, kept)| held.output > kept)
                {
                    *slot = None;
                }
            }

            self.recovering_from = None;
        }

        for (index, slot) in self.slots.iter_mut().enumerate() {
            if self.plan.refresh & (1 << index) != 0 {
                *slot = Some(committed);
            }
        }

        self.next_output = output.next();
    }
}
