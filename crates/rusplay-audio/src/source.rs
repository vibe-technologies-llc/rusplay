use std::{collections::VecDeque, sync::Arc, thread::Thread};

use parking_lot::Mutex;
use rtrb::Consumer;

use crate::{AudioError, PcmResampler};

pub(crate) type SharedWaiter = Arc<Mutex<Option<Thread>>>;

pub(crate) fn wake(waiter: &SharedWaiter) {
    if let Some(guard) = waiter.try_lock()
        && let Some(thread) = guard.as_ref()
    {
        thread.unpark();
    }
}

pub(crate) struct SampleSource {
    consumer: Consumer<f32>,
    resampler: PcmResampler,
    channels: usize,
    raw: Vec<f32>,
    ready: VecDeque<f32>,
    converted: Vec<f32>,
}

impl SampleSource {
    pub(crate) fn new(consumer: Consumer<f32>, resampler: PcmResampler, channels: usize) -> Self {
        Self {
            consumer,
            resampler,
            channels,
            raw: Vec::new(),
            ready: VecDeque::new(),
            converted: Vec::new(),
        }
    }

    pub(crate) fn fill(&mut self, frame: &mut [f32]) -> Result<bool, AudioError> {
        let available = self.consumer.slots() / self.channels * self.channels;

        if available > 0 {
            self.raw.resize(available, 0.0);
            self.consumer
                .pop_entire_slice(&mut self.raw)
                .map_err(|_| AudioError::RingUnderflow)?;

            self.converted.clear();
            self.resampler.push(&self.raw, &mut self.converted)?;
            self.ready.extend(self.converted.iter().copied());
        }

        if self.ready.len() < frame.len() {
            return Ok(false);
        }

        let wanted = frame.len();

        for (slot, sample) in frame.iter_mut().zip(self.ready.drain(..wanted)) {
            *slot = sample;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::{MIN_RING_MILLISECONDS, RingWriter, frames_per_ring, sample_ring};

    fn source_for(
        native_rate: u32,
        target_rate: u32,
        channels: usize,
    ) -> (RingWriter, SampleSource) {
        let (writer, consumer) = sample_ring(native_rate, channels, MIN_RING_MILLISECONDS);
        let resampler =
            PcmResampler::new(native_rate, target_rate, u8::try_from(channels).unwrap()).unwrap();
        (writer, SampleSource::new(consumer, resampler, channels))
    }

    #[test]
    fn frames_come_out_in_order_and_whole() {
        let (mut writer, mut source) = source_for(48_000, 48_000, 2);
        let input: Vec<f32> = (0..1000u16).map(f32::from).collect();

        assert_eq!(writer.write(&input), 0);

        let mut frame = vec![0.0; 240];
        let mut collected = Vec::new();

        while source.fill(&mut frame).unwrap() {
            collected.extend_from_slice(&frame);
        }

        assert_eq!(collected, input[..960]);
    }

    #[test]
    fn short_data_does_not_produce_a_frame() {
        let (mut writer, mut source) = source_for(48_000, 48_000, 2);

        writer.write(&[0.5; 100]);

        let mut frame = vec![0.0; 480];

        assert!(!source.fill(&mut frame).unwrap());
    }

    #[test]
    fn a_full_ring_reports_whole_frames_dropped() {
        let (mut writer, _source) = source_for(48_000, 48_000, 2);
        let capacity = frames_per_ring(48_000, MIN_RING_MILLISECONDS) * 2;
        let flood = vec![0.1; capacity + 7];

        let dropped = writer.write(&flood);

        assert_eq!(dropped, 7);
    }

    #[test]
    fn writes_never_split_a_frame() {
        let (mut writer, _source) = source_for(48_000, 48_000, 6);
        let capacity = frames_per_ring(48_000, MIN_RING_MILLISECONDS) * 6;
        let flood = vec![0.1; capacity + 5];

        let dropped = writer.write(&flood);

        assert_eq!(dropped % 6, 5);
    }

    #[test]
    fn other_rates_are_converted_to_the_target() {
        let (mut writer, mut source) = source_for(44_100, 48_000, 2);
        let input = vec![0.25; 44_100 / 5 * 2];

        writer.write(&input);

        let mut frame = vec![0.0; 480];
        let mut frames = 0;

        while source.fill(&mut frame).unwrap() {
            frames += 1;
        }

        assert!((f64::from(frames) * 240.0 - 9_600.0).abs() < 600.0);
    }
}
