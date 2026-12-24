use std::ffi::CString;

use rusplay_core::{
    PixelFormat, PlaneBytes, QualityError, Resolution, SamplePicture, SamplePlane, chroma_size,
};

use crate::{Backend, EncodeError};

pub struct CParam {
    pub key: CString,
    pub value: CString,
}

impl CParam {
    pub fn new(backend: Backend, key: &str, value: &str) -> Result<Self, EncodeError> {
        let invalid = || EncodeError::InvalidParameterValue {
            backend,
            key: key.to_owned(),
            value: value.to_owned(),
        };

        Ok(Self {
            key: CString::new(key).map_err(|_| invalid())?,
            value: CString::new(value).map_err(|_| invalid())?,
        })
    }
}

#[derive(Clone, Copy)]
pub enum ReconPlanes<'a> {
    Planar([PlaneBytes<'a>; 3]),
    #[cfg(feature = "x264")]
    SemiPlanar {
        luma: PlaneBytes<'a>,
        chroma: PlaneBytes<'a>,
    },
}

pub fn picture(
    format: PixelFormat,
    resolution: Resolution,
    planes: ReconPlanes<'_>,
) -> Result<SamplePicture, QualityError> {
    let luma_size = (resolution.width as usize, resolution.height as usize);
    let (chroma_width, chroma_height) = chroma_size(luma_size, format.chroma);

    let planes = match planes {
        ReconPlanes::Planar([luma, cb, cr]) => [
            SamplePlane::read(luma, luma_size.0, luma_size.1)?,
            SamplePlane::read(cb, chroma_width, chroma_height)?,
            SamplePlane::read(cr, chroma_width, chroma_height)?,
        ],

        #[cfg(feature = "x264")]
        ReconPlanes::SemiPlanar { luma, chroma } => {
            let (cb, cr) = SamplePlane::read_interleaved(chroma, chroma_width, chroma_height)?;
            [SamplePlane::read(luma, luma_size.0, luma_size.1)?, cb, cr]
        }
    };

    SamplePicture::new(format, planes)
}
