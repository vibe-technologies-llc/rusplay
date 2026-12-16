use rusplay_client::{LinkTestOutcome, LinkTestPhase, LinkTestProgress, LinkTestResult};

use crate::{
    hosts::model::HostId,
    stats::{bitrate_text, millis_text},
};

#[derive(Clone, Debug)]
pub enum LinkTestState {
    Running {
        host: HostId,
        progress: Option<LinkTestProgress>,
    },
    Done {
        host: HostId,
        result: LinkTestResult,
    },
}

impl LinkTestState {
    pub const fn host(&self) -> HostId {
        match self {
            Self::Running { host, .. } | Self::Done { host, .. } => *host,
        }
    }

    pub const fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    pub fn is_running_for(&self, id: HostId) -> bool {
        self.is_running() && self.host() == id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkTestLines {
    pub headline: String,
    pub detail: String,
}

pub fn running_lines(progress: Option<&LinkTestProgress>) -> LinkTestLines {
    let Some(progress) = progress else {
        return LinkTestLines {
            headline: "Connecting to test the link".to_owned(),
            detail: "Authenticating with the host".to_owned(),
        };
    };

    let phase = match progress.phase {
        LinkTestPhase::Ramp => "ramping up",
        LinkTestPhase::Bisect => "narrowing down",
    };
    let clean = progress.clean_kbps.map_or_else(
        || "nothing clean yet".to_owned(),
        |kbps| format!("clean so far {}", bitrate_text(kbps)),
    );

    LinkTestLines {
        headline: format!("Testing {}", bitrate_text(progress.kbps)),
        detail: format!(
            "Step {} of at most {}, {phase} \u{b7} {clean}",
            progress.step, progress.max_steps
        ),
    }
}

pub fn result_lines(result: &LinkTestResult) -> LinkTestLines {
    let clean = bitrate_text(result.clean_kbps);
    let suggested = bitrate_text(result.suggested_kbps);
    let headline = match result.outcome {
        LinkTestOutcome::Measured => format!("Clean up to {clean} \u{b7} suggested {suggested}"),

        LinkTestOutcome::Ceiling => {
            format!("Clean up to {clean}, the test maximum \u{b7} suggested {suggested}")
        }

        LinkTestOutcome::BelowStart => {
            format!("Lossy from the first step, {clean} got through \u{b7} suggested {suggested}")
        }
    };
    let steps = match result.steps.len() {
        1 => "1 step".to_owned(),
        count => format!("{count} steps"),
    };
    let detail = result.rtt.map_or_else(
        || format!("{steps} \u{b7} round trip not measured"),
        |rtt| format!("{steps} \u{b7} round trip {}", millis_text(rtt)),
    );

    LinkTestLines { headline, detail }
}

pub fn use_label(result: &LinkTestResult) -> String {
    format!("Use {}", bitrate_text(result.suggested_kbps))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rusplay_client::{LinkTestStepResult, ProbeSample};

    use super::*;

    fn step(kbps: u32, clean: bool) -> LinkTestStepResult {
        LinkTestStepResult {
            step: 0,
            phase: LinkTestPhase::Ramp,
            sample: ProbeSample {
                kbps,
                sent: 100,
                received: 100,
                goodput_kbps: kbps,
            },
            clean,
        }
    }

    fn result(outcome: LinkTestOutcome, steps: usize) -> LinkTestResult {
        LinkTestResult {
            clean_kbps: 640_000,
            suggested_kbps: 512_000,
            outcome,
            rtt: Some(Duration::from_micros(420)),
            steps: vec![step(20_000, true); steps],
            stray_probes: 0,
            paired: None,
        }
    }

    #[test]
    fn a_measured_link_names_the_clean_rate_and_the_suggestion() {
        let lines = result_lines(&result(LinkTestOutcome::Measured, 10));

        assert_eq!(
            lines.headline,
            "Clean up to 640.0 Mbit/s \u{b7} suggested 512.0 Mbit/s"
        );
        assert_eq!(lines.detail, "10 steps \u{b7} round trip 0.4 ms");
        assert_eq!(
            use_label(&result(LinkTestOutcome::Measured, 10)),
            "Use 512.0 Mbit/s"
        );
    }

    #[test]
    fn the_other_outcomes_say_what_bounded_the_result() {
        let ceiling = result_lines(&result(LinkTestOutcome::Ceiling, 8));
        let below = result_lines(&LinkTestResult {
            rtt: None,
            ..result(LinkTestOutcome::BelowStart, 1)
        });

        assert!(ceiling.headline.contains("the test maximum"));
        assert!(below.headline.starts_with("Lossy from the first step"));
        assert_eq!(below.detail, "1 step \u{b7} round trip not measured");
    }

    #[test]
    fn a_running_test_shows_the_step_rate_and_where_it_is() {
        let connecting = running_lines(None);
        let bisecting = running_lines(Some(&LinkTestProgress {
            step: 8,
            max_steps: 11,
            kbps: 960_000,
            phase: LinkTestPhase::Bisect,
            clean_kbps: Some(640_000),
            last: None,
        }));
        let first = running_lines(Some(&LinkTestProgress {
            step: 1,
            max_steps: 11,
            kbps: 20_000,
            phase: LinkTestPhase::Ramp,
            clean_kbps: None,
            last: None,
        }));

        assert_eq!(connecting.headline, "Connecting to test the link");
        assert_eq!(bisecting.headline, "Testing 960.0 Mbit/s");
        assert_eq!(
            bisecting.detail,
            "Step 8 of at most 11, narrowing down \u{b7} clean so far 640.0 Mbit/s"
        );
        assert_eq!(
            first.detail,
            "Step 1 of at most 11, ramping up \u{b7} nothing clean yet"
        );
    }
}
