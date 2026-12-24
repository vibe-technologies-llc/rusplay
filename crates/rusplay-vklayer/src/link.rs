use std::{
    fs,
    os::fd::BorrowedFd,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

use parking_lot::Mutex;
use rusplay_gamecap::{
    Channel, GamecapError, Hello, HostMessage, LayerMessage, MAX_MESSAGE_LEN,
    OLDEST_PROTOCOL_VERSION, PROTOCOL_VERSION, SocketAddress, default_socket_address,
};

pub(crate) const SLOT_FREE: u8 = 0;
pub(crate) const SLOT_HELD: u8 = 1;

const RECONNECT_INTERVAL: Duration = Duration::from_secs(1);
const READ_WAIT: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub(crate) struct HostFormats {
    pub connection: u64,
    pub version: u16,
    formats: Vec<(u32, Vec<u64>)>,
}

impl HostFormats {
    pub(crate) fn modifiers(&self, fourcc: u32) -> Option<&[u64]> {
        self.formats
            .iter()
            .find(|(candidate, _)| *candidate == fourcc)
            .map(|(_, modifiers)| modifiers.as_slice())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    Accepted,
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NextHello {
    version: u16,
    waits: bool,
}

fn next_hello(spoken: u16, ended: Ended) -> NextHello {
    match ended {
        Ended::Refused if spoken > OLDEST_PROTOCOL_VERSION => NextHello {
            version: spoken - 1,
            waits: false,
        },

        Ended::Refused => NextHello {
            version: PROTOCOL_VERSION,
            waits: true,
        },

        Ended::Accepted => NextHello {
            version: PROTOCOL_VERSION,
            waits: false,
        },
    }
}

pub(crate) type SlotStates = Arc<[AtomicU8]>;

#[derive(Default)]
pub(crate) struct Link {
    channel: Mutex<Option<Arc<Channel>>>,
    connection: AtomicU64,
    formats: Mutex<Option<Arc<HostFormats>>>,
    slots: Mutex<Vec<(u32, SlotStates)>>,
    sequence: AtomicU64,
}

static LINK: OnceLock<Arc<Link>> = OnceLock::new();

pub(crate) fn link() -> &'static Arc<Link> {
    LINK.get_or_init(|| {
        let link = Arc::new(Link::default());
        let worker = Arc::clone(&link);

        let spawned = thread::Builder::new()
            .name("rusplay-gamecap".into())
            .spawn(move || worker.run());

        if let Err(error) = spawned {
            eprintln!("rusplay game capture: cannot start its thread: {error}");
        }
        link
    })
}

impl Link {
    pub(crate) fn ready(&self) -> Option<Arc<HostFormats>> {
        self.formats.lock().clone()
    }

    pub(crate) fn next_sequence(&self) -> u64 {
        self.sequence.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn send(
        &self,
        message: &LayerMessage,
        fd: Option<BorrowedFd<'_>>,
    ) -> Result<(), GamecapError> {
        let Some(channel) = self.channel.lock().clone() else {
            return Err(GamecapError::ChannelFull);
        };

        channel.send_layer(message, fd)
    }

    pub(crate) fn register(&self, generation: u32, states: SlotStates) {
        self.slots.lock().push((generation, states));
    }

    pub(crate) fn unregister(&self, generation: u32) {
        self.slots
            .lock()
            .retain(|(candidate, _)| *candidate != generation);
    }

    fn release(&self, generation: u32, slot: u8) {
        let slots = self.slots.lock();

        let state = slots
            .iter()
            .find(|(candidate, _)| *candidate == generation)
            .and_then(|(_, states)| states.get(usize::from(slot)));

        if let Some(state) = state {
            state.store(SLOT_FREE, Ordering::Release);
        }
    }

    fn release_all(&self) {
        for (_, states) in self.slots.lock().iter() {
            for state in states.iter() {
                state.store(SLOT_FREE, Ordering::Release);
            }
        }
    }

    fn run(&self) {
        let mut version = PROTOCOL_VERSION;

        loop {
            let address = default_socket_address();

            match Channel::connect(&address) {
                Ok(channel) if channel.require_same_user().is_ok() => {
                    let next = next_hello(version, self.serve(&address, channel, version));

                    version = next.version;

                    if next.waits {
                        thread::sleep(RECONNECT_INTERVAL);
                    }
                }

                Ok(_) | Err(_) => thread::sleep(RECONNECT_INTERVAL),
            }
        }
    }

    fn serve(&self, address: &SocketAddress, channel: Channel, version: u16) -> Ended {
        let hello = LayerMessage::Hello(Hello {
            version,
            pid: std::process::id(),
            name: process_name(),
        });

        if let Err(error) = channel.send_layer(&hello, None) {
            eprintln!("rusplay game capture: cannot greet {address}: {error}");
            thread::sleep(RECONNECT_INTERVAL);
            return Ended::Accepted;
        }

        let channel = Arc::new(channel);
        let connection = self.connection.fetch_add(1, Ordering::AcqRel) + 1;

        *self.channel.lock() = Some(Arc::clone(&channel));

        let mut ended = Ended::Refused;
        let mut pending = Vec::new();
        let mut buffer = [0; MAX_MESSAGE_LEN];

        loop {
            match channel.wait_readable(READ_WAIT) {
                Ok(false) => continue,
                Ok(true) => {}
                Err(_) => break,
            }

            let Ok(Some(received)) = channel.receive(&mut buffer) else {
                break;
            };

            let Some(bytes) = buffer.get(..received.len) else {
                break;
            };

            match HostMessage::decode(bytes) {
                Ok(HostMessage::Formats { fourcc, modifiers }) => pending.push((fourcc, modifiers)),

                Ok(HostMessage::Ready) => {
                    ended = Ended::Accepted;
                    *self.formats.lock() = Some(Arc::new(HostFormats {
                        connection,
                        version,
                        formats: std::mem::take(&mut pending),
                    }));
                }

                Ok(HostMessage::Release { generation, slot }) => self.release(generation, slot),
                Err(_) => break,
            }
        }

        *self.channel.lock() = None;
        *self.formats.lock() = None;
        self.release_all();
        ended
    }
}

fn process_name() -> String {
    fs::read_to_string("/proc/self/comm")
        .map_or_else(|_| String::new(), |name| name.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_that_refuses_the_newest_version_is_offered_the_older_ones() {
        let first_retry = next_hello(PROTOCOL_VERSION, Ended::Refused);
        let exhausted = next_hello(OLDEST_PROTOCOL_VERSION, Ended::Refused);

        assert_eq!(
            first_retry,
            NextHello {
                version: PROTOCOL_VERSION - 1,
                waits: false
            }
        );
        assert_eq!(
            exhausted,
            NextHello {
                version: PROTOCOL_VERSION,
                waits: true
            }
        );
    }

    #[test]
    fn a_host_that_went_away_may_come_back_newer() {
        let next = next_hello(OLDEST_PROTOCOL_VERSION, Ended::Accepted);

        assert_eq!(next.version, PROTOCOL_VERSION);
        assert!(!next.waits);
    }
}
