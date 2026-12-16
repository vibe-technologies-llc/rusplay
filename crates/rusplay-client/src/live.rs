use parking_lot::Mutex;
use rusplay_core::Resolution;
use rusplay_protocol::StreamDescription;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResolutionRequest(pub Option<Resolution>);

impl ResolutionRequest {
    pub(crate) fn sendable(requested: Option<Resolution>) -> Self {
        let axis = 1..=StreamDescription::MAX_DIMENSION;

        Self(requested.map(|resolution| {
            Resolution::new(
                resolution.width.clamp(*axis.start(), *axis.end()),
                resolution.height.clamp(*axis.start(), *axis.end()),
            )
        }))
    }
}

#[derive(Debug)]
struct LiveState {
    preferred_kbps: u32,
    bitrate_changed: bool,
    resolution: ResolutionRequest,
    resolution_changed: bool,
    rejected: Option<Resolution>,
}

#[derive(Debug)]
pub(crate) struct LiveLink {
    inner: Mutex<LiveState>,
}

impl LiveLink {
    pub(crate) fn new(preferred_kbps: u32, resolution: Option<Resolution>) -> Self {
        let resolution = ResolutionRequest::sendable(resolution);

        Self {
            inner: Mutex::new(LiveState {
                preferred_kbps,
                bitrate_changed: false,
                resolution,
                resolution_changed: resolution.0.is_some(),
                rejected: None,
            }),
        }
    }

    pub(crate) fn prefer_bitrate(&self, kbps: u32) {
        let mut inner = self.inner.lock();

        if inner.preferred_kbps != kbps {
            inner.preferred_kbps = kbps;
            inner.bitrate_changed = true;
        }
    }

    pub(crate) fn preferred_bitrate(&self) -> u32 {
        self.inner.lock().preferred_kbps
    }

    pub(crate) fn take_bitrate_change(&self) -> Option<u32> {
        let mut inner = self.inner.lock();

        std::mem::take(&mut inner.bitrate_changed).then_some(inner.preferred_kbps)
    }

    pub(crate) fn request_resolution(&self, resolution: Option<Resolution>) {
        let request = ResolutionRequest::sendable(resolution);
        let mut inner = self.inner.lock();

        if inner.resolution != request {
            inner.resolution = request;
            inner.resolution_changed = true;
        }
    }

    pub(crate) fn requested_resolution(&self) -> Option<Resolution> {
        self.inner.lock().resolution.0
    }

    pub(crate) fn take_resolution_request(&self) -> Option<ResolutionRequest> {
        let mut inner = self.inner.lock();

        std::mem::take(&mut inner.resolution_changed).then_some(inner.resolution)
    }

    pub(crate) fn rejected(&self, requested: Resolution, kept: Option<ResolutionRequest>) {
        let mut inner = self.inner.lock();

        inner.rejected = Some(requested);

        if let Some(kept) = kept
            && !inner.resolution_changed
            && inner.resolution == ResolutionRequest(Some(requested))
        {
            inner.resolution = kept;
        }
    }

    pub(crate) fn take_rejection(&self) -> Option<Resolution> {
        self.inner.lock().rejected.take()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InFlight {
    id: u32,
    request: ResolutionRequest,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResolutionRequester {
    pending: Option<ResolutionRequest>,
    in_flight: Option<InFlight>,
    last: ResolutionRequest,
    before_last: ResolutionRequest,
}

impl ResolutionRequester {
    pub(crate) fn request(&mut self, request: ResolutionRequest) {
        self.pending = Some(request);
    }

    pub(crate) fn ready(&self) -> Option<ResolutionRequest> {
        self.pending.filter(|_| self.in_flight.is_none())
    }

    pub(crate) fn sent(&mut self, request: ResolutionRequest, id: u32) {
        self.pending = None;
        self.in_flight = Some(InFlight { id, request });

        if self.last != request {
            self.before_last = self.last;
            self.last = request;
        }
    }

    pub(crate) fn acked(&mut self, id: u32) {
        if self.in_flight.is_some_and(|in_flight| in_flight.id == id) {
            self.in_flight = None;
        }
    }

    pub(crate) fn undeliverable(&mut self, id: u32) {
        if let Some(in_flight) = self.in_flight.filter(|in_flight| in_flight.id == id) {
            self.in_flight = None;
            self.pending.get_or_insert(in_flight.request);
        }
    }

    pub(crate) fn rejected(&mut self, requested: Resolution) -> Option<ResolutionRequest> {
        (self.last == ResolutionRequest(Some(requested))).then(|| {
            self.last = self.before_last;
            self.last
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UHD: Resolution = Resolution::new(3840, 2160);
    const QHD: Resolution = Resolution::new(2560, 1440);

    #[test]
    fn one_request_is_in_flight_and_the_newest_follows_the_ack() {
        let mut requester = ResolutionRequester::default();

        requester.request(ResolutionRequest(Some(UHD)));
        requester.sent(ResolutionRequest(Some(UHD)), 3);
        requester.request(ResolutionRequest(Some(QHD)));
        requester.request(ResolutionRequest(None));

        let while_in_flight = requester.ready();

        requester.acked(2);

        let wrong_ack = requester.ready();

        requester.acked(3);

        assert_eq!(while_in_flight, None);
        assert_eq!(wrong_ack, None);
        assert_eq!(requester.ready(), Some(ResolutionRequest(None)));
    }

    #[test]
    fn an_undeliverable_request_is_sent_again_unless_a_newer_one_waits() {
        let mut requester = ResolutionRequester::default();

        requester.sent(ResolutionRequest(Some(UHD)), 1);
        requester.undeliverable(1);

        let again = requester.ready();

        requester.sent(ResolutionRequest(Some(UHD)), 2);
        requester.request(ResolutionRequest(Some(QHD)));
        requester.undeliverable(2);

        assert_eq!(again, Some(ResolutionRequest(Some(UHD))));
        assert_eq!(requester.ready(), Some(ResolutionRequest(Some(QHD))));
    }

    #[test]
    fn a_rejection_of_the_last_request_falls_back_to_the_one_before_it() {
        let mut requester = ResolutionRequester::default();

        requester.sent(ResolutionRequest(Some(QHD)), 1);
        requester.acked(1);
        requester.sent(ResolutionRequest(Some(UHD)), 2);
        requester.acked(2);

        let stale = requester.rejected(Resolution::new(640, 480));
        let kept = requester.rejected(UHD);

        assert_eq!(stale, None);
        assert_eq!(kept, Some(ResolutionRequest(Some(QHD))));
        assert_eq!(requester.ready(), None);
    }

    #[test]
    fn the_link_sends_a_configured_size_at_connect_and_reports_a_rejection_once() {
        let configured = LiveLink::new(80_000, Some(UHD));
        let unset = LiveLink::new(80_000, None);

        let connect = configured.take_resolution_request();
        let again = configured.take_resolution_request();

        configured.rejected(UHD, Some(ResolutionRequest(None)));

        assert_eq!(connect, Some(ResolutionRequest(Some(UHD))));
        assert_eq!(again, None);
        assert_eq!(unset.take_resolution_request(), None);
        assert_eq!(configured.requested_resolution(), None);
        assert_eq!(configured.take_rejection(), Some(UHD));
        assert_eq!(configured.take_rejection(), None);
    }

    #[test]
    fn a_newer_wish_survives_the_rejection_of_an_older_one() {
        let link = LiveLink::new(80_000, None);

        link.request_resolution(Some(UHD));
        link.take_resolution_request();
        link.request_resolution(Some(QHD));
        link.rejected(UHD, Some(ResolutionRequest(None)));

        assert_eq!(link.requested_resolution(), Some(QHD));
        assert_eq!(
            link.take_resolution_request(),
            Some(ResolutionRequest(Some(QHD)))
        );
    }

    #[test]
    fn a_changed_preference_is_taken_once_and_an_unchanged_one_never() {
        let link = LiveLink::new(80_000, None);

        link.prefer_bitrate(80_000);

        let unchanged = link.take_bitrate_change();

        link.prefer_bitrate(50_000);

        assert_eq!(unchanged, None);
        assert_eq!(link.take_bitrate_change(), Some(50_000));
        assert_eq!(link.take_bitrate_change(), None);
        assert_eq!(link.preferred_bitrate(), 50_000);
    }

    #[test]
    fn a_request_beyond_the_protocol_is_clamped_into_it() {
        let link = LiveLink::new(80_000, None);

        link.request_resolution(Some(Resolution::new(0, u32::MAX)));

        assert_eq!(
            link.requested_resolution(),
            Some(Resolution::new(1, StreamDescription::MAX_DIMENSION))
        );
    }
}
