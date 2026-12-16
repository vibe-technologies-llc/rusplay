use std::{sync::Arc, time::Instant};

use parking_lot::{Mutex, MutexGuard};
use rusplay_core::Resolution;
use rusplay_net::{ControlChannel, NetError, Transport};
use rusplay_protocol::{ControlMessage, QualityReport, StreamDescription};

use crate::{
    HostError,
    link::ClientLink,
    quality::{QualityEvent, QualitySink},
};

#[derive(Debug, Default)]
struct Announcement {
    latest: Option<StreamDescription>,
    unsent: bool,
    rejected: Option<Resolution>,
}

#[derive(Debug)]
pub(crate) struct ControlOutbox {
    channel: Mutex<ControlChannel>,
    announcement: Mutex<Announcement>,
    transport: Arc<Transport>,
    client: Arc<ClientLink>,
}

impl ControlOutbox {
    pub(crate) fn new(
        channel: ControlChannel,
        transport: Arc<Transport>,
        client: Arc<ClientLink>,
    ) -> Self {
        Self {
            channel: Mutex::new(channel),
            announcement: Mutex::new(Announcement::default()),
            transport,
            client,
        }
    }

    pub(crate) fn channel(&self) -> MutexGuard<'_, ControlChannel> {
        self.channel.lock()
    }

    pub(crate) fn flush(&self) -> Result<(), HostError> {
        self.channel
            .lock()
            .flush(&self.transport, self.client.address())?;

        Ok(())
    }

    pub(crate) fn reset(&self) {
        self.channel.lock().reset();

        let mut announcement = self.announcement.lock();

        announcement.unsent = false;
        announcement.rejected = None;
    }

    pub(crate) fn resend_announcement(&self, now: Instant) -> Result<(), HostError> {
        let mut announcement = self.announcement.lock();

        announcement.unsent = announcement.latest.is_some();
        drop(announcement);

        self.send_announcement(now)
    }

    pub(crate) fn announce(&self, description: StreamDescription) -> Result<(), HostError> {
        let mut announcement = self.announcement.lock();

        announcement.latest = Some(description);
        announcement.unsent = true;
        drop(announcement);

        self.send_announcement(Instant::now())
    }

    pub(crate) fn reannounce(&self, lost: &StreamDescription) {
        let mut announcement = self.announcement.lock();

        if announcement.latest.as_ref() == Some(lost) {
            announcement.unsent = true;
        }
    }

    pub(crate) fn reject_resolution(&self, requested: Resolution) -> Result<(), HostError> {
        self.announcement.lock().rejected = Some(requested);

        self.send_announcement(Instant::now())
    }

    pub(crate) fn send_announcement(&self, now: Instant) -> Result<(), HostError> {
        let mut announcement = self.announcement.lock();

        let description = announcement.latest.filter(|_| announcement.unsent);

        if description.is_none() && announcement.rejected.is_none() {
            return Ok(());
        }

        let mut channel = self.channel.lock();

        if let Some(requested) = announcement.rejected {
            match channel.send(ControlMessage::ResolutionRejected { requested }, now) {
                Ok(_) => announcement.rejected = None,
                Err(NetError::ControlWindowFull { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }

        if let Some(description) = description {
            match channel.send(ControlMessage::StreamFormat(description), now) {
                Ok(_) => announcement.unsent = false,
                Err(NetError::ControlWindowFull { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }

        drop(announcement);

        channel.flush(&self.transport, self.client.address())?;

        Ok(())
    }
}

impl QualitySink for ControlOutbox {
    fn deliver(&self, event: QualityEvent) {
        let message = match event {
            QualityEvent::Report { frame, score } => {
                ControlMessage::QualityReport(QualityReport::new(frame, &score))
            }

            QualityEvent::Unavailable(reason) => ControlMessage::QualityUnavailable { reason },
        };

        let mut channel = self.channel.lock();

        if channel.send(message, Instant::now()).is_ok() {
            channel.flush(&self.transport, self.client.address()).ok();
        }
    }
}
