use std::{net::SocketAddr, time::Duration};

use rusplay_client::{ClientStats, StreamDescription};
use rusplay_config::{InputConfig, VideoDecoderConfig};
use rusplay_core::{ChromaPacking, Codec, ColorRange};

use super::chord_label;
use crate::stats::{
    Series, StreamRates, bitrate_text, fps_text, headline_latency, millis, millis_text,
    quality_rows, rate_text,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reading {
    Value(String),
    Keys {
        prefix: Option<&'static str>,
        keys: Vec<String>,
    },
    Waiting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub label: &'static str,
    pub value: Reading,
    pub attention: bool,
}

impl Row {
    fn value(label: &'static str, value: impl Into<String>) -> Self {
        Self {
            label,
            value: Reading::Value(value.into()),
            attention: false,
        }
    }

    fn waiting(label: &'static str) -> Self {
        Self {
            label,
            value: Reading::Waiting,
            attention: false,
        }
    }

    fn keys(label: &'static str, prefix: Option<&'static str>, chord: &str) -> Self {
        Self {
            label,
            value: Reading::Keys {
                prefix,
                keys: chord.split('+').map(str::to_owned).collect(),
            },
            attention: false,
        }
    }

    fn maybe(label: &'static str, value: Option<String>) -> Self {
        value.map_or_else(|| Self::waiting(label), |value| Self::value(label, value))
    }

    fn rate(label: &'static str, value: Option<f64>) -> Self {
        Self {
            attention: value.is_some_and(|value| value > 0.0),
            ..Self::maybe(label, value.map(rate_text))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionKind {
    Connection,
    Stream,
    Latency,
    Delivery,
    Audio,
    Quality,
    Shortcuts,
}

impl SectionKind {
    pub const fn title(self) -> &'static str {
        match self {
            Self::Connection => "Connection",
            Self::Stream => "Stream",
            Self::Latency => "Latency",
            Self::Delivery => "Delivery",
            Self::Audio => "Audio",
            Self::Quality => "Encode quality",
            Self::Shortcuts => "Shortcuts",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub kind: SectionKind,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Figure {
    pub label: &'static str,
    pub value: Option<String>,
    pub unit: &'static str,
    pub series: Series,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageKind {
    HostAndNetwork,
    Decode,
    Present,
    Display,
}

impl StageKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::HostAndNetwork => "Host and network",
            Self::Decode => "Decode",
            Self::Present => "Present",
            Self::Display => "Display",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stage {
    pub kind: StageKind,
    pub time: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Readout {
    pub figures: [Figure; 3],
    pub stages: Option<Vec<Stage>>,
    pub sections: Vec<Section>,
}

#[derive(Clone, Copy, Debug)]
pub struct Sources<'a> {
    pub host: &'a str,
    pub address: SocketAddr,
    pub decoder: &'a VideoDecoderConfig,
    pub preferred_bitrate_kbps: u32,
    pub input: &'a InputConfig,
    pub format: Option<StreamDescription>,
    pub stats: Option<&'a ClientStats>,
    pub rates: Option<&'a StreamRates>,
}

impl Sources<'_> {
    pub fn readout(&self) -> Readout {
        Readout {
            figures: [
                self.latency_figure(),
                Figure {
                    label: "Presented",
                    value: self
                        .rates
                        .map(|rates| format!("{:.1}", rates.presented_fps)),
                    unit: "fps",
                    series: Series::Presented,
                },
                Figure {
                    label: "Round trip",
                    value: self
                        .stats
                        .and_then(|stats| stats.rtt)
                        .map(|rtt| format!("{:.1}", millis(rtt))),
                    unit: "ms",
                    series: Series::RoundTrip,
                },
            ],
            stages: self.latency_stages(),
            sections: vec![
                self.connection(),
                self.stream(),
                self.latency(),
                self.delivery(),
                self.audio(),
                self.quality(),
                self.shortcuts(),
            ],
        }
    }

    fn latency_figure(&self) -> Figure {
        match self.rates.and_then(headline_latency) {
            Some(headline) => Figure {
                label: headline.label,
                value: Some(format!("{:.1}", millis(headline.time))),
                unit: "ms",
                series: Series::Latency,
            },
            None => Figure {
                label: "Latency",
                value: None,
                unit: "ms",
                series: Series::Latency,
            },
        }
    }

    fn latency_stages(&self) -> Option<Vec<Stage>> {
        let rates = self.rates?;
        let end_to_end = rates.end_to_end?;
        let display = rates.display.and_then(|display| display.capture_to_display);

        let marks = [
            (StageKind::HostAndNetwork, end_to_end.receive),
            (StageKind::Decode, end_to_end.decode),
            (StageKind::Present, Some(end_to_end.present)),
            (StageKind::Display, display),
        ];

        let mut reached = Duration::ZERO;

        Some(
            marks
                .into_iter()
                .filter_map(|(kind, mark)| {
                    let mark = mark?;
                    let time = mark.saturating_sub(reached);

                    reached = reached.max(mark);
                    Some(Stage { kind, time })
                })
                .collect(),
        )
    }

    fn connection(&self) -> Section {
        Section {
            kind: SectionKind::Connection,
            rows: vec![
                Row::value("Host", self.host),
                Row::value("Address", self.address.to_string()),
                Row::maybe(
                    "Round trip",
                    self.stats.and_then(|stats| stats.rtt).map(millis_text),
                ),
            ],
        }
    }

    fn stream(&self) -> Section {
        let format = self.format;
        let mut rows = vec![
            Row::maybe(
                "Codec",
                format.map(|format| {
                    format!(
                        "{} · {}-bit {}{}",
                        codec_label(format.codec),
                        format.format.depth.bits(),
                        format.format.chroma,
                        packing_label(format.packing)
                    )
                }),
            ),
            Row::maybe(
                "Resolution",
                format.map(|format| format.resolution.to_string()),
            ),
            Row::maybe(
                "Colour",
                format.map(|format| {
                    format!(
                        "{} · {} · {}",
                        format.color.primaries,
                        format.color.transfer,
                        range_label(format.color.range)
                    )
                }),
            ),
        ];

        if let Some(format) = format.filter(StreamDescription::is_fallback) {
            rows.push(Row {
                attention: true,
                ..Row::value("Configured", format.configured.to_string())
            });
        }

        rows.extend([
            Row::value("Decoder", decoder_label(self.decoder)),
            Row::value(
                "Preferred bitrate",
                bitrate_text(self.preferred_bitrate_kbps),
            ),
            Row::maybe(
                "Host limit",
                self.stats
                    .and_then(|stats| stats.host_limit_kbps)
                    .map(host_limit_text),
            ),
            Row::maybe(
                "Adaptive target",
                self.stats.map(|stats| {
                    stats
                        .bitrate_target_kbps
                        .map_or_else(|| "unavailable".to_owned(), bitrate_text)
                }),
            ),
        ]);

        Section {
            kind: SectionKind::Stream,
            rows,
        }
    }

    fn latency(&self) -> Section {
        let end_to_end = self.rates.and_then(|rates| rates.end_to_end);
        let client = self.rates.and_then(|rates| rates.latency);
        let display = self.rates.and_then(|rates| rates.display);
        let feedback = |value: Option<String>| match (self.rates, value) {
            (_, Some(value)) => Some(value),
            (Some(_), None) => Some("no feedback".to_owned()),
            (None, None) => None,
        };

        Section {
            kind: SectionKind::Latency,
            rows: vec![
                Row::maybe(
                    "Capture → receive",
                    end_to_end
                        .and_then(|end_to_end| end_to_end.receive)
                        .map(millis_text),
                ),
                Row::maybe(
                    "Capture → decode",
                    end_to_end
                        .and_then(|end_to_end| end_to_end.decode)
                        .map(millis_text),
                ),
                Row::maybe(
                    "Capture → present",
                    end_to_end.map(|end_to_end| millis_text(end_to_end.present)),
                ),
                Row::maybe(
                    "Capture → display",
                    feedback(
                        display
                            .and_then(|display| display.capture_to_display)
                            .map(millis_text),
                    ),
                ),
                Row::maybe(
                    "Client decode",
                    client.map(|client| millis_text(client.decode)),
                ),
                Row::maybe(
                    "Client present",
                    client.map(|client| millis_text(client.present)),
                ),
                Row::maybe(
                    "Client total",
                    client.map(|client| millis_text(client.total())),
                ),
                Row::maybe("Client peak", client.map(|client| millis_text(client.peak))),
                Row::maybe(
                    "Submit → display",
                    feedback(display.map(|display| millis_text(display.submit_to_display))),
                ),
                Row::maybe(
                    "Display refresh",
                    feedback(display.map(|display| {
                        display.refresh.map_or_else(
                            || "variable".to_owned(),
                            |refresh| format!("{:.1} Hz", 1.0 / refresh.as_secs_f64()),
                        )
                    })),
                ),
            ],
        }
    }

    fn delivery(&self) -> Section {
        let rates = self.rates;

        Section {
            kind: SectionKind::Delivery,
            rows: vec![
                Row::maybe(
                    "Presented",
                    rates.map(|rates| fps_text(rates.presented_fps)),
                ),
                Row::maybe("Received", rates.map(|rates| fps_text(rates.received_fps))),
                Row::rate("Lost or skipped", rates.map(|rates| rates.frames_lost)),
                Row::maybe(
                    "Recovered",
                    rates.map(|rates| rate_text(rates.frames_recovered)),
                ),
                Row::maybe(
                    "Superseded",
                    rates.map(|rates| rate_text(rates.frames_superseded)),
                ),
                Row::maybe(
                    "Keyframe requests",
                    rates.map(|rates| rate_text(rates.keyframe_requests)),
                ),
                Row::rate("Decode errors", rates.map(|rates| rates.decode_errors)),
            ],
        }
    }

    fn audio(&self) -> Section {
        Section {
            kind: SectionKind::Audio,
            rows: vec![
                Row::rate("Underruns", self.rates.map(|rates| rates.audio_underruns)),
                Row::maybe(
                    "Jitter buffer",
                    self.rates.map(|rates| millis_text(rates.audio_buffer)),
                ),
            ],
        }
    }

    fn quality(&self) -> Section {
        let rows = self.stats.map_or_else(
            || vec![Row::waiting("Status")],
            |stats| {
                quality_rows(stats)
                    .into_iter()
                    .map(|(label, value)| Row::value(label, value))
                    .collect()
            },
        );

        Section {
            kind: SectionKind::Quality,
            rows,
        }
    }

    fn shortcuts(&self) -> Section {
        let input = self.input;
        let mut rows = vec![Row::keys(
            "Release input",
            None,
            chord_label(input.release_chord),
        )];

        if input.escape_hold_ms != 0 {
            rows.push(Row::keys(
                "Release and leave fullscreen",
                Some(HOLD_PREFIX),
                ESCAPE_KEY,
            ));
        }

        if input.hotkeys {
            let chord = chord_label(input.hotkey_chord);
            let hotkey = |label, key| Row::keys(label, None, &format!("{chord}+{key:?}"));

            rows.extend([
                hotkey("Fullscreen", input.hotkey_fullscreen),
                hotkey("Details", input.hotkey_stats),
                hotkey("Disconnect", input.hotkey_disconnect),
                hotkey("Pointer mode", input.hotkey_pointer_mode),
                hotkey("Next display", input.hotkey_next_display),
            ]);
        }

        Section {
            kind: SectionKind::Shortcuts,
            rows,
        }
    }
}

const UNSTEERED_LIMIT_KBPS: u32 = 0;
const HOLD_PREFIX: &str = "hold";
const ESCAPE_KEY: &str = "Esc";

pub fn host_limit_text(kbps: u32) -> String {
    if kbps == UNSTEERED_LIMIT_KBPS {
        "constant quality".to_owned()
    } else {
        bitrate_text(kbps)
    }
}

const fn packing_label(packing: ChromaPacking) -> &'static str {
    match packing {
        ChromaPacking::None => "",
        ChromaPacking::Stacked => " packed",
    }
}

const fn codec_label(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "H.264",
        Codec::Hevc => "HEVC",
        Codec::Av1 => "AV1",
    }
}

const fn range_label(range: ColorRange) -> &'static str {
    match range {
        ColorRange::Full => "full range",
        ColorRange::Limited => "limited range",
    }
}

const fn decoder_label(decoder: &VideoDecoderConfig) -> &'static str {
    match decoder {
        VideoDecoderConfig::Auto(_) => "automatic",
        VideoDecoderConfig::Vaapi(config) if config.copy_output => "VAAPI · CPU copy",
        VideoDecoderConfig::Vaapi(_) => "VAAPI · GPU surfaces",
        VideoDecoderConfig::Nvdec(_) => "NVDEC · CPU upload",
        VideoDecoderConfig::MediaFoundation(_) => "Media Foundation · GPU textures",
        VideoDecoderConfig::Software(_) => "Software · CPU upload",
    }
}

#[cfg(test)]
mod tests;
