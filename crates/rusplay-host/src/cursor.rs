use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use rusplay_capture::{CursorBitmap, CursorUpdate, Received, Signal, Subscriber};
use rusplay_core::Resolution;
use rusplay_net::{FecScheme, Packetizer, Transport};
use rusplay_protocol::{CursorImage, CursorMessage, DisplaySelection, StreamKind};

use crate::{
    CaptureFeed, HostError,
    cover::{Cover, CursorSpace},
    datagrams,
    displays::Layout,
    shared::Shared,
};

const POLL: Duration = Duration::from_millis(20);

pub(crate) struct CursorLinks {
    pub shared: Arc<Shared>,
    pub feed: Arc<CaptureFeed>,
    pub transport: Arc<Transport>,
}

pub(crate) fn run(image_repeat: Option<Duration>, links: &CursorLinks) -> Result<(), HostError> {
    let mut states = links.feed.take_cursor_state();

    states.resize(links.feed.cursor_subscribers().len(), None);

    let result = serve(image_repeat, &mut states, links);

    links.feed.keep_cursor_state(states);
    links.shared.stop();

    result
}

struct CursorSources<'a> {
    subscribers: &'a [Option<Subscriber<CursorUpdate>>],
    signal: Option<&'a Signal>,
}

impl CursorSources<'_> {
    fn receive(&self, timeout: Duration, updates: &mut Vec<(usize, CursorUpdate)>) -> bool {
        let Some(signal) = self.signal else {
            let Some((index, subscriber)) = self
                .subscribers
                .iter()
                .enumerate()
                .find_map(|(index, subscriber)| subscriber.as_ref().map(|found| (index, found)))
            else {
                return true;
            };

            return match subscriber.recv_timeout(timeout) {
                Received::Value(update) => {
                    updates.push((index, update));
                    false
                }

                Received::Empty => false,
                Received::Closed => true,
            };
        };

        signal.wait(timeout);

        let mut open = false;

        for (index, subscriber) in self.subscribers.iter().enumerate() {
            let Some(subscriber) = subscriber else {
                continue;
            };

            match subscriber.try_recv() {
                Received::Value(update) => {
                    updates.push((index, update));
                    open = true;
                }

                Received::Empty => open = true,
                Received::Closed => {}
            }
        }

        !open
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shown {
    display: usize,
    space: CursorSpace,
}

fn shown_cursor(
    selection: DisplaySelection,
    states: &[Option<CursorUpdate>],
    layout: Option<&Layout>,
    recent: Option<usize>,
    picture: Resolution,
    cover: impl Fn(usize) -> Option<Cover>,
) -> Option<Shown> {
    match selection {
        DisplaySelection::One(index) => {
            let display = usize::from(index);

            states.get(display)?.as_ref()?;
            Some(Shown {
                display,
                space: CursorSpace::on_canvas(
                    (0, 0),
                    picture,
                    cover(display).filter(|cover| cover.frame == picture),
                ),
            })
        }

        DisplaySelection::All => {
            let visible = |display: usize| {
                states
                    .get(display)
                    .and_then(Option::as_ref)
                    .is_some_and(|state| state.visible)
            };
            let display = recent
                .filter(|display| visible(*display))
                .or_else(|| (0..states.len()).find(|display| visible(*display)))
                .or_else(|| (0..states.len()).find(|display| states[*display].is_some()))?;
            let origin = layout
                .and_then(|layout| layout.origins.get(display))
                .copied()
                .unwrap_or_default();

            Some(Shown {
                display,
                space: CursorSpace::on_canvas(origin, picture, cover(display)),
            })
        }
    }
}

fn cursor_to_show(
    links: &CursorLinks,
    selection: DisplaySelection,
    states: &[Option<CursorUpdate>],
    recent: Option<usize>,
) -> Option<Shown> {
    let feed = &links.feed;
    let picture = feed.capture_size().filter(|_| links.shared.streaming())?;

    shown_cursor(
        selection,
        states,
        feed.layout().as_ref(),
        recent,
        picture,
        |display| feed.cover(display),
    )
}

const fn concerns(selection: DisplaySelection, display: usize) -> bool {
    match selection {
        DisplaySelection::One(index) => index as usize == display,
        DisplaySelection::All => true,
    }
}

fn serve(
    image_repeat: Option<Duration>,
    states: &mut [Option<CursorUpdate>],
    links: &CursorLinks,
) -> Result<(), HostError> {
    let mut packetizer = Packetizer::new(
        StreamKind::Cursor,
        links
            .transport
            .max_datagram_len(&links.shared.client.address()),
        FecScheme::None,
    )?;
    let sources = CursorSources {
        subscribers: links.feed.cursor_subscribers(),
        signal: links.feed.cursor_signal(),
    };
    let displays = links.feed.displays();
    let mut number = 0u32;
    let mut changed = states.iter().any(Option::is_some);
    let mut image_pending = true;
    let mut image_sent_at: Option<Instant> = None;
    let mut epoch = links.shared.client.epoch();
    let mut selection = displays.selection();
    let mut shown_sent: Option<Shown> = None;
    let mut recent = None;
    let mut updates = Vec::new();
    let counters = &links.shared.counters;

    while !links.shared.stopped() {
        let current_epoch = links.shared.client.epoch();

        if current_epoch != epoch {
            epoch = current_epoch;
            changed = true;
            image_pending = true;
            image_sent_at = None;
            shown_sent = None;
        }

        let current_selection = displays.selection();

        if current_selection != selection {
            selection = current_selection;
            changed = true;
            image_pending = true;
        }

        if sources.receive(POLL, &mut updates) {
            thread::sleep(POLL);
        }

        for (display, update) in updates.drain(..) {
            let state = &mut states[display];

            if concerns(selection, display) {
                image_pending |= update.bitmap.is_some();
                changed = true;
            }

            if update.visible {
                recent = Some(display);
            }

            *state = Some(match state.take() {
                Some(previous) => update.absorb(previous),
                None => update,
            });
        }

        let Some(shown) = cursor_to_show(links, selection, states, recent) else {
            continue;
        };
        let Some(current) = states[shown.display].as_ref() else {
            continue;
        };

        if shown_sent.is_some_and(|sent| sent.display != shown.display) {
            image_pending = true;
        }

        changed |= shown_sent != Some(shown);

        let now = Instant::now();
        let repeat_due = image_repeat
            .zip(image_sent_at)
            .is_some_and(|(interval, sent)| now.saturating_duration_since(sent) >= interval);

        if !changed && !repeat_due {
            continue;
        }

        let with_image = (image_pending || repeat_due) && current.bitmap.is_some();
        let message = message_for(current, shown.space, with_image)?;
        let mut encoded = Vec::with_capacity(message.encoded_len());

        message.encode(&mut encoded)?;

        let datagrams = packetizer.packetize(number, false, &encoded)?;

        datagrams::send_all(&links.transport, links.shared.client.address(), &datagrams)?;

        number = number.wrapping_add(1);
        changed = false;
        shown_sent = Some(shown);
        counters.cursor_messages_sent.increment();

        if with_image {
            image_pending = false;
            image_sent_at = Some(now);
            counters.cursor_images_sent.increment();
        }
    }

    Ok(())
}

fn message_for(
    update: &CursorUpdate,
    space: CursorSpace,
    with_image: bool,
) -> Result<CursorMessage, HostError> {
    let image = update
        .bitmap
        .as_ref()
        .filter(|_| with_image)
        .map(image_for)
        .transpose()?;

    Ok(CursorMessage {
        x: update.x.saturating_add(space.offset.0),
        y: update.y.saturating_add(space.offset.1),
        space: space.size,
        visible: update.visible,
        image,
    })
}

fn image_for(bitmap: &CursorBitmap) -> Result<CursorImage, HostError> {
    let too_large = || HostError::CursorImageTooLarge {
        width: bitmap.width,
        height: bitmap.height,
    };
    let hotspot = |value: i32| u16::try_from(value.max(0)).map_err(|_| too_large());

    Ok(CursorImage {
        width: u16::try_from(bitmap.width).map_err(|_| too_large())?,
        height: u16::try_from(bitmap.height).map_err(|_| too_large())?,
        hotspot_x: hotspot(bitmap.hotspot_x)?,
        hotspot_y: hotspot(bitmap.hotspot_y)?,
        rgba: bitmap.rgba.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPACE: Resolution = Resolution::new(3840, 2160);

    fn bitmap(width: u32, hotspot_x: i32) -> CursorBitmap {
        CursorBitmap {
            width,
            height: 1,
            hotspot_x,
            hotspot_y: 0,
            rgba: vec![7; width as usize * 4],
        }
    }

    fn update(bitmap: Option<CursorBitmap>) -> CursorUpdate {
        CursorUpdate {
            x: 3,
            y: -4,
            visible: true,
            bitmap,
        }
    }

    #[test]
    fn a_position_message_leaves_the_image_out() {
        let message = message_for(
            &update(Some(bitmap(2, 1))),
            CursorSpace::of_picture(SPACE),
            false,
        )
        .unwrap();

        assert_eq!((message.x, message.y, message.visible), (3, -4, true));
        assert_eq!(message.space, SPACE);
        assert_eq!(message.image, None);
    }

    #[test]
    fn an_image_message_carries_the_bitmap() {
        let message = message_for(
            &update(Some(bitmap(2, 1))),
            CursorSpace::of_picture(SPACE),
            true,
        )
        .unwrap();

        assert_eq!(
            message.image,
            Some(CursorImage {
                width: 2,
                height: 1,
                hotspot_x: 1,
                hotspot_y: 0,
                rgba: vec![7; 8],
            })
        );
    }

    #[test]
    fn a_negative_hotspot_clamps_to_the_corner() {
        let image = image_for(&bitmap(1, -5)).unwrap();

        assert_eq!(image.hotspot_x, 0);
    }

    #[test]
    fn a_bitmap_wider_than_the_wire_format_is_refused() {
        let oversized = bitmap(70_000, 0);

        assert!(matches!(
            image_for(&oversized),
            Err(HostError::CursorImageTooLarge { width: 70_000, .. })
        ));
    }

    fn layout() -> Layout {
        Layout {
            canvas: Resolution::new(4480, 1440),
            origins: vec![(0, 0), (2560, 180)],
        }
    }

    const fn uncovered(_display: usize) -> Option<Cover> {
        None
    }

    fn hidden(mut update: CursorUpdate) -> CursorUpdate {
        update.visible = false;
        update
    }

    #[test]
    fn one_display_shows_its_own_cursor_without_an_offset() {
        let states = [Some(update(None)), Some(hidden(update(None)))];

        let first = shown_cursor(
            DisplaySelection::One(0),
            &states,
            Some(&layout()),
            Some(1),
            SPACE,
            uncovered,
        );
        let missing = shown_cursor(
            DisplaySelection::One(1),
            &[Some(update(None)), None],
            None,
            None,
            SPACE,
            uncovered,
        );

        assert_eq!(
            first,
            Some(Shown {
                display: 0,
                space: CursorSpace::of_picture(SPACE),
            })
        );
        assert_eq!(missing, None);
    }

    #[test]
    fn all_displays_show_the_visible_cursor_moved_to_its_place_on_the_canvas() {
        let states = [Some(hidden(update(None))), Some(update(None))];

        let shown = shown_cursor(
            DisplaySelection::All,
            &states,
            Some(&layout()),
            Some(0),
            layout().canvas,
            uncovered,
        )
        .unwrap();
        let message = message_for(states[1].as_ref().unwrap(), shown.space, false).unwrap();

        assert_eq!(shown.display, 1);
        assert_eq!((message.x, message.y), (2563, 176));
        assert_eq!(message.space, layout().canvas);
    }

    #[test]
    fn a_game_of_another_size_moves_and_scales_the_cursor_with_its_picture() {
        let states = [Some(update(None)), None];
        let game = Resolution::new(1920, 1080);
        let cover = |display| {
            (display == 0).then_some(Cover {
                desktop: SPACE,
                frame: game,
            })
        };

        let shown = |picture| {
            shown_cursor(
                DisplaySelection::One(0),
                &states,
                None,
                None,
                picture,
                cover,
            )
            .unwrap()
        };

        let gaming = shown(game);
        let desktop_still_captured = shown(Resolution::new(640, 480));

        assert_eq!(gaming.space, CursorSpace::of_picture(SPACE));
        assert_eq!(
            desktop_still_captured.space,
            CursorSpace::of_picture(Resolution::new(640, 480))
        );
    }

    #[test]
    fn all_displays_prefer_the_display_the_cursor_last_moved_on() {
        let states = [Some(update(None)), Some(update(None))];

        let recent = shown_cursor(
            DisplaySelection::All,
            &states,
            Some(&layout()),
            Some(1),
            layout().canvas,
            uncovered,
        );
        let unknown = shown_cursor(
            DisplaySelection::All,
            &states,
            Some(&layout()),
            None,
            layout().canvas,
            uncovered,
        );

        assert_eq!(recent.map(|shown| shown.display), Some(1));
        assert_eq!(unknown.map(|shown| shown.display), Some(0));
    }

    #[test]
    fn an_update_without_a_bitmap_has_no_image_even_when_asked() {
        let message = message_for(&update(None), CursorSpace::of_picture(SPACE), true).unwrap();

        assert_eq!(message.image, None);
    }
}
