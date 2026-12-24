use crate::OutputIndex;

pub(super) const MANAGED_REFERENCES: u8 = 2;

const ANCHOR_COUNT: usize = MANAGED_REFERENCES as usize;
const ANCHOR_INTERVAL: u64 = 8;
const ANCHOR_STALE: u64 = 40;
const MAX_RECOVERY_DISTANCE: u64 = 60;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ReferencePlan {
    pub(super) store: Option<OutputIndex>,
    pub(super) clear: Option<OutputIndex>,
    pub(super) predict_from: Option<OutputIndex>,
}

#[derive(Debug)]
pub(super) struct Anchors {
    held: [Option<OutputIndex>; ANCHOR_COUNT],
    next_output: OutputIndex,
    acknowledged: Option<OutputIndex>,
    recovering_from: Option<OutputIndex>,
}

impl Anchors {
    pub(super) const fn new() -> Self {
        Self {
            held: [None; ANCHOR_COUNT],
            next_output: OutputIndex(0),
            acknowledged: None,
            recovering_from: None,
        }
    }

    pub(super) fn acknowledge(&mut self, output: OutputIndex) {
        if output < self.next_output && self.acknowledged.is_none_or(|known| output > known) {
            self.acknowledged = Some(output);
        }
    }

    pub(super) fn recover(&mut self, last_good: OutputIndex) -> Option<OutputIndex> {
        self.acknowledge(last_good);

        let newest = OutputIndex(self.next_output.0.checked_sub(1)?);

        if last_good >= newest {
            self.recovering_from = None;

            return Some(newest);
        }

        let reference = self
            .held
            .into_iter()
            .flatten()
            .filter(|&anchor| anchor <= last_good && self.age(anchor) <= MAX_RECOVERY_DISTANCE)
            .max()?;

        self.recovering_from = Some(reference);

        Some(reference)
    }

    pub(super) fn plan(&self, keyframe: bool) -> ReferencePlan {
        if keyframe {
            return ReferencePlan {
                store: Some(self.next_output),
                ..ReferencePlan::default()
            };
        }

        if let Some(reference) = self.recovering_from {
            return ReferencePlan {
                clear: self
                    .held
                    .into_iter()
                    .flatten()
                    .find(|&anchor| anchor > reference),
                predict_from: Some(reference),
                ..ReferencePlan::default()
            };
        }

        self.replaceable()
            .map_or_else(ReferencePlan::default, |slot| ReferencePlan {
                store: Some(self.next_output),
                clear: self.held[slot],
                ..ReferencePlan::default()
            })
    }

    pub(super) fn commit(&mut self, plan: ReferencePlan, keyframe: bool) {
        if keyframe {
            self.held = [None; ANCHOR_COUNT];
            self.acknowledged = None;
        }

        for anchor in &mut self.held {
            if anchor.is_some() && *anchor == plan.clear {
                *anchor = None;
            }
        }

        if let Some(free) = self.held.iter_mut().find(|anchor| anchor.is_none()) {
            *free = plan.store;
        }

        self.recovering_from = None;
        self.next_output = self.next_output.next();
    }

    const fn age(&self, anchor: OutputIndex) -> u64 {
        self.next_output.0.saturating_sub(anchor.0)
    }

    fn confirmed(&self, anchor: OutputIndex) -> bool {
        self.acknowledged.is_some_and(|known| anchor <= known)
    }

    fn replaceable(&self) -> Option<usize> {
        let keeper = self
            .held
            .into_iter()
            .flatten()
            .filter(|&anchor| self.confirmed(anchor))
            .max();
        let candidate = (0..ANCHOR_COUNT)
            .filter(|&slot| self.held[slot].is_none() || self.held[slot] != keeper)
            .min_by_key(|&slot| self.held[slot])?;

        let Some(anchor) = self.held[candidate] else {
            return Some(candidate);
        };
        let newest = self.held.into_iter().flatten().max().unwrap_or(anchor);

        let due = self.age(newest) >= ANCHOR_INTERVAL;
        let settled = self.acknowledged.is_none() || self.confirmed(anchor);

        (due && (settled || self.age(anchor) >= ANCHOR_STALE)).then_some(candidate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(index: u64) -> OutputIndex {
        OutputIndex(index)
    }

    fn run(anchors: &mut Anchors, count: u64) -> Vec<ReferencePlan> {
        (0..count)
            .map(|_| {
                let plan = anchors.plan(false);

                anchors.commit(plan, anchors.next_output == at(0));
                plan
            })
            .collect()
    }

    fn stored(plans: &[ReferencePlan]) -> Vec<OutputIndex> {
        plans.iter().filter_map(|plan| plan.store).collect()
    }

    #[test]
    fn anchors_are_replaced_every_interval_without_acknowledgements() {
        let mut anchors = Anchors::new();

        let plans = run(&mut anchors, 26);

        assert_eq!(stored(&plans), [at(0), at(1), at(9), at(17), at(25)]);
        assert_eq!(plans[17].clear, Some(at(1)));
        assert_eq!(anchors.held, [Some(at(25)), Some(at(17))]);
    }

    #[test]
    fn an_unacknowledged_anchor_waits_beside_the_acknowledged_one_until_it_is_stale() {
        let mut anchors = Anchors::new();

        run(&mut anchors, 1);
        anchors.acknowledge(at(0));

        let plans = run(&mut anchors, 1 + ANCHOR_STALE);

        assert_eq!(stored(&plans), [at(1), at(1 + ANCHOR_STALE)]);
        assert_eq!(plans.last().unwrap().clear, Some(at(1)));
    }

    #[test]
    fn the_newest_acknowledged_anchor_is_kept() {
        let mut anchors = Anchors::new();

        run(&mut anchors, 12);
        anchors.acknowledge(at(10));

        let plans = run(&mut anchors, 8);

        assert_eq!(stored(&plans), [at(17)]);
        assert!(anchors.held.contains(&Some(at(9))));
    }

    #[test]
    fn a_recovery_predicts_from_the_newest_anchor_the_client_has_and_drops_the_newer_one() {
        let mut anchors = Anchors::new();

        run(&mut anchors, 20);

        let reference = anchors.recover(at(14));
        let recovery = anchors.plan(false);

        anchors.commit(recovery, false);

        let next = anchors.plan(false);

        assert_eq!(reference, Some(at(9)));
        assert_eq!(
            recovery,
            ReferencePlan {
                store: None,
                clear: Some(at(17)),
                predict_from: Some(at(9)),
            }
        );
        assert_eq!(next.store, Some(at(21)));
        assert_eq!(next.predict_from, None);
        assert_eq!(anchors.held, [Some(at(9)), None]);
    }

    #[test]
    fn a_loss_of_nothing_keeps_the_previous_frame() {
        let mut anchors = Anchors::new();

        run(&mut anchors, 12);

        assert_eq!(anchors.recover(at(9)), Some(at(9)));
        assert_eq!(anchors.recover(at(11)), Some(at(11)));
        assert_eq!(anchors.plan(false).predict_from, None);
    }

    #[test]
    fn recovery_needs_an_anchor_the_client_has_within_the_distance_limit() {
        let mut anchors = Anchors::new();

        assert_eq!(anchors.recover(at(0)), None);

        run(&mut anchors, 40);

        assert_eq!(anchors.recover(at(20)), None);

        anchors.held = [Some(at(1)), None];
        anchors.next_output = at(1 + MAX_RECOVERY_DISTANCE);

        assert_eq!(anchors.recover(at(1)), Some(at(1)));

        anchors.next_output = at(2 + MAX_RECOVERY_DISTANCE);

        assert_eq!(anchors.recover(at(1)), None);
    }

    #[test]
    fn a_keyframe_replaces_every_anchor() {
        let mut anchors = Anchors::new();

        run(&mut anchors, 20);
        anchors.recover(at(14));

        let requested = anchors.plan(true);

        anchors.commit(requested, true);

        assert_eq!(
            requested,
            ReferencePlan {
                store: Some(at(20)),
                ..ReferencePlan::default()
            }
        );
        assert_eq!(anchors.held, [Some(at(20)), None]);
        assert_eq!(anchors.recover(at(14)), None);
    }

    #[test]
    fn a_keyframe_the_library_chose_empties_the_anchors_it_did_not_store() {
        let mut anchors = Anchors::new();

        run(&mut anchors, 14);

        let ordinary = anchors.plan(false);

        anchors.commit(ordinary, true);

        assert_eq!(ordinary, ReferencePlan::default());
        assert_eq!(anchors.held, [None; ANCHOR_COUNT]);
        assert_eq!(anchors.plan(false).store, Some(at(15)));
    }

    #[test]
    fn a_future_acknowledgement_is_ignored() {
        let mut anchors = Anchors::new();

        run(&mut anchors, 4);
        anchors.acknowledge(at(4));

        assert_eq!(anchors.acknowledged, None);
    }

    #[test]
    fn random_losses_never_send_the_library_an_event_it_drops() {
        let mut state = 0x9e37_79b9_u64;

        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let mut anchors = Anchors::new();
        let mut library: Vec<OutputIndex> = Vec::new();

        for index in 0..20_000_u64 {
            if next() % 3 == 0 {
                anchors.acknowledge(at(index.saturating_sub(1 + next() % 12)));
            }

            if next() % 17 == 0 {
                anchors.recover(at(index.saturating_sub(1 + next() % 20)));
            }

            let keyframe = index == 0 || next() % 97 == 0;
            let requested = keyframe && next() % 2 == 0;
            let plan = anchors.plan(requested);

            if keyframe {
                library.clear();
            } else if let Some(reference) = plan.predict_from {
                assert!(library.contains(&reference), "output {index}: {plan:?}");
                assert!(index - reference.0 <= MAX_RECOVERY_DISTANCE);
            }

            if let Some(cleared) = plan.clear {
                assert!(keyframe || library.contains(&cleared), "{plan:?}");

                library.retain(|&anchor| anchor != cleared);
            }

            if let Some(stored) = plan.store {
                assert_eq!(stored, at(index));
                assert!(library.len() < ANCHOR_COUNT, "output {index}: {plan:?}");

                library.push(stored);
            }

            anchors.commit(plan, keyframe);

            let mut held: Vec<OutputIndex> = anchors.held.into_iter().flatten().collect();

            held.sort_unstable();

            assert_eq!(held, library, "output {index}");
        }
    }
}
