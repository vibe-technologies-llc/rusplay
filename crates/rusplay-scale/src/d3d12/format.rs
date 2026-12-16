use rusplay_core::{BitDepth, ChromaSubsampling, PixelFormat};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_B8G8R8X8_TYPELESS, DXGI_FORMAT_B8G8R8X8_UNORM,
    DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_R10G10B10A2_TYPELESS,
    DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
    DXGI_FORMAT_R16G16B16A16_TYPELESS,
};

use crate::{ChannelOrder, SourceChannels};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum SharedTextureFormat {
    Bgra8,
    Rgba8,
    Rgb10a2,
    Rgba16Float,
}

impl SharedTextureFormat {
    pub const fn from_dxgi(format: DXGI_FORMAT) -> Option<Self> {
        Some(match format {
            DXGI_FORMAT_B8G8R8A8_TYPELESS
            | DXGI_FORMAT_B8G8R8A8_UNORM
            | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
            | DXGI_FORMAT_B8G8R8X8_TYPELESS
            | DXGI_FORMAT_B8G8R8X8_UNORM => Self::Bgra8,
            DXGI_FORMAT_R8G8B8A8_TYPELESS
            | DXGI_FORMAT_R8G8B8A8_UNORM
            | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => Self::Rgba8,
            DXGI_FORMAT_R10G10B10A2_TYPELESS | DXGI_FORMAT_R10G10B10A2_UNORM => Self::Rgb10a2,
            DXGI_FORMAT_R16G16B16A16_TYPELESS | DXGI_FORMAT_R16G16B16A16_FLOAT => Self::Rgba16Float,
            _ => return None,
        })
    }

    pub const fn dxgi(self) -> DXGI_FORMAT {
        match self {
            Self::Bgra8 => DXGI_FORMAT_B8G8R8A8_TYPELESS,
            Self::Rgba8 => DXGI_FORMAT_R8G8B8A8_TYPELESS,
            Self::Rgb10a2 => DXGI_FORMAT_R10G10B10A2_UNORM,
            Self::Rgba16Float => DXGI_FORMAT_R16G16B16A16_FLOAT,
        }
    }

    pub const fn texture_format(self) -> wgpu::TextureFormat {
        match self {
            Self::Bgra8 => wgpu::TextureFormat::Bgra8Unorm,
            Self::Rgba8 => wgpu::TextureFormat::Rgba8Unorm,
            Self::Rgb10a2 => wgpu::TextureFormat::Rgb10a2Unorm,
            Self::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
        }
    }

    pub const fn linear_format(self) -> Option<wgpu::TextureFormat> {
        match self {
            Self::Bgra8 => Some(wgpu::TextureFormat::Bgra8UnormSrgb),
            Self::Rgba8 => Some(wgpu::TextureFormat::Rgba8UnormSrgb),
            Self::Rgb10a2 | Self::Rgba16Float => None,
        }
    }

    pub const fn channels(self) -> SourceChannels {
        match self {
            Self::Bgra8 | Self::Rgba8 | Self::Rgb10a2 => {
                SourceChannels::float(ChannelOrder::Rgba, true)
            }

            Self::Rgba16Float => SourceChannels::float(ChannelOrder::Rgba, false),
        }
    }

    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Bgra8 | Self::Rgba8 | Self::Rgb10a2 => 4,
            Self::Rgba16Float => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum SharedPlanarFormat {
    Nv12,
    P010,
}

impl SharedPlanarFormat {
    pub const fn from_dxgi(format: DXGI_FORMAT) -> Option<Self> {
        match format {
            DXGI_FORMAT_NV12 => Some(Self::Nv12),
            DXGI_FORMAT_P010 => Some(Self::P010),
            _ => None,
        }
    }

    pub const fn dxgi(self) -> DXGI_FORMAT {
        match self {
            Self::Nv12 => DXGI_FORMAT_NV12,
            Self::P010 => DXGI_FORMAT_P010,
        }
    }

    pub const fn texture_format(self) -> wgpu::TextureFormat {
        match self {
            Self::Nv12 => wgpu::TextureFormat::NV12,
            Self::P010 => wgpu::TextureFormat::P010,
        }
    }

    pub const fn pixel_format(self) -> PixelFormat {
        PixelFormat {
            chroma: ChromaSubsampling::Yuv420,
            depth: match self {
                Self::Nv12 => BitDepth::Eight,
                Self::P010 => BitDepth::Ten,
            },
        }
    }
}

pub(crate) const fn is_typeless(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_B8G8R8A8_TYPELESS
            | DXGI_FORMAT_B8G8R8X8_TYPELESS
            | DXGI_FORMAT_R8G8B8A8_TYPELESS
            | DXGI_FORMAT_R10G10B10A2_TYPELESS
            | DXGI_FORMAT_R16G16B16A16_TYPELESS
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_round_trips_through_its_dxgi_code() {
        for format in [
            SharedTextureFormat::Bgra8,
            SharedTextureFormat::Rgba8,
            SharedTextureFormat::Rgb10a2,
            SharedTextureFormat::Rgba16Float,
        ] {
            assert_eq!(SharedTextureFormat::from_dxgi(format.dxgi()), Some(format));
        }
    }

    #[test]
    fn eight_bit_typeless_formats_get_an_srgb_view() {
        assert!(is_typeless(SharedTextureFormat::Bgra8.dxgi()));
        assert!(is_typeless(SharedTextureFormat::Rgba8.dxgi()));
        assert!(!is_typeless(DXGI_FORMAT_B8G8R8A8_UNORM));

        assert_eq!(
            SharedTextureFormat::Bgra8.linear_format(),
            Some(wgpu::TextureFormat::Bgra8UnormSrgb)
        );
        assert_eq!(SharedTextureFormat::Rgba16Float.linear_format(), None);
    }

    #[test]
    fn planar_formats_round_trip_and_name_their_depth() {
        for format in [SharedPlanarFormat::Nv12, SharedPlanarFormat::P010] {
            assert_eq!(SharedPlanarFormat::from_dxgi(format.dxgi()), Some(format));
        }

        assert_eq!(
            SharedPlanarFormat::from_dxgi(DXGI_FORMAT_B8G8R8A8_UNORM),
            None
        );
        assert_eq!(SharedPlanarFormat::P010.pixel_format().depth, BitDepth::Ten);
        assert_eq!(
            SharedPlanarFormat::Nv12.texture_format(),
            wgpu::TextureFormat::NV12
        );
    }

    #[test]
    fn float_frames_keep_their_alpha_lane() {
        assert!(!SharedTextureFormat::Rgba16Float.channels().opaque);
        assert!(SharedTextureFormat::Bgra8.channels().opaque);
    }
}
