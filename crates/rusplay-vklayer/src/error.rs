use ash::vk;

#[derive(Debug, thiserror::Error)]
pub(crate) enum LayerError {
    #[error("{call} failed with {result}")]
    Vulkan {
        call: &'static str,
        result: vk::Result,
    },
    #[error("format {0:?} has no modifier both sides can share")]
    NoSharedModifier(vk::Format),
    #[error("no memory type fits the export image")]
    NoMemoryType,
    #[error("export images were given different modifiers")]
    ModifierMismatch,
    #[error("modifier {0:#x} reports {1} planes")]
    PlaneCount(u64, u32),
    #[error("the host does not take fourcc {0:#010x}")]
    FormatRefused(u32),
    #[error(transparent)]
    Gamecap(#[from] rusplay_gamecap::GamecapError),
}

pub(crate) fn check(call: &'static str, result: vk::Result) -> Result<(), LayerError> {
    if result == vk::Result::SUCCESS {
        Ok(())
    } else {
        Err(LayerError::Vulkan { call, result })
    }
}
