use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, SharedString, Stateful, div, prelude::*, px,
};
use rusplay_client::{ClientStats, ClientStream};

use super::{
    StreamView,
    live::{NATIVE_LABEL, RESOLUTION_PRESETS, ResolutionChoice, preset_label, resolution_summary},
    readout::{Figure, Reading, Row, Section, SectionKind, Sources, host_limit_text},
};
use crate::{
    theme,
    units::bitrate_input_text,
    widgets::controls::{ButtonStyle, button, segment, segmented},
};

const PANEL_WIDTH: f32 = 320.0;
const HEADING_HEIGHT: f32 = 28.0;
const CHEVRON_WIDTH: f32 = 10.0;
const CHEVRON_OPEN: &str = "\u{25be}";
const CHEVRON_CLOSED: &str = "\u{25b8}";
const CONTROLS_TITLE: &str = "Stream settings";
const WAITING: &str = "waiting";
const NO_FIGURE: &str = "\u{2014}";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Disclosure {
    Collapsed,
    Expanded,
}

impl Disclosure {
    pub(super) const fn toggled(self) -> Self {
        match self {
            Self::Collapsed => Self::Expanded,
            Self::Expanded => Self::Collapsed,
        }
    }
}

impl StreamView {
    pub(super) fn render_details(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let live = self.live.borrow();
        let stats = live.stream.as_ref().map(ClientStream::stats);
        let measuring = live
            .stream
            .as_ref()
            .is_some_and(ClientStream::quality_metrics);

        let readout = Sources {
            host: &self.host.name,
            address: self.host.address,
            decoder: &self.decoder,
            preferred_bitrate_kbps: self.preferred_bitrate_kbps,
            input: &self.input,
            format: live.stream.as_ref().and_then(ClientStream::stream_format),
            stats: stats.as_ref(),
            rates: self.rates.as_ref(),
        }
        .readout();

        drop(live);

        let controls = self.render_stream_controls(stats.as_ref(), cx);

        let sections: Vec<AnyElement> = readout
            .sections
            .into_iter()
            .map(|section| {
                let action = (section.kind == SectionKind::Quality).then(|| {
                    button(
                        "quality-toggle",
                        if measuring {
                            "Stop measuring"
                        } else {
                            "Measure"
                        },
                        ButtonStyle::Quiet,
                        stats.is_some(),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_quality(cx)))
                    .into_any_element()
                });
                render_section(section, action)
            })
            .collect();

        div()
            .id("connection-details")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(PANEL_WIDTH))
            .h_full()
            .border_l_1()
            .border_color(theme::rule())
            .bg(theme::chrome())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .border_b_1()
                    .border_color(theme::rule())
                    .children(
                        readout
                            .figures
                            .into_iter()
                            .enumerate()
                            .map(|(position, figure)| render_figure(position, figure)),
                    ),
            )
            .child(
                div()
                    .id("connection-details-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_4()
                    .pb_4()
                    .child(controls)
                    .children(sections),
            )
    }

    fn render_stream_controls(
        &self,
        stats: Option<&ClientStats>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let heading = self.render_controls_heading(cx);
        let body =
            (self.controls == Disclosure::Expanded).then(|| self.render_controls_body(stats, cx));

        div()
            .flex()
            .flex_col()
            .pt_3()
            .pb_1()
            .border_b_1()
            .border_color(theme::rule())
            .child(heading)
            .children(body)
    }

    fn render_controls_heading(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let open = self.controls == Disclosure::Expanded;
        let summary = format!(
            "{} \u{00b7} {}",
            resolution_summary(self.requested_resolution),
            bitrate_input_text(self.preferred_bitrate_kbps)
        );

        div()
            .id("stream-controls-toggle")
            .flex()
            .items_center()
            .gap_2()
            .h(px(HEADING_HEIGHT))
            .px_1()
            .when(open, Styled::mb_2)
            .rounded(theme::radius_control())
            .cursor_pointer()
            .hover(|style| style.bg(theme::raised()))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_controls(window, cx)))
            .child(
                div()
                    .flex_none()
                    .w(px(CHEVRON_WIDTH))
                    .text_xs()
                    .text_color(theme::text_faint())
                    .child(if open { CHEVRON_OPEN } else { CHEVRON_CLOSED }),
            )
            .child(
                div()
                    .flex_none()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(CONTROLS_TITLE),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_xs()
                    .font_features(theme::tabular())
                    .text_color(theme::text_muted())
                    .when(!open, |this| this.child(summary)),
            )
    }

    fn render_controls_body(
        &self,
        stats: Option<&ClientStats>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let choice = ResolutionChoice::of(self.requested_resolution);
        let options = std::iter::once((None, NATIVE_LABEL.to_owned())).chain(
            RESOLUTION_PRESETS
                .into_iter()
                .map(|preset| (Some(preset), preset_label(preset))),
        );

        let segments = options.enumerate().map(|(position, (resolution, label))| {
            filled(segment(
                ("stream-resolution", position),
                label,
                choice == ResolutionChoice::of(resolution),
            ))
            .on_click(cx.listener(move |this, _, _, cx| this.choose_resolution(resolution, cx)))
        });
        let host_limit = stats.and_then(|stats| stats.host_limit_kbps);
        let displays = super::display_segments(self.displays);
        let display_group =
            (!displays.is_empty()).then(|| {
                let buttons = displays.into_iter().enumerate().map(
                    |(position, (selection, label, selected))| {
                        filled(segment(("details-display", position), label, selected)).on_click(
                            cx.listener(move |this, _, _, _| this.select_display(selection)),
                        )
                    },
                );

                control_group("Display").child(segmented(buttons).w_full().flex_nowrap())
            });

        div()
            .flex()
            .flex_col()
            .gap_4()
            .pb_4()
            .children(display_group)
            .child(
                control_group("Resolution")
                    .child(segmented(segments).w_full().flex_nowrap())
                    .child(self.resolution_field.clone()),
            )
            .child(
                control_group("Preferred bitrate")
                    .child(self.bitrate_field.clone())
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .justify_between()
                            .gap_3()
                            .pt_0p5()
                            .text_xs()
                            .child(div().text_color(theme::text_muted()).child("Host limit"))
                            .child(
                                div()
                                    .font_features(theme::tabular())
                                    .text_color(if host_limit.is_some() {
                                        theme::text()
                                    } else {
                                        theme::text_faint()
                                    })
                                    .child(
                                        host_limit
                                            .map_or_else(|| WAITING.to_owned(), host_limit_text),
                                    ),
                            ),
                    ),
            )
    }
}

fn filled(segment: Stateful<Div>) -> Stateful<Div> {
    segment.flex_1().min_w_0().px_1().justify_center()
}

fn control_group(label: impl Into<SharedString>) -> Div {
    div().flex().flex_col().gap_1p5().child(
        div()
            .text_xs()
            .text_color(theme::text_muted())
            .child(label.into()),
    )
}

fn render_figure(position: usize, figure: Figure) -> impl IntoElement {
    let known = figure.value.is_some();

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .px_3()
        .py_3()
        .when(position > 0, |this| {
            this.border_l_1().border_color(theme::rule())
        })
        .child(
            div()
                .flex()
                .items_baseline()
                .gap_1()
                .font_features(theme::tabular())
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if known {
                            theme::text()
                        } else {
                            theme::text_faint()
                        })
                        .child(figure.value.unwrap_or_else(|| NO_FIGURE.to_owned())),
                )
                .when(known, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(theme::text_faint())
                            .child(figure.unit),
                    )
                }),
        )
        .child(
            div()
                .truncate()
                .text_xs()
                .text_color(theme::text_muted())
                .child(figure.label),
        )
}

fn render_section(section: Section, action: Option<AnyElement>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .pt_4()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .min_h(px(24.0))
                .pb_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(section.kind.title()),
                )
                .children(action),
        )
        .children(section.rows.into_iter().map(render_row))
        .into_any_element()
}

fn render_row(row: Row) -> impl IntoElement {
    let (value, color) = match row.value {
        Reading::Value(value) if row.attention => (value, theme::warning()),
        Reading::Value(value) => (value, theme::text()),
        Reading::Waiting => (WAITING.to_owned(), theme::text_faint()),
    };

    div()
        .flex()
        .items_baseline()
        .justify_between()
        .gap_3()
        .py(px(3.0))
        .text_xs()
        .child(
            div()
                .flex_none()
                .text_color(theme::text_muted())
                .child(row.label),
        )
        .child(
            div()
                .min_w_0()
                .text_right()
                .font_features(theme::tabular())
                .text_color(color)
                .child(value),
        )
}
