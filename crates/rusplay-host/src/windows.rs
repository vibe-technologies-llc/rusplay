use std::{sync::Arc, time::Duration};

use rusplay_capture::{
    CaptureError, CaptureSource, CursorUpdate, DxgiCapture, DxgiOptions, DxgiOutput, Frame,
    ShmFallback, Signal, SourceArea, SourceRefresh, Subscriber, WindowOptions, check_source,
    desktop_outputs,
};
use rusplay_config::{Config, SourceKind};
use rusplay_priority::{ThreadRole, ThreadTuning};

use crate::{
    CaptureFeed, DesktopHost, FrameSource, Gpu, HostError, displays::DisplayEntry,
    tuning::TuningRefusals,
};

const CAPTURE_LOOP_ROLE: ThreadRole = ThreadRole::Frame;

impl FrameSource for DxgiCapture {
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        self.next_frame_timeout(timeout)
    }

    fn cursor_feed(&self) -> Option<Subscriber<CursorUpdate>> {
        CaptureSource::cursor_feed(self)
    }

    fn shm_fallback(&self) -> Option<ShmFallback> {
        Some(DxgiCapture::shm_fallback(self))
    }

    fn source_refresh(&self) -> Option<SourceRefresh> {
        Some(DxgiCapture::source_refresh(self))
    }

    fn signal_frames(&self, signal: &Signal) -> bool {
        DxgiCapture::signal_frames(self, signal.clone());
        true
    }
}

#[cfg_attr(not(feature = "input"), allow(dead_code))]
enum PointerArea {
    Displays(Vec<DxgiOutput>),
    Window(SourceArea),
}

pub(crate) fn open(config: &Config, gpu: &Gpu) -> Result<DesktopHost, HostError> {
    let (feed, area) = open_source(config, gpu)?;

    if !config.input.accept_remote {
        return Ok(DesktopHost::capture_only(feed, false));
    }

    input::open(config, feed, area)
}

pub fn open_desktop_capture(config: &Config, gpu: &Gpu) -> Result<Arc<CaptureFeed>, HostError> {
    open_source(config, gpu).map(|(feed, _)| feed)
}

fn open_source(config: &Config, gpu: &Gpu) -> Result<(Arc<CaptureFeed>, PointerArea), HostError> {
    check_source(&config.capture)?;

    if config.capture.source == SourceKind::Window {
        let (feed, area) = open_window(config, gpu)?;

        return Ok((feed, PointerArea::Window(area)));
    }

    let outputs = captured_outputs(config)?;
    let feed = open_capture(&outputs, config, gpu)?;

    Ok((feed, PointerArea::Displays(outputs)))
}

fn open_window(config: &Config, gpu: &Gpu) -> Result<(Arc<CaptureFeed>, SourceArea), HostError> {
    let options = WindowOptions::new(&config.capture, &config.video, gpu.luid)?;
    let tuning = ThreadTuning::from_config(&config.network);
    let refusals = TuningRefusals::default();
    let tally = refusals.clone();

    let (capture, area) = DxgiCapture::open_window(options, move || {
        tally.tune(tuning, CAPTURE_LOOP_ROLE);
    })?;

    Ok((CaptureFeed::tuned(capture, refusals), area))
}

fn captured_outputs(config: &Config) -> Result<Vec<DxgiOutput>, HostError> {
    let mut outputs = primary_first(desktop_outputs()?, |output| output.position);

    if !config.capture.multiple_displays {
        outputs.truncate(1);
    }

    if outputs.is_empty() {
        return Err(CaptureError::DesktopOutputsMissing.into());
    }

    Ok(outputs)
}

fn primary_first<T>(mut outputs: Vec<T>, position: impl Fn(&T) -> (i32, i32)) -> Vec<T> {
    if let Some(primary) = outputs.iter().position(|output| position(output) == (0, 0)) {
        let output = outputs.remove(primary);

        outputs.insert(0, output);
    }

    outputs
}

fn open_capture(
    outputs: &[DxgiOutput],
    config: &Config,
    gpu: &Gpu,
) -> Result<Arc<CaptureFeed>, HostError> {
    let tuning = ThreadTuning::from_config(&config.network);
    let refusals = TuningRefusals::default();
    let mut displays = Vec::with_capacity(outputs.len());

    for output in outputs {
        let mut options = DxgiOptions::new(&config.capture, &config.video);
        let tally = refusals.clone();

        options.shared_textures &= gpu.luid == Some(output.adapter_luid);

        let capture = DxgiCapture::open(output, options, move || {
            tally.tune(tuning, CAPTURE_LOOP_ROLE);
        })?;

        displays.push((
            display_entry(output),
            Box::new(capture) as Box<dyn FrameSource>,
        ));
    }

    Ok(CaptureFeed::with_displays(
        displays,
        config.capture.initial_display,
        refusals,
    ))
}

fn display_entry(output: &DxgiOutput) -> DisplayEntry {
    DisplayEntry {
        size: Some(output.resolution),
        position: Some(output.position),
        mapping_id: Some(output.name.clone()),
    }
}

#[cfg(feature = "input")]
mod input {
    use std::sync::Arc;

    use rusplay_capture::DesktopArea;
    use rusplay_config::Config;
    use rusplay_input::{
        InputError, InputEvent, InputSink, PadFeedback, SplitSink,
        win32::{AbsoluteArea, DesktopRect, SendInputInjector, ViGEmGamepads},
    };
    use rusplay_protocol::DisplaySelection;

    use crate::{
        CaptureFeed, DesktopHost, HostError, InputFeed, InputTarget, windows::PointerArea,
    };

    type DesktopTarget = SplitSink<SendInputInjector, ViGEmGamepads>;

    impl InputTarget for DesktopTarget {
        fn inject(&mut self, event: InputEvent) -> Result<(), InputError> {
            InputSink::inject(self, event)
        }

        fn inject_batch(
            &mut self,
            events: &[InputEvent],
            results: &mut Vec<Result<(), InputError>>,
        ) {
            InputSink::inject_batch(self, events, results);
        }

        fn service(&mut self, feedback: &mut Vec<PadFeedback>) -> Result<(), InputError> {
            let desktop = self.desktop.service();
            let gamepads = self.gamepads.poll_feedback(feedback);

            desktop.and(gamepads)
        }
    }

    pub(super) fn open(
        config: &Config,
        feed: Arc<CaptureFeed>,
        followed: PointerArea,
    ) -> Result<DesktopHost, HostError> {
        let area = AbsoluteArea::default();
        let injected = area.clone();

        match followed {
            PointerArea::Displays(outputs) => {
                let rects: Vec<DesktopRect> = outputs
                    .iter()
                    .map(|output| desktop_rect(output.area()))
                    .collect();

                feed.displays()
                    .follow(move |selection| area.set(area_for(selection, &rects)));
            }

            PointerArea::Window(window) => {
                window.follow(move |client| area.set(vec![desktop_rect(client)]));
            }
        }

        let input_config = config.input;

        let input = InputFeed::spawn(&config.network, move || {
            let mut injector = SendInputInjector::new(&input_config);

            injector.follow_area(injected);

            Ok(SplitSink::new(injector, ViGEmGamepads::new(&input_config)))
        })?;

        Ok(DesktopHost {
            feed,
            input: Some(input),
            clipboard: None,
            input_unavailable: false,
            keepalive: None,
        })
    }

    pub(super) fn desktop_rect(area: DesktopArea) -> DesktopRect {
        let (left, top) = area.position;
        let width = i32::try_from(area.resolution.width).unwrap_or(i32::MAX);
        let height = i32::try_from(area.resolution.height).unwrap_or(i32::MAX);

        DesktopRect::new(
            left,
            top,
            left.saturating_add(width),
            top.saturating_add(height),
        )
    }

    pub(super) fn area_for(selection: DisplaySelection, rects: &[DesktopRect]) -> Vec<DesktopRect> {
        match selection {
            DisplaySelection::One(index) => rects
                .get(usize::from(index))
                .map_or_else(|| rects.to_vec(), |rect| vec![*rect]),
            DisplaySelection::All => rects.to_vec(),
        }
    }

    #[cfg(test)]
    mod tests {
        use rusplay_core::Resolution;

        use super::*;

        #[test]
        fn an_area_becomes_its_desktop_rectangle() {
            let area = DesktopArea {
                position: (-1920, 40),
                resolution: Resolution::new(1280, 720),
            };

            assert_eq!(desktop_rect(area), DesktopRect::new(-1920, 40, -640, 760));
        }

        #[test]
        fn the_pointer_follows_the_selected_displays() {
            let rects = [
                DesktopRect::new(0, 0, 1920, 1080),
                DesktopRect::new(1920, 0, 4480, 1440),
            ];

            assert_eq!(area_for(DisplaySelection::One(1), &rects), [rects[1]]);
            assert_eq!(area_for(DisplaySelection::All, &rects), rects);
            assert_eq!(area_for(DisplaySelection::One(5), &rects), rects);
        }
    }
}

#[cfg(not(feature = "input"))]
mod input {
    use std::sync::Arc;

    use rusplay_config::Config;

    use crate::{CaptureFeed, DesktopHost, HostError, windows::PointerArea};

    pub(super) fn open(
        _config: &Config,
        _feed: Arc<CaptureFeed>,
        _followed: PointerArea,
    ) -> Result<DesktopHost, HostError> {
        Err(HostError::InputNotCompiled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_primary_display_comes_first() {
        let outputs = vec![("left", (-1920, 0)), ("main", (0, 0)), ("right", (1920, 0))];

        let ordered = primary_first(outputs, |output| output.1);

        assert_eq!(
            ordered.iter().map(|output| output.0).collect::<Vec<_>>(),
            ["main", "left", "right"]
        );
    }
}
