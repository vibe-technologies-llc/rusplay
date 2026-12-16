use std::{
    env,
    fmt::Display,
    fs::OpenOptions,
    io::{self, Write},
    thread,
};

use rusplay_config::{Config, VideoEncoderConfig};
use rusplay_encode::{EncodeError, capabilities};

const REQUIRE_VARIABLE: &str = "RUSPLAY_REQUIRE_HW";
const SKIP_LOG_VARIABLE: &str = "RUSPLAY_SKIP_LOG";

fn required() -> bool {
    env::var(REQUIRE_VARIABLE).is_ok_and(|value| value == "1")
}

pub(crate) fn require<T>(found: Option<T>, what: impl Display) -> Option<T> {
    if found.is_none() {
        missing(what);
    }

    found
}

pub(crate) fn missing(what: impl Display) {
    assert!(
        !required(),
        "{}: {what} is missing and {REQUIRE_VARIABLE}=1",
        test_name(),
    );

    unsupported(what);
}

pub(crate) fn unsupported(what: impl Display) {
    report_skip(&format!("skipped {}: {what}\n", test_name()));
}

fn test_name() -> String {
    thread::current().name().unwrap_or("<unnamed>").to_owned()
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn encoder_supports_configured_format(config: &Config) -> bool {
    match capabilities(&config.video.encoder) {
        Ok(found)
            if found.supports(
                config.video.stream_codec(),
                config.video.stream_pixel_format(),
            ) =>
        {
            true
        }

        Ok(_) => {
            unsupported("the configured codec and pixel format");
            false
        }

        Err(error)
            if is_hardware(&config.video.encoder)
                && !matches!(error, EncodeError::BackendNotCompiled { .. }) =>
        {
            missing(error);
            false
        }

        Err(error) => {
            unsupported(error);
            false
        }
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn is_hardware(encoder: &VideoEncoderConfig) -> bool {
    matches!(
        encoder,
        VideoEncoderConfig::Vaapi(_)
            | VideoEncoderConfig::Nvenc(_)
            | VideoEncoderConfig::MediaFoundation(_)
    )
}

fn report_skip(line: &str) {
    let _ = io::stderr().write_all(line.as_bytes());

    if let Some(path) = env::var_os(SKIP_LOG_VARIABLE)
        && let Ok(mut log) = OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = log.write_all(line.as_bytes());
    }
}
