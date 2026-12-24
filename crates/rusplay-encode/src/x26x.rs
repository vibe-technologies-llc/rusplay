use std::{ffi::CStr, slice};

use rusplay_config::SoftwarePreset;
use rusplay_core::{ColorPrimaries, MatrixCoefficients, PlaneBytes, TransferFunction};

use crate::{Backend, EncodeError};

pub const fn preset_name(preset: SoftwarePreset) -> &'static CStr {
    match preset {
        SoftwarePreset::Ultrafast => c"ultrafast",
        SoftwarePreset::Superfast => c"superfast",
        SoftwarePreset::Veryfast => c"veryfast",
        SoftwarePreset::Faster => c"faster",
        SoftwarePreset::Fast => c"fast",
        SoftwarePreset::Medium => c"medium",
        SoftwarePreset::Slow => c"slow",
        SoftwarePreset::Slower => c"slower",
        SoftwarePreset::Veryslow => c"veryslow",
        SoftwarePreset::Placebo => c"placebo",
    }
}

pub const fn colour_primaries_name(
    backend: Backend,
    primaries: ColorPrimaries,
) -> Result<&'static str, EncodeError> {
    match primaries {
        ColorPrimaries::Bt709 => Ok("bt709"),
        ColorPrimaries::DisplayP3 => Ok("smpte432"),
        ColorPrimaries::DciP3 => Ok("smpte431"),
        ColorPrimaries::Bt2020 => Ok("bt2020"),
        ColorPrimaries::Bt601_525 => Ok("smpte170m"),
        ColorPrimaries::Bt601_625 => Ok("bt470bg"),

        ColorPrimaries::Custom(_) => {
            Err(EncodeError::ColorPrimariesUnsignalable { backend, primaries })
        }
    }
}

pub const fn colour_matrix_name(matrix: MatrixCoefficients) -> &'static str {
    match matrix {
        MatrixCoefficients::Bt709 => "bt709",
        MatrixCoefficients::Bt601 => "smpte170m",
        MatrixCoefficients::Bt2020Ncl => "bt2020nc",
    }
}

pub const fn transfer_name(transfer: TransferFunction) -> &'static str {
    match transfer {
        TransferFunction::Bt709 => "bt709",
        TransferFunction::Srgb => "iec61966-2-1",
        TransferFunction::Gamma22 => "bt470m",
        TransferFunction::Pq => "smpte2084",
        TransferFunction::Hlg => "arib-std-b67",
        TransferFunction::Linear => "linear",
    }
}

pub struct RawPlane {
    pub data: *const u8,
    pub stride: usize,
    pub row_bytes: usize,
    pub rows: usize,
}

impl RawPlane {
    pub unsafe fn bytes<'a>(&self, bytes_per_sample: usize, shift: u32) -> PlaneBytes<'a> {
        let len = if self.rows == 0 || self.data.is_null() {
            0
        } else {
            self.stride * (self.rows - 1) + self.row_bytes
        };
        let data = if len == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(self.data, len) }
        };

        PlaneBytes {
            data,
            stride: self.stride,
            bytes_per_sample,
            shift,
        }
    }
}
