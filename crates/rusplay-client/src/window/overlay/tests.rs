use rusplay_core::ColorPrimaries;
use rusplay_scale::ColorVolume;

use super::*;
use crate::{
    Gpu, testing,
    window::{
        compose::{Composer, Layers},
        output::{DisplayEncoding, Signal},
    },
};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 48;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const GREY: u8 = 64;
const PLATE: u8 = 24;

fn target() -> Resolution {
    Resolution::new(WIDTH, HEIGHT)
}

fn linear_encoding() -> DisplayEncoding {
    DisplayEncoding {
        target: ColorVolume::srgb_display(),
        primaries: ColorPrimaries::Bt709,
        signal: Signal::Linear,
        dither: None,
    }
}

fn composed(gpu: &Gpu, text: Option<&OverlayText>) -> (Vec<u8>, Option<Plate>) {
    let picture = testing::upload(gpu, WIDTH, HEIGHT, &vec![[0.25, 0.25, 0.25, 1.0]; 64 * 48])
        .create_view(&wgpu::TextureViewDescriptor::default());
    let output = testing::texture(
        gpu,
        WIDTH,
        HEIGHT,
        FORMAT,
        wgpu::TextureUsages::RENDER_ATTACHMENT,
    );
    let output_view = output.create_view(&wgpu::TextureViewDescriptor::default());
    let mut composer = Composer::new(&gpu.device, &gpu.queue, &linear_encoding());
    let mut layer = OverlayLayer::default();

    let overlay = layer.prepare(&gpu.device, &gpu.queue, text, target());

    testing::submit(gpu, |encoder| {
        composer.encode(
            &gpu.device,
            &gpu.queue,
            encoder,
            &picture,
            Layers {
                overlay: overlay.as_ref().map(|(view, placement)| (view, *placement)),
                ..Layers::default()
            },
            &output_view,
            FORMAT,
        );
    });

    (
        testing::read_bytes(gpu, &output),
        overlay.map(|(_, placement)| placement),
    )
}

fn red(bytes: &[u8], x: u32, y: u32) -> u8 {
    bytes[((y * WIDTH + x) * 4) as usize]
}

fn near(found: u8, expected: u8) -> bool {
    found.abs_diff(expected) <= 1
}

#[test]
fn the_overlay_uses_the_mono_face_with_its_padding_and_line_height() {
    let size = 15;
    let style = style_for(size);

    let mask = rasterize(&OverlayText::new(["FPS 60", "Lost 0.0 /s"]), size).unwrap();
    let direct = typeset(&["FPS 60", "Lost 0.0 /s"], style).unwrap();

    assert_eq!(style.face, Face::Mono);
    assert_eq!(style.line_height, 21);
    assert_eq!(style.padding, [10, 8]);
    assert_eq!(mask, direct);
    assert_eq!(mask.height, 2 * 21 + 2 * 8);
}

#[test]
fn text_is_bounded_and_blank_text_has_no_mask() {
    let long = OverlayText::new(vec![
        "A".repeat(MAX_OVERLAY_COLUMNS + 10);
        MAX_OVERLAY_LINES + 4
    ]);

    assert_eq!(long.lines().len(), MAX_OVERLAY_LINES);
    assert!(
        long.lines()
            .iter()
            .all(|line| line.len() == MAX_OVERLAY_COLUMNS)
    );
    assert!(rasterize(&OverlayText::new(Vec::<String>::new()), 15).is_none());
    assert!(rasterize(&OverlayText::new([""]), 15).is_none());
}

#[test]
fn the_text_size_follows_the_target_height_with_a_floor() {
    assert_eq!(size_for(Resolution::new(640, 360)), MIN_TEXT_SIZE);
    assert_eq!(size_for(Resolution::new(1920, 1080)), 15);
    assert_eq!(size_for(Resolution::new(3840, 2160)), 30);
    assert_eq!(margin_for(15), 12);
    assert_eq!(radius_for(15), 6);
}

#[test]
fn the_overlay_is_drawn_on_a_rounded_plate_inside_its_rectangle_only() {
    let Some(gpu) = testing::gpu() else {
        return;
    };
    let text = OverlayText::new(["I"]);

    let (bytes, plate) = composed(&gpu, Some(&text));

    let plate = plate.unwrap();
    let [left, top] = plate.area.origin.map(|value| u32::try_from(value).unwrap());
    let [width, height] = plate.area.size;

    let brightest = (top..top + height)
        .flat_map(|y| (left..left + width).map(move |x| (x, y)))
        .map(|(x, y)| red(&bytes, x, y))
        .max()
        .unwrap();

    assert_eq!(plate.area.origin, [9, 9]);
    assert_eq!(plate.radius, 5);
    assert!(brightest > 200, "{brightest}");
    assert!(near(red(&bytes, left + 1, top + height / 2), PLATE));
    assert!(near(red(&bytes, left, top), GREY));
    assert!(near(red(&bytes, left + width - 1, top + height - 1), GREY));

    for (x, y) in [
        (left - 1, top + 6),
        (left + width, top + 6),
        (left + 6, top - 1),
        (left + 6, top + height),
        (63, 47),
    ] {
        assert!(near(red(&bytes, x, y), GREY), "({x}, {y})");
    }
}

#[test]
fn nothing_is_drawn_without_an_overlay() {
    let Some(gpu) = testing::gpu() else {
        return;
    };

    let (bytes, placement) = composed(&gpu, None);

    assert!(placement.is_none());
    assert!(
        bytes
            .chunks(4)
            .all(|texel| near(texel[0], GREY) && near(texel[1], GREY))
    );
}

#[test]
fn blank_text_draws_nothing() {
    let Some(gpu) = testing::gpu() else {
        return;
    };
    let text = OverlayText::new([""]);

    let (bytes, placement) = composed(&gpu, Some(&text));

    assert!(placement.is_none());
    assert!(bytes.chunks(4).all(|texel| near(texel[0], GREY)));
}
