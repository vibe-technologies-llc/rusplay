use std::{collections::VecDeque, time::Duration};

use super::{StreamRates, millis};

pub const HISTORY_SAMPLES: usize = 60;

const MILLIS_MIN_SPAN: f64 = 2.0;
const FPS_MIN_SPAN: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Series {
    Latency,
    Presented,
    RoundTrip,
}

impl Series {
    const fn min_span(self) -> f64 {
        match self {
            Self::Latency | Self::RoundTrip => MILLIS_MIN_SPAN,
            Self::Presented => FPS_MIN_SPAN,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeadlineLatency {
    pub label: &'static str,
    pub time: Duration,
}

pub fn headline_latency(rates: &StreamRates) -> Option<HeadlineLatency> {
    let display = rates
        .display
        .and_then(|display| display.capture_to_display)
        .map(|time| HeadlineLatency {
            label: "Capture → display",
            time,
        });
    let present = rates.end_to_end.map(|end_to_end| HeadlineLatency {
        label: "Capture → present",
        time: end_to_end.present,
    });
    let client = rates.latency.map(|latency| HeadlineLatency {
        label: "Client latency",
        time: latency.total(),
    });

    display.or(present).or(client)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Sample {
    latency: Option<f64>,
    presented: f64,
    round_trip: Option<f64>,
}

impl Sample {
    const fn get(self, series: Series) -> Option<f64> {
        match series {
            Series::Latency => self.latency,
            Series::Presented => Some(self.presented),
            Series::RoundTrip => self.round_trip,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BarRange {
    bottom: f64,
    top: f64,
}

impl BarRange {
    fn fraction(self, value: f64) -> f32 {
        fraction((value - self.bottom) / (self.top - self.bottom))
    }
}

#[derive(Clone, Debug, Default)]
pub struct StatsHistory {
    samples: VecDeque<Sample>,
}

impl StatsHistory {
    pub fn push(&mut self, rates: &StreamRates, round_trip: Option<Duration>) {
        if self.samples.len() == HISTORY_SAMPLES {
            self.samples.pop_front();
        }

        self.samples.push_back(Sample {
            latency: headline_latency(rates).map(|headline| millis(headline.time)),
            presented: rates.presented_fps,
            round_trip: round_trip.map(millis),
        });
    }

    pub fn peak(&self, series: Series) -> Option<f64> {
        self.values(series).reduce(f64::max)
    }

    pub fn bars(&self, series: Series) -> Vec<Option<f32>> {
        let range = self.range(series);
        let padding = HISTORY_SAMPLES - self.samples.len();

        std::iter::repeat_n(None, padding)
            .chain(self.samples.iter().map(|sample| {
                sample
                    .get(series)
                    .zip(range)
                    .map(|(value, range)| range.fraction(value))
            }))
            .collect()
    }

    fn range(&self, series: Series) -> Option<BarRange> {
        let min_span = series.min_span();
        let low = self.values(series).reduce(f64::min)?;
        let high = self.values(series).reduce(f64::max)?;

        let span = (high - low).max(min_span);
        let bottom = (low - span).max(0.0);

        Some(BarRange {
            bottom,
            top: high.max(bottom + min_span),
        })
    }

    fn values(&self, series: Series) -> impl Iterator<Item = f64> + '_ {
        self.samples
            .iter()
            .filter_map(move |sample| sample.get(series))
    }
}

#[allow(clippy::cast_possible_truncation)]
fn fraction(value: f64) -> f32 {
    value.clamp(0.0, 1.0) as f32
}

#[cfg(test)]
mod tests;
