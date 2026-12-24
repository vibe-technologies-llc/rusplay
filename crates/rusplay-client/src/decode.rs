use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

use rusplay_config::VideoDecoderConfig;
use rusplay_core::{ChromaSiting, Codec, ColorSpace, Resolution};
use rusplay_decode::{DecodeError, DecodedFrame, VideoDecoder};

use crate::{
    ClientError,
    receive::{DecodeInput, Feedback},
    slot::Slot,
    stats::Counters,
};

const STOP_POLL: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub(crate) struct DecodedVideo {
    pub decoded: DecodedFrame,
    pub number: u32,
    pub keyframe: bool,
    pub color: ColorSpace,
    pub siting: Option<ChromaSiting>,
    pub stacked: Option<Resolution>,
    pub captured_micros: u64,
    pub received_at: Instant,
    pub decoded_at: Instant,
}

#[derive(Debug)]
pub(crate) struct DecodeLinks {
    pub queue: Receiver<DecodeInput>,
    pub output: Arc<Slot<DecodedVideo>>,
    pub feedback: Sender<Feedback>,
    pub stop: Arc<AtomicBool>,
    pub counters: Arc<Counters>,
}

struct CloseOnExit<'a>(&'a Slot<DecodedVideo>);

impl Drop for CloseOnExit<'_> {
    fn drop(&mut self) {
        drop(self.0.close());
    }
}

pub(crate) fn run(config: &VideoDecoderConfig, links: &DecodeLinks) -> Result<(), ClientError> {
    let _close = CloseOnExit(&links.output);

    let result = decode_loop(config, links);

    links.stop.store(true, Ordering::Relaxed);

    result
}

struct OpenDecoder {
    codec: Codec,
    decoder: Box<dyn VideoDecoder>,
}

fn decoder_for<'a>(
    slot: &'a mut Option<OpenDecoder>,
    codec: Codec,
    config: &VideoDecoderConfig,
) -> Result<&'a mut dyn VideoDecoder, DecodeError> {
    let open = match slot.take() {
        Some(open) if open.codec == codec => open,
        _ => OpenDecoder {
            codec,
            decoder: rusplay_decode::open(codec, config)?,
        },
    };

    Ok(slot.insert(open).decoder.as_mut())
}

fn decode_loop(config: &VideoDecoderConfig, links: &DecodeLinks) -> Result<(), ClientError> {
    decode_with_active(config, links, None)
}

fn decode_with_active(
    config: &VideoDecoderConfig,
    links: &DecodeLinks,
    mut active: Option<OpenDecoder>,
) -> Result<(), ClientError> {
    let mut dump = crate::packet_dump::PacketDump::from_env();
    let mut skipping = false;

    loop {
        let input = match links.queue.recv_timeout(STOP_POLL) {
            Ok(input) => input,

            Err(RecvTimeoutError::Timeout) => {
                if links.stop.load(Ordering::Relaxed) {
                    break;
                }

                continue;
            }

            Err(RecvTimeoutError::Disconnected) => break,
        };

        if links.stop.load(Ordering::Relaxed) {
            break;
        }

        let video = match input {
            DecodeInput::Open(codec) => {
                decoder_for(&mut active, codec, config)?;
                continue;
            }

            DecodeInput::Video(video) => video,
        };

        if video.frame.keyframe {
            skipping = false;
        } else if skipping {
            links.counters.frames_skipped.increment();
            continue;
        }

        if let Some(dump) = &mut dump {
            dump.record(&video, &links.counters);
        }

        let result = decoder_for(&mut active, video.stream.codec, config)?.decode(&video.frame);

        if result.is_ok() {
            links
                .feedback
                .send(Feedback::Decoded {
                    frame: video.number,
                })
                .ok();
        }
        match result {
            Ok(Some(picture)) => {
                links.counters.frames_decoded.increment();

                let color = picture.color.over(video.stream.color);
                let siting = Some(resolve_siting(
                    picture.color.chroma_siting,
                    video.stream.siting,
                ));
                let decoded_at = Instant::now();

                if let Some(latency) = links
                    .counters
                    .clock
                    .since_capture(video.captured_micros, decoded_at)
                {
                    links.counters.capture_to_decode.record(latency);
                }

                let output = DecodedVideo {
                    decoded: picture,
                    number: video.number,
                    keyframe: video.frame.keyframe,
                    color,
                    siting,
                    stacked: video.stacked,
                    captured_micros: video.captured_micros,
                    received_at: video.received_at,
                    decoded_at,
                };
                match links.output.put(output) {
                    Ok(Some(superseded)) => {
                        links.counters.frames_superseded.increment();
                        drop(superseded);
                    }

                    Ok(None) => {}
                    Err(_) => break,
                }
            }

            Ok(None) => {}
            Err(error) if video.frame.keyframe => return Err(error.into()),

            Err(_) => {
                links.counters.decode_errors.increment();
                skipping = true;
                links
                    .feedback
                    .send(Feedback::DecodeFailed {
                        frame: video.number,
                    })
                    .ok();
            }
        }
    }

    Ok(())
}

const fn resolve_siting(bitstream: Option<ChromaSiting>, described: ChromaSiting) -> ChromaSiting {
    match bitstream {
        Some(siting) => siting,
        None => described,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use rusplay_config::SoftwareDecoderConfig;

    use super::*;

    #[test]
    fn the_bitstream_siting_wins_over_the_described_one() {
        for bitstream in [ChromaSiting::Left, ChromaSiting::Center] {
            for described in [ChromaSiting::Left, ChromaSiting::Center] {
                assert_eq!(resolve_siting(Some(bitstream), described), bitstream);
            }
        }
    }

    #[test]
    fn the_described_siting_covers_a_bitstream_that_signals_none() {
        for described in [ChromaSiting::Left, ChromaSiting::Center] {
            assert_eq!(resolve_siting(None, described), described);
        }
    }

    #[test]
    fn a_decoder_open_request_opens_the_decoder_before_any_frame() {
        let (queue, queued) = mpsc::sync_channel(4);
        let (feedback, _feedback_received) = mpsc::channel();

        let links = DecodeLinks {
            queue: queued,
            output: Arc::new(Slot::new()),
            feedback,
            stop: Arc::new(AtomicBool::new(false)),
            counters: Arc::new(Counters::default()),
        };
        let config = VideoDecoderConfig::Vaapi(rusplay_config::VaapiDecoderConfig {
            device: "/dev/null".into(),
            ..Default::default()
        });

        queue.send(DecodeInput::Open(Codec::H264)).unwrap();
        drop(queue);

        let result = run(&config, &links);

        assert!(matches!(result, Err(ClientError::Decode(_))));
        assert_eq!(links.counters.snapshot().frames_decoded, 0);
    }

    #[test]
    fn the_stop_flag_ends_decode_while_the_queue_sender_is_alive() {
        let (queue, queued) = mpsc::sync_channel(4);
        let (feedback, _feedback_received) = mpsc::channel();
        let output = Arc::new(Slot::new());

        let links = DecodeLinks {
            queue: queued,
            output: Arc::clone(&output),
            feedback,
            stop: Arc::new(AtomicBool::new(false)),
            counters: Arc::new(Counters::default()),
        };
        let stop = Arc::clone(&links.stop);
        let config = VideoDecoderConfig::Software(SoftwareDecoderConfig::default());
        let (finished, finished_received) = mpsc::channel();

        let worker = std::thread::spawn(move || {
            finished.send(run(&config, &links)).ok();
        });

        stop.store(true, Ordering::Relaxed);

        let result = finished_received.recv_timeout(Duration::from_secs(10));

        worker.join().unwrap();

        assert!(matches!(result, Ok(Ok(()))));
        assert!(output.take().is_none());

        drop(queue);
    }
    struct FailingInter;
    impl VideoDecoder for FailingInter {
        fn decode(
            &mut self,
            frame: &rusplay_core::EncodedFrame,
        ) -> Result<Option<DecodedFrame>, DecodeError> {
            if frame.keyframe {
                Ok(None)
            } else {
                Err(DecodeError::SurfacePoolExhausted { capacity: 0 })
            }
        }
    }

    #[test]
    fn decode_failure_skips_inter_frames_until_a_keyframe() {
        use rusplay_core::{ChromaPacking, CodecFormat, PixelFormat, Timestamp};
        use rusplay_protocol::StreamDescription;

        use crate::receive::EncodedVideo;

        let (queue, queued) = mpsc::channel();
        let (feedback, received) = mpsc::channel();

        let links = DecodeLinks {
            queue: queued,
            output: Arc::new(Slot::new()),
            feedback,
            stop: Arc::new(AtomicBool::new(false)),
            counters: Arc::new(Counters::default()),
        };
        let codec = Codec::H264;

        for (number, keyframe) in [(0, false), (1, false), (2, true)] {
            queue
                .send(DecodeInput::Video(EncodedVideo {
                    number,
                    frame: rusplay_core::EncodedFrame {
                        codec,
                        timestamp: Timestamp::from_micros(0),
                        keyframe,
                        data: vec![1].into(),
                    },
                    stream: StreamDescription {
                        generation: 0,
                        codec,
                        resolution: Resolution::new(64, 64),
                        format: PixelFormat::default(),
                        color: ColorSpace::default(),
                        configured: CodecFormat::new(codec, PixelFormat::default()),
                        siting: ChromaSiting::Left,
                        packing: ChromaPacking::None,
                    },
                    recovers_from: None,
                    stacked: None,
                    captured_micros: 0,
                    received_at: Instant::now(),
                }))
                .unwrap();
        }

        drop(queue);

        let config = VideoDecoderConfig::Software(SoftwareDecoderConfig::default());

        decode_with_active(
            &config,
            &links,
            Some(OpenDecoder {
                codec,
                decoder: Box::new(FailingInter),
            }),
        )
        .unwrap();

        assert_eq!(links.counters.snapshot().frames_skipped, 1);
        assert_eq!(links.counters.snapshot().decode_errors, 1);
        assert_eq!(
            received.try_iter().collect::<Vec<_>>(),
            [
                Feedback::DecodeFailed { frame: 0 },
                Feedback::Decoded { frame: 2 }
            ]
        );
    }
}
