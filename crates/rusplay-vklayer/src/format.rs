use ash::vk;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CaptureFormat {
    pub export: vk::Format,
    pub fourcc: u32,
}

const fn fourcc(code: [u8; 4]) -> u32 {
    u32::from_le_bytes(code)
}

pub(crate) const fn capture_format(format: vk::Format) -> Option<CaptureFormat> {
    let (export, code) = match format {
        vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB => {
            (vk::Format::B8G8R8A8_UNORM, *b"XR24")
        }

        vk::Format::R8G8B8A8_UNORM | vk::Format::R8G8B8A8_SRGB => {
            (vk::Format::R8G8B8A8_UNORM, *b"XB24")
        }

        vk::Format::A2R10G10B10_UNORM_PACK32 => (vk::Format::A2R10G10B10_UNORM_PACK32, *b"XR30"),
        vk::Format::A2B10G10R10_UNORM_PACK32 => (vk::Format::A2B10G10R10_UNORM_PACK32, *b"XB30"),
        vk::Format::R16G16B16A16_SFLOAT => (vk::Format::R16G16B16A16_SFLOAT, *b"AB4H"),
        _ => return None,
    };

    Some(CaptureFormat {
        export,
        fourcc: fourcc(code),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_swapchains_export_their_unorm_twin() {
        let srgb = capture_format(vk::Format::B8G8R8A8_SRGB).unwrap();
        let unorm = capture_format(vk::Format::B8G8R8A8_UNORM).unwrap();

        assert_eq!(srgb, unorm);
        assert_eq!(srgb.export, vk::Format::B8G8R8A8_UNORM);
        assert_eq!(srgb.fourcc, fourcc(*b"XR24"));
    }

    #[test]
    fn each_capturable_format_has_its_drm_twin() {
        let cases = [
            (vk::Format::R8G8B8A8_SRGB, *b"XB24"),
            (vk::Format::A2R10G10B10_UNORM_PACK32, *b"XR30"),
            (vk::Format::A2B10G10R10_UNORM_PACK32, *b"XB30"),
            (vk::Format::R16G16B16A16_SFLOAT, *b"AB4H"),
        ];

        for (format, code) in cases {
            assert_eq!(capture_format(format).unwrap().fourcc, fourcc(code));
        }

        assert_eq!(capture_format(vk::Format::R5G6B5_UNORM_PACK16), None);
    }
}
