use std::sync::Arc;

use rusplay_capture::Frame;
use rusplay_core::{Resolution, Timestamp};

use crate::displays::Layout;

#[derive(Debug)]
pub(crate) struct PlacedFrame {
    pub frame: Arc<Frame>,
    pub origin: (u32, u32),
}

#[derive(Debug)]
pub(crate) struct Composite {
    pub canvas: Resolution,
    pub frames: Vec<PlacedFrame>,
}

impl Composite {
    pub(crate) fn new(frames: Vec<Arc<Frame>>, layout: &Layout) -> Self {
        Self {
            canvas: layout.canvas,
            frames: frames
                .into_iter()
                .zip(&layout.origins)
                .map(|(frame, origin)| PlacedFrame {
                    frame,
                    origin: *origin,
                })
                .collect(),
        }
    }

    fn lead(&self) -> Option<&Frame> {
        self.frames.first().map(|placed| &*placed.frame)
    }
}

#[derive(Debug)]
pub(crate) enum Picture {
    Single(Arc<Frame>),
    Composite(Composite),
}

impl Picture {
    pub(crate) fn single(frame: Frame) -> Self {
        Self::Single(Arc::new(frame))
    }

    pub(crate) fn resolution(&self) -> Resolution {
        match self {
            Self::Single(frame) => frame.resolution,
            Self::Composite(composite) => composite.canvas,
        }
    }

    pub(crate) fn timestamp(&self) -> Timestamp {
        match self {
            Self::Single(frame) => frame.timestamp,
            Self::Composite(composite) => composite
                .frames
                .iter()
                .map(|placed| placed.frame.timestamp)
                .max()
                .unwrap_or(Timestamp::ZERO),
        }
    }

    pub(crate) fn lead(&self) -> Option<&Frame> {
        match self {
            Self::Single(frame) => Some(frame),
            Self::Composite(composite) => composite.lead(),
        }
    }
}
