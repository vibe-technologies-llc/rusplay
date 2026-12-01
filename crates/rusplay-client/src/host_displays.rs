use parking_lot::Mutex;
use rusplay_protocol::{DisplaySelection, HostDisplays};

#[derive(Debug, Default)]
struct DisplayState {
    list: Option<HostDisplays>,
    requested: Option<DisplaySelection>,
}

#[derive(Debug, Default)]
pub(crate) struct DisplayLink {
    inner: Mutex<DisplayState>,
}

impl DisplayLink {
    pub(crate) fn listed(&self, list: HostDisplays) {
        self.inner.lock().list = Some(list);
    }

    pub(crate) fn list(&self) -> Option<HostDisplays> {
        self.inner.lock().list
    }

    pub(crate) fn request(&self, selection: DisplaySelection) {
        self.inner.lock().requested = Some(selection);
    }

    fn take_request(&self) -> Option<DisplaySelection> {
        self.inner.lock().requested.take()
    }

    fn restore(&self, selection: DisplaySelection) {
        self.inner.lock().requested.get_or_insert(selection);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InFlight {
    id: u32,
    selection: DisplaySelection,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DisplaySelector {
    in_flight: Option<InFlight>,
}

impl DisplaySelector {
    pub(crate) fn ready(self, link: &DisplayLink) -> Option<DisplaySelection> {
        if self.in_flight.is_some() {
            return None;
        }

        link.take_request()
    }

    pub(crate) fn unsent(link: &DisplayLink, selection: DisplaySelection) {
        link.restore(selection);
    }

    pub(crate) fn sent(&mut self, selection: DisplaySelection, id: u32) {
        self.in_flight = Some(InFlight { id, selection });
    }

    pub(crate) fn acked(&mut self, id: u32) {
        if self.in_flight.is_some_and(|in_flight| in_flight.id == id) {
            self.in_flight = None;
        }
    }

    pub(crate) fn undeliverable(&mut self, id: u32, link: &DisplayLink) {
        if let Some(in_flight) = self.in_flight.filter(|in_flight| in_flight.id == id) {
            self.in_flight = None;
            link.restore(in_flight.selection);
        }
    }
}

#[cfg(test)]
mod tests {
    use rusplay_core::Resolution;
    use rusplay_protocol::HostDisplay;

    use super::*;

    fn list(active: DisplaySelection) -> HostDisplays {
        let display = HostDisplay {
            resolution: Resolution::new(1920, 1080),
            position: None,
        };

        HostDisplays::new(&[display, display], active).unwrap()
    }

    #[test]
    fn the_newest_list_is_kept() {
        let link = DisplayLink::default();

        let before = link.list();

        link.listed(list(DisplaySelection::One(0)));
        link.listed(list(DisplaySelection::All));

        assert_eq!(before, None);
        assert_eq!(
            link.list().map(|list| list.active()),
            Some(DisplaySelection::All)
        );
    }

    #[test]
    fn one_request_is_in_flight_and_the_newest_follows_the_ack() {
        let link = DisplayLink::default();
        let mut selector = DisplaySelector::default();

        link.request(DisplaySelection::One(1));

        let first = selector.ready(&link);

        selector.sent(DisplaySelection::One(1), 4);
        link.request(DisplaySelection::One(0));
        link.request(DisplaySelection::All);

        let while_in_flight = selector.ready(&link);

        selector.acked(4);

        let after = selector.ready(&link);
        let drained = selector.ready(&link);

        assert_eq!(first, Some(DisplaySelection::One(1)));
        assert_eq!(while_in_flight, None);
        assert_eq!(after, Some(DisplaySelection::All));
        assert_eq!(drained, None);
    }

    #[test]
    fn an_undeliverable_request_is_sent_again_unless_a_newer_one_waits() {
        let link = DisplayLink::default();
        let mut selector = DisplaySelector::default();

        selector.sent(DisplaySelection::One(1), 7);
        selector.undeliverable(6, &link);

        let unrelated = selector.ready(&link);

        selector.undeliverable(7, &link);

        let resent = selector.ready(&link);

        selector.sent(DisplaySelection::One(1), 8);
        link.request(DisplaySelection::All);
        selector.undeliverable(8, &link);

        assert_eq!(unrelated, None);
        assert_eq!(resent, Some(DisplaySelection::One(1)));
        assert_eq!(selector.ready(&link), Some(DisplaySelection::All));
    }

    #[test]
    fn a_request_the_window_refused_waits_for_the_next_pass() {
        let link = DisplayLink::default();
        let selector = DisplaySelector::default();

        link.request(DisplaySelection::All);

        let taken = selector.ready(&link);

        DisplaySelector::unsent(&link, DisplaySelection::All);

        assert_eq!(taken, Some(DisplaySelection::All));
        assert_eq!(selector.ready(&link), Some(DisplaySelection::All));
    }
}
