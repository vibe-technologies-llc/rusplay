use rusplay_core::SamplePicture;

use super::{
    measure::{Content, Scene},
    *,
};

const PAGES: usize = 4;
const FRAMES_PER_PAGE: usize = 4;

fn open_with_palette(depth: BitDepth, palette: Option<&str>) -> Option<Box<dyn VideoEncoder>> {
    let config = with_vaapi(video(Codec::Av1, yuv420(depth), RESOLUTION), |vaapi| {
        vaapi.rate_control = RateControl::ConstantQuality { qp: 20 };
        vaapi.params = palette
            .map(|value| ("palette".to_owned(), value.to_owned()))
            .into_iter()
            .collect();
    });

    if let Err(error @ EncodeError::DriverParameterUnsupported { .. }) = open(&config) {
        hardware::unsupported(&error);
        return None;
    }

    try_open(&config)
}

fn encoded_text(
    encoder: &mut dyn VideoEncoder,
    frames: &[Frame],
) -> (Vec<EncodedFrame>, Vec<SamplePicture>) {
    frames
        .iter()
        .map(|frame| {
            assert!(encoder.capture_reconstruction());

            let packet = encoder.encode(frame).unwrap().unwrap();

            (packet, encoder.take_reconstruction().unwrap().unwrap())
        })
        .unzip()
}

fn stream_bytes(packets: &[EncodedFrame]) -> usize {
    packets.iter().map(|packet| packet.data.len()).sum()
}

fn assert_decodes_to(
    name: &str,
    decoder: &mut dyn VideoDecoder,
    packets: &[EncodedFrame],
    reconstructions: &[SamplePicture],
) {
    for (index, (packet, reconstruction)) in packets.iter().zip(reconstructions).enumerate() {
        let output = decoder.decode(packet).unwrap().unwrap();
        let DecodedBuffer::Cpu(cpu) = &output.buffer else {
            panic!("{name} kept its output on the GPU");
        };

        for (number, (decoded, expected)) in cpu.planes().zip(reconstruction.planes()).enumerate() {
            let sample = usize::from(decoded.bytes_per_sample);
            let samples: Vec<u16> = decoded
                .data
                .chunks(decoded.stride)
                .take(decoded.height as usize)
                .flat_map(|row| row[..decoded.width as usize * sample].chunks_exact(sample))
                .map(|bytes| match *bytes {
                    [low, high] => u16::from_le_bytes([low, high]),
                    _ => u16::from(bytes[0]),
                })
                .collect();

            assert!(
                samples == expected.samples(),
                "{name} frame {index} plane {number} differs from the reconstruction"
            );
        }
    }
}

#[test]
fn text_takes_fewer_bits_with_the_palette_and_decodes_to_the_reconstruction() {
    if !device_present() {
        return;
    }

    let scene = Scene::new(Content::Text, RESOLUTION);

    for depth in [BitDepth::Eight, BitDepth::Ten] {
        let Some(mut with) = open_with_palette(depth, Some("on")) else {
            continue;
        };
        let mut without = open_with_palette(depth, Some("off")).unwrap();
        let mut default = open_with_palette(depth, None).unwrap();
        let frames: Vec<Frame> = (0..PAGES * FRAMES_PER_PAGE)
            .map(|index| scene.frame(index, depth))
            .collect();

        let (packets, reconstructions) = encoded_text(with.as_mut(), &frames);
        let (plain, _) = encoded_text(without.as_mut(), &frames);
        let (chosen, _) = encoded_text(default.as_mut(), &frames);
        let mut rav1d = Rav1dDecoder::new(&SoftwareDecoderConfig::default()).unwrap();
        let mut vaapi = VaapiDecoder::new(
            Codec::Av1,
            &VaapiDecoderConfig {
                copy_output: true,
                ..VaapiDecoderConfig::default()
            },
        )
        .unwrap();

        assert_eq!(stream_bytes(&chosen), stream_bytes(&packets));
        assert!(
            stream_bytes(&packets) * 10 < stream_bytes(&plain) * 9,
            "{depth:?}: {} bytes with the palette, {} without",
            stream_bytes(&packets),
            stream_bytes(&plain)
        );

        assert_decodes_to("rav1d", &mut rav1d, &packets, &reconstructions);
        assert_decodes_to("vaapi", &mut vaapi, &packets, &reconstructions);
    }
}
