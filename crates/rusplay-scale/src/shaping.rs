use crate::{ScaleError, Sigmoid, pq_curve::PqCurve};

const SIGMOIDIZE_INPUT: u32 = 1;
const UNSIGMOIDIZE_OUTPUT: u32 = 2;
const PQ_ENCODE_INPUT: u32 = 4;
const PQ_DECODE_OUTPUT: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LightCurve {
    Sigmoid(Sigmoid),
    Pq(PqCurve),
}

impl LightCurve {
    pub(crate) fn validate(self) -> Result<(), ScaleError> {
        match self {
            Self::Sigmoid(sigmoid) => sigmoid.validate(),
            Self::Pq(pq) => pq.validate(),
        }
    }

    const fn input_stage(self) -> u32 {
        match self {
            Self::Sigmoid(_) => SIGMOIDIZE_INPUT,
            Self::Pq(_) => PQ_ENCODE_INPUT,
        }
    }

    const fn output_stage(self) -> u32 {
        match self {
            Self::Sigmoid(_) => UNSIGMOIDIZE_OUTPUT,
            Self::Pq(_) => PQ_DECODE_OUTPUT,
        }
    }

    fn words(self) -> [u32; 6] {
        match self {
            Self::Sigmoid(sigmoid) => [
                sigmoid.center.to_bits(),
                sigmoid.slope.to_bits(),
                sigmoid.offset().to_bits(),
                sigmoid.scale().to_bits(),
                0,
                0,
            ],

            Self::Pq(pq) => [
                0,
                0,
                0,
                0,
                pq.white_over_peak().to_bits(),
                pq.peak_over_white().to_bits(),
            ],
        }
    }

    #[cfg(test)]
    fn shape(self, light: f32) -> f32 {
        match self {
            Self::Sigmoid(sigmoid) => sigmoid.sigmoidize(light),
            Self::Pq(pq) => pq.encode_centred(light),
        }
    }

    #[cfg(test)]
    fn unshape(self, shaped: f32) -> f32 {
        match self {
            Self::Sigmoid(sigmoid) => sigmoid.unsigmoidize(shaped),
            Self::Pq(pq) => pq.decode_centred(shaped),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shaping {
    pub antiringing: f32,
    pub curve: Option<LightCurve>,
    pub shapes_input: bool,
    pub unshapes_output: bool,
}

impl Shaping {
    pub(crate) fn words(&self) -> [u32; 8] {
        let input = self.input_curve().map_or(0, LightCurve::input_stage);
        let output = self.output_curve().map_or(0, LightCurve::output_stage);
        let curve = self.curve.map_or([0; 6], LightCurve::words);

        let mut words = [0; 8];

        words[0] = self.antiringing.to_bits();
        words[1] = input | output;
        words[2..].copy_from_slice(&curve);
        words
    }

    fn input_curve(&self) -> Option<LightCurve> {
        self.curve.filter(|_| self.shapes_input)
    }

    fn output_curve(&self) -> Option<LightCurve> {
        self.curve.filter(|_| self.unshapes_output)
    }

    #[cfg(test)]
    pub(crate) fn input(&self, [red, green, blue, alpha]: [f32; 4]) -> [f32; 4] {
        let shape = |light| self.input_curve().map_or(light, |curve| curve.shape(light));

        [shape(red), shape(green), shape(blue), alpha]
    }

    #[cfg(test)]
    pub(crate) fn output(&self, [red, green, blue, alpha]: [f32; 4]) -> [f32; 4] {
        let unshape = |shaped| {
            self.output_curve()
                .map_or(shaped, |curve| curve.unshape(shaped))
        };

        [unshape(red), unshape(green), unshape(blue), alpha]
    }

    #[cfg(test)]
    pub(crate) fn antiring(&self, color: [f32; 4], low: [f32; 4], high: [f32; 4]) -> [f32; 4] {
        if self.antiringing <= 0.0 || low[0] > high[0] {
            return color;
        }

        std::array::from_fn(|channel| {
            let clamped = color[channel].clamp(low[channel], high[channel]);
            color[channel] + (clamped - color[channel]) * self.antiringing
        })
    }
}

#[cfg(test)]
mod tests;
