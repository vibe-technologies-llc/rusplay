use std::sync::Arc;

use rusplay_capture::Frame;
use rusplay_core::{ColorSpace, Resolution, Timestamp};

use crate::{canvas::canvas_color, displays::Layout};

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

    pub(crate) fn color(&self, held: Option<ColorSpace>) -> Option<ColorSpace> {
        canvas_color(held, self.frames.iter().map(|placed| placed.frame.color))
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

    pub(crate) fn color(&self) -> Option<ColorSpace> {
        match self {
            Self::Single(frame) => Some(frame.color),
            Self::Composite(composite) => composite.color(None),
        }
    }

    pub(crate) fn frames(&self) -> impl Iterator<Item = &Frame> {
        let (single, placed) = match self {
            Self::Single(frame) => (Some(&**frame), &[][..]),
            Self::Composite(composite) => (None, composite.frames.as_slice()),
        };

        single
            .into_iter()
            .chain(placed.iter().map(|placed| &*placed.frame))
    }
}
