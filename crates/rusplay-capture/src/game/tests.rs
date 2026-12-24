use std::io::Write;

use rusplay_gamecap::{BufferInfo, Hello, PlaneLayout};

use super::*;

const XR24: DrmFourcc = DrmFourcc::from_code(*b"XR24");
const XR30: DrmFourcc = DrmFourcc::from_code(*b"XR30");
const LINEAR: u64 = 0;
const ADOBE_RGB_LINEAR: i32 = 1_000_104_011;
const WAIT: Duration = Duration::from_secs(5);

fn options(socket: &SocketAddress) -> GameOptions {
    GameOptions {
        socket: socket.clone(),
        hdr: HdrLevels::default(),
        fence_timeout: Duration::from_millis(50),
        formats: vec![
            FormatModifiers::new(XR30, [LINEAR]),
            FormatModifiers::new(XR24, [LINEAR, 7]),
        ],
        pass_through: PassThroughColor::Wine,
    }
}

struct FakeLayer {
    channel: Channel,
}

impl FakeLayer {
    fn connect(socket: &SocketAddress) -> Self {
        Self::connect_speaking(socket, PROTOCOL_VERSION)
    }

    fn connect_speaking(socket: &SocketAddress, version: u16) -> Self {
        let channel = Channel::connect(socket).unwrap();

        channel
            .send_layer(
                &LayerMessage::Hello(Hello {
                    version,
                    pid: std::process::id(),
                    name: "witcher3.exe".to_owned(),
                }),
                None,
            )
            .unwrap();

        Self { channel }
    }

    fn receive(&self) -> Option<HostMessage> {
        let mut buffer = [0; MAX_MESSAGE_LEN];

        if !self.channel.wait_readable(WAIT).unwrap() {
            return None;
        }

        let received = self.channel.receive(&mut buffer).unwrap()?;

        Some(HostMessage::decode(&buffer[..received.len]).unwrap())
    }

    fn handshake(&self) -> Vec<(u32, Vec<u64>)> {
        let mut formats = Vec::new();

        loop {
            match self.receive().unwrap() {
                HostMessage::Formats { fourcc, modifiers } => formats.push((fourcc, modifiers)),
                HostMessage::Ready => return formats,
                HostMessage::Release { .. } => panic!("release before ready"),
            }
        }
    }

    fn announce(&self, generation: u32, fourcc: DrmFourcc, color: SurfaceColor) {
        self.channel
            .send_layer(
                &LayerMessage::Swapchain(SwapchainInfo {
                    generation,
                    width: 64,
                    height: 32,
                    fourcc: fourcc.0,
                    modifier: LINEAR,
                    color,
                    slots: 2,
                }),
                None,
            )
            .unwrap();

        for slot in 0..2 {
            let mut file = tempfile::tempfile().unwrap();

            file.write_all(&[slot; 64 * 32 * 4]).unwrap();

            let fd = OwnedFd::from(file);

            self.channel
                .send_layer(
                    &LayerMessage::Buffer(BufferInfo {
                        generation,
                        slot,
                        planes: vec![PlaneLayout {
                            offset: 0,
                            stride: 256,
                        }],
                    }),
                    Some(fd.as_fd()),
                )
                .unwrap();
        }
    }

    fn present(&self, generation: u32, slot: u8, sequence: u64, fence: Option<&OwnedFd>) {
        self.channel
            .send_layer(
                &LayerMessage::Frame(FrameReady {
                    generation,
                    slot,
                    sequence,
                }),
                fence.map(AsFd::as_fd),
            )
            .unwrap();
    }
}

fn socket(directory: &tempfile::TempDir) -> SocketAddress {
    SocketAddress::Path(directory.path().join("game-capture.sock"))
}

#[test]
fn a_layer_is_told_the_formats_and_its_frames_come_out_leased() {
    let directory = tempfile::tempdir().unwrap();
    let path = socket(&directory);
    let mut capture = GameCapture::listen(options(&path)).unwrap();

    let layer = FakeLayer::connect(&path);
    let formats = layer.handshake();

    layer.announce(3, XR30, SurfaceColor::Hdr10St2084);
    layer
        .channel
        .send_layer(
            &LayerMessage::HdrMetadata {
                generation: 3,
                metadata: HdrMetadata {
                    red: [35_400, 14_600],
                    green: [8_500, 39_850],
                    blue: [6_550, 2_300],
                    white: [15_635, 16_450],
                    max_luminance: 10_000_000,
                    min_luminance: 50,
                    max_cll: 1_200,
                    max_fall: 400,
                },
            },
            None,
        )
        .unwrap();
    layer.present(3, 1, 0, None);

    let frame = capture.next_frame_timeout(WAIT).unwrap().unwrap().frame;
    let held = layer
        .channel
        .wait_readable(Duration::from_millis(50))
        .unwrap();

    let FrameBuffer::DmaBuf {
        modifier, planes, ..
    } = &frame.buffer
    else {
        panic!("not a dma-buf");
    };
    let modifier = *modifier;
    let planes = planes.clone();

    drop(frame.buffer);

    let released = layer.receive();

    assert_eq!(
        formats,
        vec![(XR30.0, vec![LINEAR]), (XR24.0, vec![LINEAR, 7])]
    );
    assert_eq!(frame.resolution, Resolution::new(64, 32));
    assert_eq!(frame.format, XR30);
    assert_eq!(modifier, LINEAR);
    assert_eq!(
        planes,
        vec![Plane {
            offset: 0,
            stride: 256
        }]
    );
    assert_eq!(frame.color.primaries, ColorPrimaries::Bt2020);
    assert_eq!(frame.color.transfer, TransferFunction::Pq);
    assert_eq!(
        frame.color.hdr.content_light,
        Some(ContentLightLevel {
            max_cll_nits: 1_200,
            max_fall_nits: 400
        })
    );
    assert_eq!(
        frame.color.hdr.mastering.map(|display| display.max_nits),
        Luminance::from_whole_nits(1000)
    );
    assert!(!held);
    assert_eq!(
        released,
        Some(HostMessage::Release {
            generation: 3,
            slot: 1
        })
    );
    assert_eq!(capture.stats().frames(), 1);
    assert_eq!(capture.stats().connections(), 1);
}

#[test]
fn frames_carry_the_output_the_layer_last_named() {
    let directory = tempfile::tempdir().unwrap();
    let path = socket(&directory);
    let mut capture = GameCapture::listen(options(&path)).unwrap();

    let layer = FakeLayer::connect(&path);
    let place = |position| {
        layer
            .channel
            .send_layer(
                &LayerMessage::Output {
                    generation: 1,
                    position,
                },
                None,
            )
            .unwrap();
        layer.present(1, 0, 0, None);
    };
    let mut output = || capture.next_frame_timeout(WAIT).unwrap().unwrap().output;

    layer.handshake();
    layer.announce(1, XR24, SurfaceColor::SrgbNonlinear);
    layer.present(1, 0, 0, None);

    let unnamed = output();

    place(Some(OutputPosition { x: 2560, y: -180 }));

    let named = output();

    place(None);

    let lost = output();

    assert_eq!(unnamed, None);
    assert_eq!(named, Some((2560, -180)));
    assert_eq!(lost, None);
}

#[test]
fn a_version_one_layer_is_still_captured() {
    let directory = tempfile::tempdir().unwrap();
    let path = socket(&directory);
    let mut capture = GameCapture::listen(options(&path)).unwrap();

    let layer = FakeLayer::connect_speaking(&path, 1);
    let formats = layer.handshake();

    layer.announce(1, XR24, SurfaceColor::SrgbNonlinear);
    layer.present(1, 0, 0, None);

    let game = capture.next_frame_timeout(WAIT).unwrap().unwrap();

    assert_eq!(formats.len(), 2);
    assert_eq!(game.output, None);
    assert_eq!(game.frame.format, XR24);
}

#[test]
fn a_layer_newer_than_the_host_is_refused_so_it_can_step_down() {
    let directory = tempfile::tempdir().unwrap();
    let path = socket(&directory);
    let capture = GameCapture::listen(options(&path)).unwrap();

    let newer = FakeLayer::connect_speaking(&path, PROTOCOL_VERSION + 1);
    let answer = newer.receive();

    assert_eq!(answer, None);
    assert_eq!(capture.stats().connections(), 0);
}

#[test]
fn a_newer_frame_supersedes_and_releases_the_unconsumed_one() {
    let directory = tempfile::tempdir().unwrap();
    let path = socket(&directory);
    let mut capture = GameCapture::listen(options(&path)).unwrap();

    let layer = FakeLayer::connect(&path);

    layer.handshake();
    layer.announce(1, XR24, SurfaceColor::SrgbNonlinear);
    layer.present(1, 0, 0, None);
    layer.present(1, 1, 1, None);

    let released = layer.receive();
    let frame = capture.next_frame_timeout(WAIT).unwrap().unwrap().frame;

    assert_eq!(
        released,
        Some(HostMessage::Release {
            generation: 1,
            slot: 0
        })
    );
    assert_eq!(frame.color.transfer, TransferFunction::Srgb);
    assert_eq!(frame.color.primaries, ColorPrimaries::Bt709);
}

#[test]
fn a_colour_space_with_no_model_is_refused_and_released_at_once() {
    let directory = tempfile::tempdir().unwrap();
    let path = socket(&directory);
    let mut capture = GameCapture::listen(options(&path)).unwrap();

    let layer = FakeLayer::connect(&path);

    layer.handshake();
    layer.announce(2, XR24, SurfaceColor::Other(ADOBE_RGB_LINEAR));
    layer.present(2, 0, 0, None);

    let released = layer.receive();
    let frame = capture
        .next_frame_timeout(Duration::from_millis(50))
        .unwrap();

    assert_eq!(
        released,
        Some(HostMessage::Release {
            generation: 2,
            slot: 0
        })
    );
    assert!(frame.is_none());
    assert_eq!(capture.stats().refused(), 1);
}

#[test]
fn a_fence_that_never_signals_still_delivers_the_frame_after_the_timeout() {
    let directory = tempfile::tempdir().unwrap();
    let path = socket(&directory);
    let mut capture = GameCapture::listen(options(&path)).unwrap();
    let (reader, _writer) = std::io::pipe().unwrap();
    let fence = OwnedFd::from(reader);

    let layer = FakeLayer::connect(&path);

    layer.handshake();
    layer.announce(1, XR24, SurfaceColor::SrgbNonlinear);
    layer.present(1, 0, 0, Some(&fence));

    let frame = capture.next_frame_timeout(WAIT).unwrap();

    assert!(frame.is_some());
    assert_eq!(capture.stats().fence_timeouts(), 1);
}

#[test]
fn the_newest_connection_wins() {
    let directory = tempfile::tempdir().unwrap();
    let path = socket(&directory);
    let mut capture = GameCapture::listen(options(&path)).unwrap();

    let first = FakeLayer::connect(&path);

    first.handshake();

    let second = FakeLayer::connect(&path);

    second.handshake();
    second.announce(9, XR24, SurfaceColor::SrgbNonlinear);
    second.present(9, 1, 0, None);

    let frame = capture.next_frame_timeout(WAIT).unwrap().unwrap().frame;
    let first_closed = first.receive();

    assert_eq!(frame.resolution, Resolution::new(64, 32));
    assert_eq!(first_closed, None);
    assert_eq!(capture.stats().connections(), 2);
}

#[test]
fn a_frame_before_the_hello_closes_the_connection() {
    let directory = tempfile::tempdir().unwrap();
    let path = socket(&directory);
    let mut capture = GameCapture::listen(options(&path)).unwrap();
    let channel = Channel::connect(&path).unwrap();

    channel
        .send_layer(
            &LayerMessage::Frame(FrameReady {
                generation: 0,
                slot: 0,
                sequence: 0,
            }),
            None,
        )
        .unwrap();

    let mut buffer = [0; MAX_MESSAGE_LEN];
    let readable = channel.wait_readable(WAIT).unwrap();
    let closed = channel.receive(&mut buffer).unwrap();

    assert!(readable);
    assert!(closed.is_none());
    assert!(
        capture
            .next_frame_timeout(Duration::from_millis(10))
            .unwrap()
            .is_none()
    );
}

#[test]
fn game_colour_spaces_map_onto_their_models() {
    let hdr = HdrLevels::default();

    let cases = [
        (
            XR24,
            SurfaceColor::SrgbNonlinear,
            Some((ColorPrimaries::Bt709, TransferFunction::Srgb)),
        ),
        (
            XR30,
            SurfaceColor::Hdr10St2084,
            Some((ColorPrimaries::Bt2020, TransferFunction::Pq)),
        ),
        (
            XR30,
            SurfaceColor::Hdr10Hlg,
            Some((ColorPrimaries::Bt2020, TransferFunction::Hlg)),
        ),
        (
            XR24,
            SurfaceColor::DisplayP3Nonlinear,
            Some((ColorPrimaries::DisplayP3, TransferFunction::Srgb)),
        ),
        (
            XR24,
            SurfaceColor::Bt709Nonlinear,
            Some((ColorPrimaries::Bt709, TransferFunction::Bt709)),
        ),
        (
            SCRGB_FOURCC,
            SurfaceColor::ExtendedSrgbLinear,
            Some((ColorPrimaries::Bt2020, TransferFunction::Pq)),
        ),
        (
            UNORM16_FOURCC,
            SurfaceColor::SrgbNonlinear,
            Some((ColorPrimaries::Bt709, TransferFunction::Srgb)),
        ),
        (
            UNORM16_FOURCC,
            SurfaceColor::Hdr10St2084,
            Some((ColorPrimaries::Bt2020, TransferFunction::Pq)),
        ),
        (XR24, SurfaceColor::ExtendedSrgbLinear, None),
        (SCRGB_FOURCC, SurfaceColor::SrgbNonlinear, None),
        (XR24, SurfaceColor::PassThrough, None),
        (UNORM16_FOURCC, SurfaceColor::ExtendedSrgbLinear, None),
        (UNORM16_FOURCC, SurfaceColor::PassThrough, None),
        (XR24, SurfaceColor::Other(ADOBE_RGB_LINEAR), None),
    ];

    for (fourcc, color, expected) in cases {
        let described =
            describe(fourcc, color, None, hdr).map(|space| (space.primaries, space.transfer));

        assert_eq!(described, expected, "{fourcc:?} {color:?}");
    }
}

#[test]
fn linear_spaces_are_sdr_linear_light_in_every_format() {
    let configured = HdrLevels::default();
    let hdr_metadata = HdrMetadata {
        red: [35_400, 14_600],
        green: [8_500, 39_850],
        blue: [6_550, 2_300],
        white: [15_635, 16_450],
        max_luminance: 10_000_000,
        min_luminance: 50,
        max_cll: 1_000,
        max_fall: 400,
    };

    let spaces = [
        (SurfaceColor::Bt709Linear, ColorPrimaries::Bt709),
        (SurfaceColor::Bt2020Linear, ColorPrimaries::Bt2020),
        (SurfaceColor::DisplayP3Linear, ColorPrimaries::DisplayP3),
    ];

    for fourcc in GAME_FORMATS {
        for (surface, primaries) in spaces {
            let described = describe(fourcc, surface, Some(hdr_metadata), configured).unwrap();

            assert_eq!(described.primaries, primaries, "{fourcc:?}");
            assert_eq!(described.transfer, TransferFunction::Linear, "{fourcc:?}");
            assert_eq!(described.range, ColorRange::Full, "{fourcc:?}");
            assert_eq!(described.hdr, configured, "{fourcc:?}");
        }
    }
}

#[test]
fn metadata_overrides_only_hdr_levels_and_bad_metadata_is_ignored() {
    let configured = HdrLevels::default();
    let inverted = HdrMetadata {
        red: [35_400, 14_600],
        green: [8_500, 39_850],
        blue: [6_550, 2_300],
        white: [15_635, 16_450],
        max_luminance: 50,
        min_luminance: 10_000_000,
        max_cll: 0,
        max_fall: 0,
    };

    let sdr = describe(
        XR24,
        SurfaceColor::SrgbNonlinear,
        Some(inverted),
        configured,
    )
    .unwrap();
    let hdr = describe(XR30, SurfaceColor::Hdr10St2084, Some(inverted), configured).unwrap();

    assert_eq!(sdr.hdr, configured);
    assert_eq!(hdr.hdr.mastering, configured.mastering);
    assert_eq!(hdr.hdr.content_light, configured.content_light);
}

#[test]
fn wine_pass_through_reads_by_format_and_can_be_refused() {
    let hdr10 = interpret_pass_through(XR30, SurfaceColor::PassThrough, PassThroughColor::Wine);
    let eight_bit = interpret_pass_through(XR24, SurfaceColor::PassThrough, PassThroughColor::Wine);
    let half_float = interpret_pass_through(
        SCRGB_FOURCC,
        SurfaceColor::PassThrough,
        PassThroughColor::Wine,
    );
    let refused = interpret_pass_through(XR30, SurfaceColor::PassThrough, PassThroughColor::Refuse);
    let named = interpret_pass_through(XR30, SurfaceColor::SrgbNonlinear, PassThroughColor::Wine);

    assert_eq!(hdr10, SurfaceColor::Hdr10St2084);
    assert_eq!(eight_bit, SurfaceColor::SrgbNonlinear);
    assert_eq!(half_float, SurfaceColor::ExtendedSrgbLinear);
    assert_eq!(refused, SurfaceColor::PassThrough);
    assert_eq!(named, SurfaceColor::SrgbNonlinear);
}
