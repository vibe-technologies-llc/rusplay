use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, SharedString, Stateful, div, prelude::*, px,
    relative,
};
use rusplay_client::ClientStats;
use rusplay_config::PointerMode;

use super::{
    Observed, StreamView,
    live::{NATIVE_LABEL, RESOLUTION_PRESETS, ResolutionChoice, preset_label, resolution_summary},
    readout::{
        Figure, Reading, Row, Section, SectionKind, Sources, Stage, StageKind, host_limit_text,
    },
};
use crate::{
    stats::{StatsHistory, millis},
    theme,
    units::bitrate_input_text,
    widgets::controls::{ButtonStyle, button, keycap, segment, segmented},
};

pub const DETAILS_WIDTH: f32 = 320.0;
const HEADING_HEIGHT: f32 = 28.0;
const HERO_SPARKLINE_HEIGHT: f32 = 32.0;
const CELL_SPARKLINE_HEIGHT: f32 = 18.0;
const UNIT_LIFT: f32 = 3.0;
const SPARKLINE_GAP: f32 = 1.0;
const MIN_BAR_FRACTION: f32 = 0.04;
const STAGE_BAR_HEIGHT: f32 = 8.0;
const STAGE_GAP: f32 = 2.0;
const SWATCH_SIZE: f32 = 8.0;
const ROW_HEIGHT: f32 = 22.0;
const STAGE_KINDS: [StageKind; 4] = [
    StageKind::HostAndNetwork,
    StageKind::Decode,
    StageKind::Present,
    StageKind::Display,
];
const POINTER_MODES: [PointerMode; 3] = [
    PointerMode::Absolute,
    PointerMode::Relative,
    PointerMode::Auto,
];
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
        let Observed {
            stats,
            format,
            measuring,
        } = self.live.borrow().observed();

        let readout = Sources {
            host: &self.host.name,
            address: self.host.address,
            decoder: &self.decoder,
            preferred_bitrate_kbps: self.preferred_bitrate_kbps,
            input: &self.input,
            format,
            stats: stats.as_ref(),
            rates: self.rates.as_ref(),
        }
        .readout();

        let controls = self.render_stream_controls(stats.as_ref(), cx);
        let [headline, presented, round_trip] = readout.figures;
        let stages = readout.stages;
        let waiting = self.rates.is_none();

        let sections: Vec<AnyElement> = readout
            .sections
            .into_iter()
            .map(|section| {
                let lead = (section.kind == SectionKind::Latency)
                    .then(|| render_stage_bar(stages.as_deref(), waiting));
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
                render_section(section, action, lead)
            })
            .collect();

        div()
            .id("connection-details")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(DETAILS_WIDTH))
            .h_full()
            .border_l_1()
            .border_color(theme::rule())
            .bg(theme::chrome())
            .child(render_headline(headline, &self.history))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .border_b_1()
                    .border_color(theme::rule())
                    .child(render_cell(presented, &self.history))
                    .child(div().flex_none().w(px(1.0)).bg(theme::rule()))
                    .child(render_cell(round_trip, &self.history)),
            )
            .child(
                div()
                    .id("connection-details-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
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
            .px_3()
            .py_2()
            .when(self.controls == Disclosure::Expanded, |this| {
                this.bg(theme::surface())
            })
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
            .when(open, Styled::mb_3)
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
        let (pointer_mode, active_pointer) = self
            .pointer
            .map_or((self.input.pointer_mode, None), |(mode, active)| {
                (mode, Some(active))
            });
        let pointer_modes = POINTER_MODES.into_iter().map(|mode| {
            filled(segment(
                super::pointer_mode_label(mode),
                super::pointer_mode_label(mode),
                pointer_mode == mode,
            ))
            .on_click(cx.listener(move |this, _, _, _| this.set_pointer_mode(mode)))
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
            .px_1()
            .pb_3()
            .children(display_group)
            .child(
                control_group("Resolution")
                    .child(segmented(segments).w_full().flex_nowrap())
                    .child(self.resolution_field.clone()),
            )
            .child(
                control_group("Preferred bitrate")
                    .child(self.bitrate_field.clone())
                    .child(control_reading(
                        "Host limit",
                        host_limit.map(host_limit_text),
                    )),
            )
            .child(
                control_group("Pointer")
                    .child(segmented(pointer_modes).w_full().flex_nowrap())
                    .child(control_reading(
                        "In use",
                        active_pointer.map(|active| super::active_pointer_label(active).to_owned()),
                    )),
            )
    }
}

fn control_reading(label: &'static str, value: Option<String>) -> Div {
    let color = if value.is_some() {
        theme::text()
    } else {
        theme::text_faint()
    };

    div()
        .flex()
        .items_baseline()
        .justify_between()
        .gap_3()
        .pt_0p5()
        .text_xs()
        .child(div().text_color(theme::text_muted()).child(label))
        .child(
            div()
                .font_features(theme::tabular())
                .text_color(color)
                .child(value.unwrap_or_else(|| WAITING.to_owned())),
        )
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

fn figure_value(value: Option<String>) -> (String, gpui::Rgba) {
    match value {
        Some(value) => (value, theme::text()),
        None => (NO_FIGURE.to_owned(), theme::text_faint()),
    }
}

fn render_headline(figure: Figure, history: &StatsHistory) -> impl IntoElement {
    let known = figure.value.is_some();
    let (value, color) = figure_value(figure.value);
    let peak = history
        .peak(figure.series)
        .filter(|_| known)
        .map(|peak| format!("peak {peak:.1} {}", figure.unit));

    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap_1()
        .px_4()
        .pt_4()
        .pb_3()
        .border_b_1()
        .border_color(theme::rule())
        .child(
            div()
                .flex()
                .items_baseline()
                .justify_between()
                .gap_3()
                .text_xs()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme::text_muted())
                        .child(figure.label),
                )
                .child(
                    div()
                        .flex_none()
                        .font_features(theme::tabular())
                        .text_color(theme::text_faint())
                        .children(peak),
                ),
        )
        .child(
            div()
                .flex()
                .items_baseline()
                .gap_1p5()
                .font_features(theme::tabular())
                .child(
                    div()
                        .text_2xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(value),
                )
                .when(known, |this| {
                    this.child(
                        div()
                            .pb(px(UNIT_LIFT))
                            .text_sm()
                            .text_color(theme::text_faint())
                            .child(figure.unit),
                    )
                }),
        )
        .child(sparkline(
            history.bars(figure.series),
            HERO_SPARKLINE_HEIGHT,
            SPARKLINE_GAP,
        ))
}

fn render_cell(figure: Figure, history: &StatsHistory) -> impl IntoElement {
    let known = figure.value.is_some();
    let (value, color) = figure_value(figure.value);

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap_1()
        .px_4()
        .py_3()
        .child(
            div()
                .truncate()
                .text_xs()
                .text_color(theme::text_muted())
                .child(figure.label),
        )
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
                        .text_color(color)
                        .child(value),
                )
                .when(known, |this| {
                    this.child(
                        div()
                            .pb(px(UNIT_LIFT))
                            .text_xs()
                            .text_color(theme::text_faint())
                            .child(figure.unit),
                    )
                }),
        )
        .child(sparkline(
            history.bars(figure.series),
            CELL_SPARKLINE_HEIGHT,
            0.0,
        ))
}

fn sparkline(bars: Vec<Option<f32>>, height: f32, gap: f32) -> Div {
    let newest = bars.len().saturating_sub(1);

    div()
        .flex()
        .items_end()
        .gap(px(gap))
        .w_full()
        .h(px(height))
        .mt_1()
        .border_b_1()
        .border_color(theme::rule())
        .children(bars.into_iter().enumerate().map(move |(position, bar)| {
            div().flex_1().min_w_0().when_some(bar, |this, fraction| {
                this.h(relative(fraction.max(MIN_BAR_FRACTION)))
                    .bg(if position == newest {
                        theme::text_muted()
                    } else {
                        theme::meter()
                    })
            })
        }))
}

fn stage_color(kind: StageKind) -> gpui::Rgba {
    let ramp = theme::meter_ramp();

    match kind {
        StageKind::HostAndNetwork => ramp[0],
        StageKind::Decode => ramp[1],
        StageKind::Present => ramp[2],
        StageKind::Display => ramp[3],
    }
}

#[allow(clippy::cast_possible_truncation)]
fn share(part: f64, total: f64) -> f32 {
    (part / total) as f32
}

fn render_stage_bar(stages: Option<&[Stage]>, waiting: bool) -> AnyElement {
    let total: f64 = stages
        .unwrap_or_default()
        .iter()
        .map(|stage| millis(stage.time))
        .sum();
    let segments = stages
        .filter(|_| total > 0.0)
        .unwrap_or_default()
        .iter()
        .filter(|stage| !stage.time.is_zero())
        .map(|stage| {
            div()
                .h_full()
                .w(relative(share(millis(stage.time), total)))
                .bg(stage_color(stage.kind))
        });

    let legend = STAGE_KINDS.into_iter().map(|kind| {
        let time = stages
            .and_then(|stages| stages.iter().find(|stage| stage.kind == kind))
            .map(|stage| stage.time);
        let (value, color) = match (time, waiting) {
            (Some(time), _) => (format!("{:.1} ms", millis(time)), theme::text()),
            (None, true) => (WAITING.to_owned(), theme::text_faint()),
            (None, false) => (NO_FIGURE.to_owned(), theme::text_faint()),
        };

        div()
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(ROW_HEIGHT))
            .text_xs()
            .child(
                div()
                    .flex_none()
                    .size(px(SWATCH_SIZE))
                    .rounded(px(2.0))
                    .bg(stage_color(kind)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::text_muted())
                    .child(kind.label()),
            )
            .child(
                div()
                    .flex_none()
                    .font_features(theme::tabular())
                    .text_color(color)
                    .child(value),
            )
    });

    div()
        .flex()
        .flex_col()
        .gap_2()
        .pt_1()
        .pb_2()
        .child(
            div()
                .flex()
                .gap(px(STAGE_GAP))
                .w_full()
                .h(px(STAGE_BAR_HEIGHT))
                .overflow_hidden()
                .rounded(px(2.0))
                .bg(theme::inset())
                .children(segments),
        )
        .child(div().flex().flex_col().children(legend))
        .into_any_element()
}

fn render_section(
    section: Section,
    action: Option<AnyElement>,
    lead: Option<AnyElement>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .px_4()
        .pt_3()
        .pb_1()
        .border_t_1()
        .border_color(theme::rule())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .min_h(px(HEADING_HEIGHT))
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
        .children(lead)
        .children(section.rows.into_iter().map(render_row))
        .into_any_element()
}

fn render_row(row: Row) -> impl IntoElement {
    let value: AnyElement = match row.value {
        Reading::Value(value) => div()
            .min_w_0()
            .text_right()
            .font_features(theme::tabular())
            .text_color(if row.attention {
                theme::warning()
            } else {
                theme::text()
            })
            .child(value)
            .into_any_element(),
        Reading::Keys { prefix, keys } => div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .children(
                prefix.map(|prefix| div().mr_0p5().text_color(theme::text_faint()).child(prefix)),
            )
            .children(keys.into_iter().map(keycap))
            .into_any_element(),
        Reading::Waiting => div()
            .text_color(theme::text_faint())
            .child(WAITING)
            .into_any_element(),
    };

    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .min_h(px(ROW_HEIGHT))
        .py_0p5()
        .text_xs()
        .child(
            div()
                .flex_none()
                .text_color(theme::text_muted())
                .child(row.label),
        )
        .child(value)
}
