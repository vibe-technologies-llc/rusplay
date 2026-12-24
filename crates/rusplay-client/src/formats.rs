use rusplay_config::VideoDecoderConfig;
use rusplay_core::FormatOffer;

use crate::ClientError;

pub fn decoder_formats(config: &VideoDecoderConfig) -> Result<FormatOffer, ClientError> {
    Ok(rusplay_decode::capabilities(config)?.offer())
}

pub fn resolve_decoder(config: &VideoDecoderConfig) -> VideoDecoderConfig {
    rusplay_decode::resolve(config, &rusplay_decode::PresentingGpu::default())
}
