use std::sync::Arc;

use super::surface::Surface;
use crate::{ClientError, DisplayImage};

pub(crate) enum Follower {}

impl Follower {
    pub(crate) fn stop(self) -> Result<(), ClientError> {
        match self {}
    }
}

pub(crate) fn display_image(_surface: &Surface) -> Option<DisplayImage> {
    None
}

pub(crate) fn start_follower(
    surface: &Arc<Surface>,
    publish: impl FnMut(DisplayImage) + Send + 'static,
) -> Option<Follower> {
    let _ = surface;

    drop(publish);

    None
}
