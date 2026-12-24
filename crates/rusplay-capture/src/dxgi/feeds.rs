use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use parking_lot::Mutex;
use rusplay_core::{ColorSpace, FrameRate, Resolution, Timestamp};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

use crate::{
    CaptureError, CursorObservation, CursorTracker, CursorUpdate, Frame, Publisher, ShmFallback,
    SourceRefresh,
    dxgi::buffers::{FrameBuffers, IdleBytes, fourcc_of},
};

pub(crate) type Failure = Arc<Mutex<Option<CaptureError>>>;

pub(crate) struct Feeds {
    pub frames: Publisher<Frame>,
    pub cursor: Option<Publisher<CursorUpdate>>,
    pub failure: Failure,
    pub fallback: ShmFallback,
    pub refresh: SourceRefresh,
    pub stop: Arc<AtomicBool>,
    epoch: Instant,
    tracker: CursorTracker,
    idle: IdleBytes,
}

impl Feeds {
    pub fn new(
        frames: Publisher<Frame>,
        cursor: Option<Publisher<CursorUpdate>>,
        failure: Failure,
        fallback: ShmFallback,
        refresh: SourceRefresh,
        stop: Arc<AtomicBool>,
    ) -> Self {
        Self {
            frames,
            cursor,
            failure,
            fallback,
            refresh,
            stop,
            epoch: Instant::now(),
            tracker: CursorTracker::default(),
            idle: IdleBytes::default(),
        }
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub fn fail(&self, error: CaptureError) {
        *self.failure.lock() = Some(error);
        self.close();
    }

    pub fn close(&self) {
        self.frames.close();

        if let Some(cursor) = &self.cursor {
            cursor.close();
        }
    }

    pub fn publish_refresh(&self, numerator: u32, denominator: u32) {
        if numerator > 0 && denominator > 0 {
            self.refresh
                .set(Some(FrameRate::new(numerator, denominator)));
        }
    }

    pub fn buffers(&self, size: Resolution, format: DXGI_FORMAT) -> FrameBuffers {
        FrameBuffers::new(size, format, self.fallback.clone(), Arc::clone(&self.idle))
    }

    pub fn publish(
        &self,
        timestamp: Timestamp,
        color: ColorSpace,
        buffers: &FrameBuffers,
        buffer: crate::FrameBuffer,
    ) {
        self.frames.replace(Frame {
            resolution: buffers.size(),
            format: fourcc_of(buffers.format()),
            timestamp,
            color,
            buffer,
        });
    }

    pub fn observe_cursor(&mut self, observation: CursorObservation) {
        let Some(cursor) = &self.cursor else {
            return;
        };

        if let Some(update) = self.tracker.observe(observation) {
            cursor.merge(update, CursorUpdate::absorb);
        }
    }

    pub fn timestamp(&self) -> Timestamp {
        Timestamp::from_micros(u64::try_from(self.epoch.elapsed().as_micros()).unwrap_or(u64::MAX))
    }
}
