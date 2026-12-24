use swash::{
    FontRef,
    scale::{
        Render, ScaleContext, Source,
        image::{Content as GlyphContent, Image as Glyph},
    },
    zeno::Format,
};

use super::*;

const MONO: &[u8] =
    include_bytes!("../../../../../rusplay-client/assets/fonts/JetBrainsMono-Medium.ttf");
const SANS: &[u8] = include_bytes!("../../../../../rusplay-client/assets/fonts/Inter-SemiBold.ttf");
const LISTING: &str = include_str!("../../../pipeline.rs");
const FLIP_FRAMES: u32 = 45;
const SCROLL_STEP: u32 = 13;
const PAN_STEP: (u32, u32) = (9, 5);
const SPAN_LINES: u32 = 3;
const FULL_HEIGHT_LINES: u32 = 72;
const KEYWORDS: [&str; 24] = [
    "as", "const", "crate", "else", "enum", "false", "fn", "for", "if", "impl", "in", "let",
    "match", "mod", "move", "mut", "pub", "return", "self", "static", "struct", "true", "use",
    "while",
];
const ACCENTS: [Color; 6] = [
    [220, 38, 38],
    [37, 99, 235],
    [22, 163, 74],
    [217, 70, 239],
    [234, 88, 12],
    [8, 145, 178],
];

type Color = [u8; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Motion {
    Static,
    Flip,
    Scroll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Content {
    Text,
    SubpixelText,
    Ui,
    Game,
}

#[derive(Clone, Copy)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

struct Theme {
    background: Color,
    plain: Color,
    keyword: Color,
    name: Color,
    string: Color,
    number: Color,
    punctuation: Color,
}

const DARK: Theme = Theme {
    background: [30, 30, 46],
    plain: [205, 214, 244],
    keyword: [203, 100, 247],
    name: [249, 200, 100],
    string: [130, 220, 120],
    number: [250, 140, 90],
    punctuation: [100, 170, 235],
};
const LIGHT: Theme = Theme {
    background: [255, 255, 255],
    plain: [36, 41, 46],
    keyword: [215, 0, 40],
    name: [111, 40, 200],
    string: [10, 110, 60],
    number: [0, 70, 210],
    punctuation: [190, 80, 0],
};

struct Canvas {
    width: u32,
    height: u32,
    texels: Vec<[u8; 4]>,
}

fn index(value: u32) -> usize {
    usize::try_from(value).unwrap()
}

fn hash(x: u32, y: u32, seed: u32) -> u32 {
    let mut state = x
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(y.wrapping_mul(0x85EB_CA77))
        .wrapping_add(seed.wrapping_mul(0xC2B2_AE3D));

    state ^= state >> 15;
    state = state.wrapping_mul(0x2C1B_3C6D);
    state ^ (state >> 12)
}

fn octave(x: u32, y: u32, cell: u32, seed: u32) -> u32 {
    let corner = |across: u32, down: u32| hash(x / cell + across, y / cell + down, seed) & 0xff;
    let (across, down) = (x % cell, y % cell);

    let top = corner(0, 0) * (cell - across) + corner(1, 0) * across;
    let bottom = corner(0, 1) * (cell - across) + corner(1, 1) * across;

    (top * (cell - down) + bottom * down) / (cell * cell)
}

fn byte(value: u32) -> u8 {
    u8::try_from(value).unwrap_or(u8::MAX)
}

fn terrain(x: u32, y: u32) -> Color {
    let shape = octave(x, y, 160, 0) * 3 + octave(x, y, 40, 10) * 3 + octave(x, y, 12, 20) * 2;
    let detail = octave(x, y, 4, 30) + octave(x, y, 2, 31);

    [1, 2, 3].map(|channel| {
        let tint = octave(x, y, 220, channel) * 2 + octave(x, y, 24, 40 + channel);
        byte((shape + detail + tint) / 13 + 10)
    })
}

impl Canvas {
    fn new(width: u32, height: u32, color: impl Fn(u32, u32) -> Color) -> Self {
        let texels = (0..height)
            .flat_map(|y| {
                let color = &color;
                (0..width).map(move |x| {
                    let [red, green, blue] = color(x, y);
                    [red, green, blue, 255]
                })
            })
            .collect();

        Self {
            width,
            height,
            texels,
        }
    }

    fn mix(&mut self, x: u32, y: u32, color: Color, coverage: [u8; 3]) {
        if x >= self.width || y >= self.height {
            return;
        }

        let texel = &mut self.texels[index(y) * index(self.width) + index(x)];

        for ((channel, value), coverage) in texel.iter_mut().zip(color).zip(coverage) {
            let blended = u32::from(*channel) * (255 - u32::from(coverage))
                + u32::from(value) * u32::from(coverage);

            *channel = byte((blended + 127) / 255);
        }
    }

    fn fill(&mut self, rect: Rect, color: Color) {
        for y in rect.y..rect.y + rect.height {
            for x in rect.x..rect.x + rect.width {
                self.mix(x, y, color, [255; 3]);
            }
        }
    }

    fn outline(&mut self, rect: Rect, thickness: u32, color: Color) {
        let Rect {
            x,
            y,
            width,
            height,
        } = rect;

        let row = |y| Rect {
            x,
            y,
            width,
            height: thickness,
        };
        let column = |x| Rect {
            x,
            y,
            width: thickness,
            height,
        };

        for edge in [
            row(y),
            row(y + height - thickness),
            column(x),
            column(x + width - thickness),
        ] {
            self.fill(edge, color);
        }
    }
}

struct Typesetter {
    advances: Vec<u32>,
    glyphs: Vec<Option<Glyph>>,
}

impl Typesetter {
    fn new(data: &'static [u8], size: u32) -> Self {
        Self::with_format(data, size, Format::Alpha)
    }

    fn with_format(data: &'static [u8], size: u32, format: Format) -> Self {
        let font = FontRef::from_index(data, 0).unwrap();
        let size = f32::from(u16::try_from(size).unwrap());

        let metrics = font.glyph_metrics(&[]).scale(size);
        let mut context = ScaleContext::new();

        let mut scaler = context.builder(font).size(size).hint(true).build();

        let ids: Vec<u16> = (0_u8..128)
            .map(|code| font.charmap().map(char::from(code)))
            .collect();
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let advances = ids
            .iter()
            .map(|&id| metrics.advance_width(id).round() as u32)
            .collect();
        let glyphs = ids
            .iter()
            .map(|&id| {
                Render::new(&[Source::Outline])
                    .format(format)
                    .render(&mut scaler, id)
            })
            .collect();

        Self { advances, glyphs }
    }

    fn write(
        &self,
        canvas: &mut Canvas,
        (left, baseline): (u32, u32),
        color: Color,
        text: &str,
    ) -> u32 {
        let mut pen = left;

        for code in text.bytes().filter(u8::is_ascii) {
            if let Some(glyph) = &self.glyphs[usize::from(code)] {
                let samples = if glyph.content == GlyphContent::SubpixelMask {
                    4
                } else {
                    1
                };
                let rows = glyph
                    .data
                    .chunks_exact(index(glyph.placement.width.max(1)) * samples);

                for (row, line) in (0_u32..).zip(rows) {
                    for (column, texel) in (0_u32..).zip(line.chunks_exact(samples)) {
                        let coverage = [0, 1, 2].map(|channel| texel[channel.min(samples - 1)]);
                        let x = (pen + column).checked_add_signed(glyph.placement.left);
                        let y = (baseline + row).checked_add_signed(-glyph.placement.top);

                        if let (Some(x), Some(y)) = (x, y) {
                            canvas.mix(x, y, color, coverage);
                        }
                    }
                }
            }

            pen += self.advances[usize::from(code)];
        }

        pen
    }
}

fn token_length(line: &str) -> usize {
    let first = line.as_bytes()[0];

    if first == b'"' {
        return line[1..].find('"').map_or(line.len(), |end| end + 2);
    }

    let word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';

    if word(&first) {
        line.bytes().take_while(word).count()
    } else {
        line.chars().next().map_or(1, char::len_utf8)
    }
}

fn token_color(token: &str, theme: &Theme) -> Color {
    let first = token.as_bytes()[0];

    if first == b'"' {
        theme.string
    } else if first.is_ascii_digit() {
        theme.number
    } else if KEYWORDS.contains(&token) {
        theme.keyword
    } else if first.is_ascii_uppercase() {
        theme.name
    } else if first.is_ascii_punctuation() && first != b'_' {
        theme.punctuation
    } else {
        theme.plain
    }
}

struct Scale {
    line: u32,
    font: u32,
}

impl Scale {
    fn of(resolution: Resolution) -> Self {
        let line = resolution.height / FULL_HEIGHT_LINES;

        Self {
            line,
            font: line * 3 / 4,
        }
    }
}

fn code_pane(
    canvas: &mut Canvas,
    pane: Rect,
    theme: &Theme,
    first_line: usize,
    (scale, format): (&Scale, Format),
) {
    let mono = Typesetter::with_format(MONO, scale.font, format);

    canvas.fill(pane, theme.background);

    for (row, line) in (0..pane.height / scale.line).zip(LISTING.lines().skip(first_line)) {
        let baseline = pane.y + row * scale.line + scale.font;
        let number = format!("{:>5}  ", row + 1);

        let mut pen = mono.write(canvas, (pane.x, baseline), theme.number, &number);
        let mut rest = line;

        while !rest.is_empty() && pen + scale.line * 4 < pane.x + pane.width {
            let (token, tail) = rest.split_at(token_length(rest));

            pen = mono.write(canvas, (pen, baseline), token_color(token, theme), token);
            rest = tail;
        }
    }
}

fn text_canvas(width: u32, height: u32, scale: &Scale, format: Format) -> Canvas {
    let mut canvas = Canvas::new(width, height, |_, _| DARK.background);
    let half = width / 2;
    let pane = |x| Rect {
        x,
        y: 0,
        width: half,
        height,
    };

    code_pane(&mut canvas, pane(0), &DARK, 0, (scale, format));
    code_pane(&mut canvas, pane(half), &LIGHT, 400, (scale, format));
    canvas
}

fn card(canvas: &mut Canvas, rect: Rect, number: u32, scale: &Scale) {
    let sans = Typesetter::new(SANS, scale.font);
    let small = Typesetter::new(SANS, scale.font * 4 / 5);
    let accent = |offset: u32| ACCENTS[index((number + offset) % 6)];
    let dark = number.is_multiple_of(3);
    let (background, ink) = if dark {
        ([24, 26, 33], [230, 232, 240])
    } else {
        ([250, 250, 252], [30, 32, 40])
    };
    let line = scale.line;
    let left = rect.x + line;

    canvas.fill(rect, background);
    canvas.outline(rect, 1, accent(1));
    canvas.fill(
        Rect {
            height: line * 2,
            ..rect
        },
        accent(0),
    );
    sans.write(
        canvas,
        (left, rect.y + line * 3 / 2),
        [255, 255, 255],
        "Session settings and devices",
    );

    for row in 0..4 {
        let baseline = rect.y + line * (4 + row);
        let pen = sans.write(canvas, (left, baseline), ink, "Audio output  ");

        small.write(
            canvas,
            (pen, baseline),
            accent(row + 1),
            "Speakers changed, open the details of device",
        );
    }

    for button in 0..3 {
        let body = Rect {
            x: left + button * line * 6,
            y: rect.y + line * 8,
            width: line * 5,
            height: line * 3 / 2,
        };

        canvas.fill(body, accent(button + 2));
        small.write(
            canvas,
            (body.x + line / 2, body.y + line),
            if button == 1 { accent(5) } else { [255; 3] },
            "Reconnect",
        );
    }

    let chart = Rect {
        x: left,
        y: rect.y + line * 10,
        width: rect.width - 2 * line,
        height: line * 3,
    };

    for x in 0..chart.width {
        for series in 0..3 {
            let height =
                octave(x, series * 97, line * 2, number + series) * (chart.height - 2) / 255;

            canvas.fill(
                Rect {
                    x: chart.x + x,
                    y: chart.y + height,
                    width: 1,
                    height: 2,
                },
                accent(series),
            );
        }
    }
}

fn ui_canvas(width: u32, height: u32, scale: &Scale) -> Canvas {
    let mut canvas = Canvas::new(width, height, |x, y| {
        [
            byte(200 + x * 40 / width),
            byte(210 + y * 30 / height),
            byte(235 - x * 30 / width),
        ]
    });
    let (card_width, card_height) = (scale.line * 21, scale.line * 14);
    let columns = width / (card_width + scale.line);
    let rows = height / (card_height + scale.line);

    for row in 0..rows {
        for column in 0..columns {
            let rect = Rect {
                x: scale.line + column * (card_width + scale.line),
                y: scale.line + row * (card_height + scale.line),
                width: card_width,
                height: card_height,
            };

            card(&mut canvas, rect, row * columns + column, scale);
        }
    }

    canvas
}

fn game_canvas(width: u32, height: u32, scale: &Scale) -> Canvas {
    let mut canvas = Canvas::new(width, height, terrain);
    let sans = Typesetter::new(SANS, scale.font * 3 / 2);
    let sprite = scale.line * 5;

    for number in 0..width * height / 40_000 {
        let spark = Rect {
            x: hash(number, 0, 90) % (width - 8),
            y: hash(number, 1, 90) % (height - 8),
            width: 2 + hash(number, 2, 90) % 6,
            height: 2 + hash(number, 3, 90) % 6,
        };

        canvas.fill(spark, ACCENTS[index(hash(number, 4, 90) % 6)]);
    }

    for (row, color) in (0_u32..).zip([[255, 60, 60], [80, 230, 90], [70, 160, 255]]) {
        sans.write(
            &mut canvas,
            (scale.line, scale.line * 2 * (row + 1)),
            color,
            "HEALTH 087  AMMO 24/120",
        );
        canvas.fill(
            Rect {
                x: sprite * (row * 2 + 8),
                y: sprite,
                width: sprite / 2,
                height: sprite / 2,
            },
            color,
        );
    }

    canvas
}

fn triangle(distance: u32, span: u32) -> u32 {
    let position = distance % (2 * span);
    position.min(2 * span - position)
}

struct Copied {
    from: Rect,
    to: (u32, u32),
}

pub(super) struct Scene {
    content: Content,
    motion: Motion,
    resolution: Resolution,
    span: u32,
    line: u32,
    canvas: wgpu::Texture,
    pub(super) picture: wgpu::Texture,
}

fn rgba_texture(gpu: &Gpu, width: u32, height: u32) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rusplay-measured-scene"),
        size: extent(width, height),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

const fn extent(width: u32, height: u32) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

impl Scene {
    pub(super) fn new(gpu: &Gpu, content: Content, motion: Motion, resolution: Resolution) -> Self {
        let scale = Scale::of(resolution);
        let span = resolution.height / SPAN_LINES;
        let (width, height) = (resolution.width + span, resolution.height + span);

        let canvas = match content {
            Content::Text => text_canvas(resolution.width, height, &scale, Format::Alpha),

            Content::SubpixelText => {
                text_canvas(resolution.width, height, &scale, Format::Subpixel)
            }

            Content::Ui => ui_canvas(resolution.width, height, &scale),
            Content::Game => game_canvas(width, height, &scale),
        };
        let texture = rgba_texture(gpu, canvas.width, canvas.height);
        let bytes: Vec<u8> = canvas.texels.iter().flatten().copied().collect();

        gpu.queue.write_texture(
            texture.as_image_copy(),
            &bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(canvas.width * 4),
                rows_per_image: None,
            },
            extent(canvas.width, canvas.height),
        );

        Self {
            content,
            motion,
            resolution,
            span,
            line: scale.line,
            canvas: texture,
            picture: rgba_texture(gpu, resolution.width, resolution.height),
        }
    }

    pub(super) fn name(&self) -> String {
        format!("{:?} {:?}", self.content, self.motion)
    }

    fn copies(&self, frame: u32) -> Vec<Copied> {
        let whole = |x, y| Copied {
            from: Rect {
                x,
                y,
                width: self.resolution.width,
                height: self.resolution.height,
            },
            to: (0, 0),
        };
        let fixed = |rect: Rect| Copied {
            from: rect,
            to: (rect.x, rect.y),
        };
        let pinned_strip = Rect {
            x: 0,
            y: 0,
            width: self.resolution.width,
            height: self.line * 2,
        };

        match (self.motion, self.content) {
            (Motion::Static, _) => vec![whole(0, 0)],

            (Motion::Flip, _) => {
                let page = frame / FLIP_FRAMES % 2;
                vec![whole(0, page * self.span)]
            }

            (Motion::Scroll, Content::Text | Content::SubpixelText | Content::Ui) => vec![
                whole(0, triangle(frame * SCROLL_STEP, self.span)),
                fixed(pinned_strip),
            ],

            (Motion::Scroll, Content::Game) => {
                let sprite = self.line * 5;
                let hud = Rect {
                    width: self.line * 16,
                    height: self.line * 7,
                    ..pinned_strip
                };
                let sprites = (0..3).map(|number| Copied {
                    from: Rect {
                        x: sprite * (number * 2 + 8),
                        y: sprite,
                        width: sprite,
                        height: sprite,
                    },
                    to: (
                        triangle(
                            frame * (7 + 4 * number) + number * 300,
                            self.resolution.width - sprite,
                        ),
                        triangle(
                            frame * (11 - 3 * number) + number * 200,
                            self.resolution.height - sprite,
                        ),
                    ),
                });

                std::iter::once(whole(
                    triangle(frame * PAN_STEP.0, self.span),
                    triangle(frame * PAN_STEP.1, self.span),
                ))
                .chain(sprites)
                .chain([fixed(hud)])
                .collect()
            }
        }
    }

    pub(super) fn compose(&self, encoder: &mut wgpu::CommandEncoder, frame: u32) {
        for Copied { from, to } in self.copies(frame) {
            let origin = |(x, y)| wgpu::Origin3d { x, y, z: 0 };

            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    origin: origin((from.x, from.y)),
                    ..self.canvas.as_image_copy()
                },
                wgpu::TexelCopyTextureInfo {
                    origin: origin(to),
                    ..self.picture.as_image_copy()
                },
                extent(from.width, from.height),
            );
        }
    }
}
