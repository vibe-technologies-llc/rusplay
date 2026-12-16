use std::f32::consts::FRAC_1_SQRT_2;

use rusplay_core::ChannelLayout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SampleEncoding {
    Float32,
    Float64,
    Unsigned8,
    Int16,
    Int24,
    Int32,
}

impl SampleEncoding {
    pub(crate) const fn from_container(float: bool, bits: u16) -> Option<Self> {
        match (float, bits) {
            (true, 32) => Some(Self::Float32),
            (true, 64) => Some(Self::Float64),
            (false, 8) => Some(Self::Unsigned8),
            (false, 16) => Some(Self::Int16),
            (false, 24) => Some(Self::Int24),
            (false, 32) => Some(Self::Int32),
            _ => None,
        }
    }

    pub(crate) const fn bytes(self) -> usize {
        match self {
            Self::Unsigned8 => 1,
            Self::Int16 => 2,
            Self::Int24 => 3,
            Self::Float32 | Self::Int32 => 4,
            Self::Float64 => 8,
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn decode(self, sample: &[u8]) -> f32 {
        match self {
            Self::Float32 => f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]),
            Self::Float64 => f64::from_le_bytes([
                sample[0], sample[1], sample[2], sample[3], sample[4], sample[5], sample[6],
                sample[7],
            ]) as f32,
            Self::Unsigned8 => (f32::from(sample[0]) - 128.0) / 128.0,
            Self::Int16 => f32::from(i16::from_le_bytes([sample[0], sample[1]])) / 32_768.0,

            Self::Int24 => {
                (i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) >> 8) as f32 / 8_388_608.0
            }

            Self::Int32 => {
                i32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]) as f32
                    / 2_147_483_648.0
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Speaker {
    FrontLeft,
    FrontRight,
    FrontCenter,
    LowFrequency,
    BackLeft,
    BackRight,
    FrontLeftOfCenter,
    FrontRightOfCenter,
    BackCenter,
    SideLeft,
    SideRight,
    TopCenter,
    TopFrontLeft,
    TopFrontCenter,
    TopFrontRight,
    TopBackLeft,
    TopBackCenter,
    TopBackRight,
}

const MASK_ORDER: [Speaker; 18] = [
    Speaker::FrontLeft,
    Speaker::FrontRight,
    Speaker::FrontCenter,
    Speaker::LowFrequency,
    Speaker::BackLeft,
    Speaker::BackRight,
    Speaker::FrontLeftOfCenter,
    Speaker::FrontRightOfCenter,
    Speaker::BackCenter,
    Speaker::SideLeft,
    Speaker::SideRight,
    Speaker::TopCenter,
    Speaker::TopFrontLeft,
    Speaker::TopFrontCenter,
    Speaker::TopFrontRight,
    Speaker::TopBackLeft,
    Speaker::TopBackCenter,
    Speaker::TopBackRight,
];

const MONO_MASK: u32 = 0x4;
const STEREO_MASK: u32 = 0x3;
const SURROUND_30_MASK: u32 = 0x7;
const QUAD_MASK: u32 = 0x33;
const SURROUND_51_MASK: u32 = 0x3F;
const SURROUND_71_MASK: u32 = 0x63F;
const HALF: f32 = 0.5;

const fn default_mask(channels: usize) -> u32 {
    match channels {
        1 => MONO_MASK,
        3 => SURROUND_30_MASK,
        4 => QUAD_MASK,
        6 => SURROUND_51_MASK,
        8 => SURROUND_71_MASK,
        _ => STEREO_MASK,
    }
}

pub(crate) fn speaker_positions(channels: usize, mask: u32) -> Vec<Option<Speaker>> {
    let mask = if mask == 0 {
        default_mask(channels)
    } else {
        mask
    };
    let mut assigned = MASK_ORDER
        .iter()
        .enumerate()
        .filter(|(bit, _)| mask & (1 << bit) != 0)
        .map(|(_, speaker)| *speaker);

    (0..channels).map(|_| assigned.next()).collect()
}

pub(crate) const fn layout_speakers(layout: ChannelLayout) -> &'static [Speaker] {
    match layout {
        ChannelLayout::Mono => &[Speaker::FrontCenter],
        ChannelLayout::Stereo => &[Speaker::FrontLeft, Speaker::FrontRight],
        ChannelLayout::Surround51 => &[
            Speaker::FrontLeft,
            Speaker::FrontRight,
            Speaker::FrontCenter,
            Speaker::LowFrequency,
            Speaker::SideLeft,
            Speaker::SideRight,
        ],
        ChannelLayout::Surround71 => &[
            Speaker::FrontLeft,
            Speaker::FrontRight,
            Speaker::FrontCenter,
            Speaker::LowFrequency,
            Speaker::BackLeft,
            Speaker::BackRight,
            Speaker::SideLeft,
            Speaker::SideRight,
        ],
    }
}

type Route = &'static [(Speaker, f32)];

const fn alternatives(speaker: Speaker) -> &'static [Route] {
    use Speaker::{
        BackCenter, BackLeft, BackRight, FrontCenter, FrontLeft, FrontLeftOfCenter, FrontRight,
        FrontRightOfCenter, LowFrequency, SideLeft, SideRight, TopBackCenter, TopBackLeft,
        TopBackRight, TopCenter, TopFrontCenter, TopFrontLeft, TopFrontRight,
    };

    match speaker {
        FrontLeft | FrontLeftOfCenter | TopFrontLeft => &[&[(FrontLeft, 1.0)]],
        FrontRight | FrontRightOfCenter | TopFrontRight => &[&[(FrontRight, 1.0)]],
        FrontCenter | TopFrontCenter | TopCenter => &[
            &[(FrontCenter, 1.0)],
            &[(FrontLeft, FRAC_1_SQRT_2), (FrontRight, FRAC_1_SQRT_2)],
        ],
        LowFrequency => &[&[(LowFrequency, 1.0)], &[]],
        BackLeft | TopBackLeft => &[
            &[(BackLeft, 1.0)],
            &[(SideLeft, 1.0)],
            &[(FrontLeft, FRAC_1_SQRT_2)],
        ],
        BackRight | TopBackRight => &[
            &[(BackRight, 1.0)],
            &[(SideRight, 1.0)],
            &[(FrontRight, FRAC_1_SQRT_2)],
        ],
        SideLeft => &[
            &[(SideLeft, 1.0)],
            &[(BackLeft, 1.0)],
            &[(FrontLeft, FRAC_1_SQRT_2)],
        ],
        SideRight => &[
            &[(SideRight, 1.0)],
            &[(BackRight, 1.0)],
            &[(FrontRight, FRAC_1_SQRT_2)],
        ],
        BackCenter | TopBackCenter => &[
            &[(BackCenter, 1.0)],
            &[(BackLeft, FRAC_1_SQRT_2), (BackRight, FRAC_1_SQRT_2)],
            &[(SideLeft, FRAC_1_SQRT_2), (SideRight, FRAC_1_SQRT_2)],
            &[(FrontLeft, HALF), (FrontRight, HALF)],
        ],
    }
}

fn route(speaker: Speaker, outputs: &[Speaker]) -> Vec<(usize, f32)> {
    let index = |wanted: Speaker| outputs.iter().position(|present| *present == wanted);

    alternatives(speaker)
        .iter()
        .find(|route| route.iter().all(|(target, _)| index(*target).is_some()))
        .map_or_else(Vec::new, |route| {
            route
                .iter()
                .filter_map(|(target, gain)| index(*target).map(|at| (at, *gain)))
                .collect()
        })
}

fn mono_route(speaker: Speaker) -> Vec<(usize, f32)> {
    match speaker {
        Speaker::FrontCenter => vec![(0, 1.0)],
        Speaker::LowFrequency => Vec::new(),

        other => {
            let folded = route(other, layout_speakers(ChannelLayout::Stereo))
                .iter()
                .map(|(_, gain)| gain * HALF)
                .sum();

            vec![(0, folded)]
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChannelMatrix {
    gains: Vec<f32>,
    inputs: usize,
    outputs: usize,
}

impl ChannelMatrix {
    pub(crate) fn new(inputs: &[Option<Speaker>], layout: ChannelLayout) -> Self {
        let speakers = layout_speakers(layout);
        let outputs = speakers.len();
        let mut gains = vec![0.0; outputs * inputs.len()];

        for (input, speaker) in inputs.iter().enumerate() {
            let Some(speaker) = speaker else {
                continue;
            };
            let routed = if layout == ChannelLayout::Mono {
                mono_route(*speaker)
            } else {
                route(*speaker, speakers)
            };

            for (output, gain) in routed {
                gains[output * inputs.len() + input] += gain;
            }
        }

        Self {
            gains,
            inputs: inputs.len(),
            outputs,
        }
    }

    pub(crate) fn outputs(&self) -> usize {
        self.outputs
    }

    #[cfg(test)]
    fn gain(&self, output: usize, input: usize) -> f32 {
        self.gains[output * self.inputs + input]
    }

    pub(crate) fn mix_frame(&self, input: &[f32], output: &mut [f32]) {
        for (slot, row) in output.iter_mut().zip(self.gains.chunks_exact(self.inputs)) {
            *slot = row
                .iter()
                .zip(input)
                .map(|(gain, sample)| gain * sample)
                .sum();
        }
    }

    pub(crate) fn mix_bytes(
        &self,
        encoding: SampleEncoding,
        bytes: &[u8],
        scratch: &mut Vec<f32>,
        out: &mut Vec<f32>,
    ) {
        let sample_bytes = encoding.bytes();
        let frame_bytes = sample_bytes * self.inputs;

        scratch.resize(self.inputs, 0.0);

        for frame in bytes.chunks_exact(frame_bytes) {
            for (slot, sample) in scratch.iter_mut().zip(frame.chunks_exact(sample_bytes)) {
                *slot = encoding.decode(sample);
            }

            let start = out.len();

            out.resize(start + self.outputs, 0.0);
            self.mix_frame(scratch, &mut out[start..]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matrix(channels: usize, mask: u32, layout: ChannelLayout) -> ChannelMatrix {
        ChannelMatrix::new(&speaker_positions(channels, mask), layout)
    }

    fn close(left: f32, right: f32) -> bool {
        (left - right).abs() < 1e-6
    }

    #[test]
    fn equal_layouts_pass_straight_through() {
        let stereo = matrix(2, STEREO_MASK, ChannelLayout::Stereo);

        assert!(close(stereo.gain(0, 0), 1.0));
        assert!(close(stereo.gain(0, 1), 0.0));
        assert!(close(stereo.gain(1, 1), 1.0));
    }

    #[test]
    fn a_missing_mask_takes_the_usual_layout_for_the_count() {
        assert_eq!(
            speaker_positions(6, 0),
            speaker_positions(6, SURROUND_51_MASK)
        );
        assert_eq!(speaker_positions(1, 0), vec![Some(Speaker::FrontCenter)]);
    }

    #[test]
    fn channels_beyond_the_mask_are_unassigned() {
        let positions = speaker_positions(3, STEREO_MASK);

        assert_eq!(positions[2], None);
        assert!(close(
            matrix(3, STEREO_MASK, ChannelLayout::Stereo).gain(0, 2),
            0.0
        ));
    }

    #[test]
    fn surround_folds_into_stereo_with_centre_and_surrounds_at_minus_three_db() {
        let down = matrix(6, SURROUND_51_MASK, ChannelLayout::Stereo);

        assert!(close(down.gain(0, 0), 1.0));
        assert!(close(down.gain(0, 2), FRAC_1_SQRT_2));
        assert!(close(down.gain(1, 2), FRAC_1_SQRT_2));
        assert!(close(down.gain(0, 3), 0.0));
        assert!(close(down.gain(0, 4), FRAC_1_SQRT_2));
        assert!(close(down.gain(1, 5), FRAC_1_SQRT_2));
        assert!(close(down.gain(0, 5), 0.0));
    }

    #[test]
    fn windows_back_surrounds_land_on_the_side_pair_of_five_one() {
        let five_one = matrix(6, SURROUND_51_MASK, ChannelLayout::Surround51);

        assert!(close(five_one.gain(4, 4), 1.0));
        assert!(close(five_one.gain(5, 5), 1.0));
        assert!(close(five_one.gain(3, 3), 1.0));
    }

    #[test]
    fn seven_one_keeps_every_channel_in_place() {
        let seven_one = matrix(8, SURROUND_71_MASK, ChannelLayout::Surround71);

        for channel in 0..8 {
            assert!(close(seven_one.gain(channel, channel), 1.0));
        }
    }

    #[test]
    fn stereo_upmixes_to_the_front_pair_only() {
        let up = matrix(2, STEREO_MASK, ChannelLayout::Surround51);

        assert!(close(up.gain(0, 0), 1.0));
        assert!(close(up.gain(1, 1), 1.0));

        for output in 2..6 {
            assert!(close(up.gain(output, 0), 0.0));
            assert!(close(up.gain(output, 1), 0.0));
        }
    }

    #[test]
    fn mono_averages_the_pair_and_keeps_the_centre_whole() {
        let from_stereo = matrix(2, STEREO_MASK, ChannelLayout::Mono);
        let from_surround = matrix(6, SURROUND_51_MASK, ChannelLayout::Mono);

        assert!(close(from_stereo.gain(0, 0), 0.5));
        assert!(close(from_stereo.gain(0, 1), 0.5));
        assert!(close(from_surround.gain(0, 2), 1.0));
        assert!(close(from_surround.gain(0, 3), 0.0));
        assert!(close(from_surround.gain(0, 4), FRAC_1_SQRT_2 * 0.5));
    }

    #[test]
    fn a_mono_source_spreads_at_equal_power() {
        let up = matrix(1, MONO_MASK, ChannelLayout::Stereo);

        assert!(close(up.gain(0, 0), FRAC_1_SQRT_2));
        assert!(close(up.gain(1, 0), FRAC_1_SQRT_2));
    }

    #[test]
    fn sample_encodings_decode_to_unit_floats() {
        assert!(close(
            SampleEncoding::Float32.decode(&0.25_f32.to_le_bytes()),
            0.25
        ));
        assert!(close(
            SampleEncoding::Float64.decode(&(-0.5_f64).to_le_bytes()),
            -0.5
        ));
        assert!(close(SampleEncoding::Unsigned8.decode(&[0]), -1.0));
        assert!(close(
            SampleEncoding::Int16.decode(&i16::MIN.to_le_bytes()),
            -1.0
        ));
        assert!(close(
            SampleEncoding::Int24.decode(&[0x00, 0x00, 0x40]),
            0.5
        ));
        assert!(close(
            SampleEncoding::Int24.decode(&[0x00, 0x00, 0x80]),
            -1.0
        ));
        assert!(close(
            SampleEncoding::Int32.decode(&(i32::MIN / 4).to_le_bytes()),
            -0.25
        ));
    }

    #[test]
    fn only_known_containers_are_accepted() {
        assert_eq!(
            SampleEncoding::from_container(true, 32),
            Some(SampleEncoding::Float32)
        );
        assert_eq!(
            SampleEncoding::from_container(false, 24),
            Some(SampleEncoding::Int24)
        );
        assert_eq!(SampleEncoding::from_container(true, 16), None);
        assert_eq!(SampleEncoding::from_container(false, 20), None);
    }

    #[test]
    fn packed_bytes_mix_frame_by_frame() {
        let down = matrix(2, STEREO_MASK, ChannelLayout::Mono);
        let bytes: Vec<u8> = [0.5_f32, 0.25, -1.0, 1.0]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let mut scratch = Vec::new();
        let mut out = Vec::new();

        down.mix_bytes(SampleEncoding::Float32, &bytes, &mut scratch, &mut out);

        assert_eq!(down.outputs(), 1);
        assert_eq!(out.len(), 2);
        assert!(close(out[0], 0.375));
        assert!(close(out[1], 0.0));
    }
}
