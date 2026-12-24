use rusplay_config::VideoEncoderConfig;
use rusplay_core::FormatOffer;

use crate::HostError;

pub fn encoder_formats(config: &VideoEncoderConfig) -> Result<FormatOffer, HostError> {
    let found = rusplay_encode::capabilities(config)?;

    Ok(FormatOffer {
        formats: found.format_set(),
        packed: found.packed_chroma(),
    })
}

pub fn resolve_encoder(config: &VideoEncoderConfig) -> VideoEncoderConfig {
    rusplay_encode::resolve(config, rusplay_encode::PreferredGpu::default())
}
