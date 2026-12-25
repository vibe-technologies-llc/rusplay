use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use gpui::Context;
use rusplay_core::{BitDepth, ChromaSubsampling, Codec, CodecFormat, PixelFormat};

use super::HostPageView;
use crate::hosting::{
    Admission, HostEvent, HostStats, LiveStream, NegotiatedFormat, PairedClient, PeerId, Pin,
};

const LISTENING: ([u8; 4], u16) = ([0, 0, 0, 0], 47800);
const CLIENT: ([u8; 4], u16) = ([192, 168, 1, 9], 50214);
const PAIRING_WINDOW: Duration = Duration::from_secs(120);
const PAIRING_ELAPSED: Duration = Duration::from_millis(41_500);
const PAIRED: [&str; 3] = ["Laptop", "Steam Deck", "Studio tablet"];

impl HostPageView {
    pub fn stage_paired(&mut self, cx: &mut Context<Self>) {
        self.paired = (1_u8..)
            .zip(PAIRED)
            .map(|(byte, name)| PairedClient {
                id: PeerId([byte; 16]),
                name: name.to_owned(),
            })
            .collect();
        cx.notify();
    }

    pub fn stage_pairing(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();

        self.model.begin_start();
        self.model.started(SocketAddr::from(LISTENING));
        self.model.apply(
            &HostEvent::PairingOpened {
                pin: Pin::parse("482913").unwrap(),
                window: PAIRING_WINDOW,
            },
            now.checked_sub(PAIRING_ELAPSED).unwrap_or(now),
        );
        cx.notify();
    }

    pub fn stage_streaming(&mut self, cx: &mut Context<Self>) {
        let start = Instant::now();
        let format = CodecFormat::new(
            Codec::Hevc,
            PixelFormat {
                chroma: ChromaSubsampling::Yuv444,
                depth: BitDepth::Ten,
            },
        );
        let stream = |frames: u64| LiveStream {
            client: SocketAddr::from(CLIENT),
            stats: HostStats {
                frames_sent: frames,
                frames_encoded: frames,
                keyframes_sent: 2,
                rtt: Some(Duration::from_micros(620)),
                bitrate_target_kbps: Some(80_000),
                ..HostStats::default()
            },
            format: Some(NegotiatedFormat {
                configured: format,
                chosen: format,
                packed: None,
            }),
        };

        self.stage_pairing(cx);
        self.model.apply(
            &HostEvent::ClientAdmitted {
                address: SocketAddr::from(CLIENT),
                peer: PeerId([1; 16]),
                name: PAIRED[0].to_owned(),
                admission: Admission::Reconnected,
            },
            start,
        );
        self.model.observe(Some(&stream(0)), start);
        self.model
            .observe(Some(&stream(144)), start + Duration::from_secs(1));
        cx.notify();
    }
}
