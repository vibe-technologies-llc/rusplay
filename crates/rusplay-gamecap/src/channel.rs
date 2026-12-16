use std::{
    fs,
    io::{self, IoSlice, IoSliceMut},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt},
    },
    path::Path,
    time::Duration,
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    net::{
        AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
        SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketAddrUnix, SocketFlags,
        SocketType, accept_with, bind, connect, listen, recvmsg, sendmsg, socket_with,
        sockopt::socket_peercred,
    },
    process::getuid,
};

use crate::{GamecapError, HostMessage, LayerMessage, MAX_MESSAGE_LEN, SocketAddress};

const LISTEN_BACKLOG: i32 = 4;

pub fn default_socket_address() -> SocketAddress {
    SocketAddress::from_env_or_user(getuid().as_raw())
}

fn seqpacket() -> Result<OwnedFd, GamecapError> {
    socket_with(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )
    .map_err(|errno| GamecapError::Socket(errno.into()))
}

fn unix_address(address: &SocketAddress) -> Result<SocketAddrUnix, GamecapError> {
    match address {
        SocketAddress::Abstract(name) => SocketAddrUnix::new_abstract_name(name),
        SocketAddress::Path(path) => SocketAddrUnix::new(path.as_path()),
    }
    .map_err(|errno| GamecapError::AddressTooLong {
        address: address.clone(),
        source: errno.into(),
    })
}

fn wait_readable(fd: BorrowedFd<'_>, timeout: Duration) -> Result<bool, GamecapError> {
    Ok(wait_any(&[fd], timeout)?.first().copied().unwrap_or(false))
}

pub fn wait_any(fds: &[BorrowedFd<'_>], timeout: Duration) -> Result<Vec<bool>, GamecapError> {
    let timeout = Timespec {
        tv_sec: i64::try_from(timeout.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(timeout.subsec_nanos()),
    };
    let mut polled: Vec<PollFd<'_>> = fds
        .iter()
        .map(|fd| PollFd::new(fd, PollFlags::IN))
        .collect();

    match poll(&mut polled, Some(&timeout)) {
        Ok(_) => Ok(polled.iter().map(|fd| !fd.revents().is_empty()).collect()),
        Err(Errno::INTR) => Ok(vec![false; fds.len()]),
        Err(errno) => Err(GamecapError::Poll(errno.into())),
    }
}

#[derive(Debug)]
pub struct Received {
    pub len: usize,
    pub fd: Option<OwnedFd>,
}

#[derive(Debug)]
pub struct Channel {
    fd: OwnedFd,
}

impl Channel {
    pub fn connect(address: &SocketAddress) -> Result<Self, GamecapError> {
        let fd = seqpacket()?;

        connect(&fd, &unix_address(address)?).map_err(|errno| GamecapError::Connect {
            address: address.clone(),
            source: errno.into(),
        })?;

        Ok(Self { fd })
    }

    pub fn pair() -> Result<(Self, Self), GamecapError> {
        let (left, right) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )
        .map_err(|errno| GamecapError::Socket(errno.into()))?;

        Ok((Self { fd: left }, Self { fd: right }))
    }

    pub fn peer_uid(&self) -> Result<u32, GamecapError> {
        socket_peercred(&self.fd)
            .map(|credentials| credentials.uid.as_raw())
            .map_err(|errno| GamecapError::Credentials(errno.into()))
    }

    pub fn require_same_user(&self) -> Result<(), GamecapError> {
        let expected = getuid().as_raw();
        let found = self.peer_uid()?;

        if found == expected {
            Ok(())
        } else {
            Err(GamecapError::ForeignPeer { expected, found })
        }
    }

    pub fn send(&self, bytes: &[u8], fd: Option<BorrowedFd<'_>>) -> Result<(), GamecapError> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];

        let mut ancillary = SendAncillaryBuffer::new(&mut space);
        let fds = fd.map(|fd| [fd]);

        if let Some(fds) = &fds {
            ancillary.push(SendAncillaryMessage::ScmRights(fds));
        }

        match sendmsg(
            &self.fd,
            &[IoSlice::new(bytes)],
            &mut ancillary,
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
        ) {
            Ok(_) => Ok(()),
            Err(Errno::AGAIN) => Err(GamecapError::ChannelFull),
            Err(errno) => Err(GamecapError::Send(errno.into())),
        }
    }

    pub fn send_layer(
        &self,
        message: &LayerMessage,
        fd: Option<BorrowedFd<'_>>,
    ) -> Result<(), GamecapError> {
        self.send(&message.encode()?, fd)
    }

    pub fn send_host(&self, message: &HostMessage) -> Result<(), GamecapError> {
        self.send(&message.encode()?, None)
    }

    pub fn wait_readable(&self, timeout: Duration) -> Result<bool, GamecapError> {
        wait_readable(self.fd.as_fd(), timeout)
    }

    pub fn receive(
        &self,
        buffer: &mut [u8; MAX_MESSAGE_LEN],
    ) -> Result<Option<Received>, GamecapError> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];

        let mut ancillary = RecvAncillaryBuffer::new(&mut space);

        let result = loop {
            match recvmsg(
                &self.fd,
                &mut [IoSliceMut::new(buffer)],
                &mut ancillary,
                RecvFlags::CMSG_CLOEXEC,
            ) {
                Err(Errno::INTR) => {}
                other => break other.map_err(|errno| GamecapError::Receive(errno.into()))?,
            }
        };

        let mut fds = Vec::new();

        for message in ancillary.drain() {
            if let RecvAncillaryMessage::ScmRights(received) = message {
                fds.extend(received);
            }
        }

        if result.flags.contains(ReturnFlags::TRUNC) {
            return Err(GamecapError::MessageTruncated);
        }

        if result.flags.contains(ReturnFlags::CTRUNC) || fds.len() > 1 {
            return Err(GamecapError::DescriptorsTruncated);
        }

        if result.bytes == 0 {
            return Ok(None);
        }

        Ok(Some(Received {
            len: result.bytes,
            fd: fds.pop(),
        }))
    }
}

impl AsFd for Channel {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

#[derive(Debug)]
pub struct Listener {
    fd: OwnedFd,
    address: SocketAddress,
    inode: Option<(u64, u64)>,
}

impl Listener {
    pub fn bind(address: &SocketAddress) -> Result<Self, GamecapError> {
        if let Some(path) = address.path() {
            prepare_path(path)?;
        }

        let fd = seqpacket()?;

        match bind(&fd, &unix_address(address)?) {
            Ok(()) => {}

            Err(Errno::ADDRINUSE) if address.path().is_none() => {
                return Err(GamecapError::SocketInUse {
                    address: address.clone(),
                });
            }

            Err(errno) => {
                return Err(GamecapError::Bind {
                    address: address.clone(),
                    source: errno.into(),
                });
            }
        }

        listen(&fd, LISTEN_BACKLOG).map_err(|errno| GamecapError::Listen {
            address: address.clone(),
            source: errno.into(),
        })?;

        let inode = match address.path() {
            Some(path) => {
                let metadata = fs::symlink_metadata(path).map_err(|source| GamecapError::Bind {
                    address: address.clone(),
                    source,
                })?;

                Some((metadata.dev(), metadata.ino()))
            }

            None => None,
        };

        Ok(Self {
            fd,
            address: address.clone(),
            inode,
        })
    }

    pub fn address(&self) -> &SocketAddress {
        &self.address
    }

    pub fn wait_readable(&self, timeout: Duration) -> Result<bool, GamecapError> {
        wait_readable(self.fd.as_fd(), timeout)
    }

    pub fn accept(&self) -> Result<Channel, GamecapError> {
        let fd = accept_with(&self.fd, SocketFlags::CLOEXEC)
            .map_err(|errno| GamecapError::Accept(errno.into()))?;

        Ok(Channel { fd })
    }
}

impl AsFd for Listener {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let (Some(path), Some(inode)) = (self.address.path(), self.inode) else {
            return;
        };

        let ours = fs::symlink_metadata(path)
            .is_ok_and(|metadata| (metadata.dev(), metadata.ino()) == inode);

        if ours {
            let _ = fs::remove_file(path);
        }
    }
}

fn prepare_path(path: &Path) -> Result<(), GamecapError> {
    if let Some(parent) = path.parent().filter(|parent| !parent.exists()) {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(|source| GamecapError::CreateDirectory {
                path: parent.to_path_buf(),
                source,
            })?;
    }

    remove_stale(path)
}

fn remove_stale(path: &Path) -> Result<(), GamecapError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),

        Err(source) => {
            return Err(GamecapError::StaleSocket {
                path: path.to_path_buf(),
                source,
            });
        }
    };

    if !metadata.file_type().is_socket() {
        return Err(GamecapError::StaleSocket {
            path: path.to_path_buf(),
            source: io::Error::from(io::ErrorKind::AlreadyExists),
        });
    }

    let address = SocketAddress::Path(path.to_path_buf());

    if Channel::connect(&address).is_ok() {
        return Err(GamecapError::SocketInUse { address });
    }

    fs::remove_file(path).map_err(|source| GamecapError::StaleSocket {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::{io::Write, os::fd::AsRawFd};

    use super::*;
    use crate::FrameReady;

    #[test]
    fn a_message_and_its_descriptor_cross_the_socket() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested").join("game.sock");
        let address = SocketAddress::Path(path.clone());
        let listener = Listener::bind(&address).unwrap();

        let layer = Channel::connect(&address).unwrap();
        let host = listener.accept().unwrap();

        let mut file = tempfile::tempfile().unwrap();

        file.write_all(b"frame").unwrap();

        let message = LayerMessage::Frame(FrameReady {
            generation: 2,
            slot: 1,
            sequence: 9,
        });

        layer.send_layer(&message, Some(file.as_fd())).unwrap();

        let mut buffer = [0; MAX_MESSAGE_LEN];

        let received = host.receive(&mut buffer).unwrap().unwrap();
        let fd = received.fd.unwrap();
        let mode = fs::metadata(path.parent().unwrap()).unwrap().mode();

        assert_eq!(
            LayerMessage::decode(&buffer[..received.len]).unwrap(),
            message
        );
        assert_ne!(fd.as_raw_fd(), file.as_raw_fd());
        assert_eq!(
            fs::read(format!("/proc/self/fd/{}", fd.as_raw_fd())).unwrap(),
            b"frame"
        );
        assert_eq!(mode & 0o777, 0o700);

        host.require_same_user().unwrap();
    }

    #[test]
    fn a_closed_peer_reads_as_the_end() {
        let (left, right) = Channel::pair().unwrap();

        drop(left);

        let mut buffer = [0; MAX_MESSAGE_LEN];

        assert!(right.wait_readable(Duration::from_secs(1)).unwrap());
        assert!(right.receive(&mut buffer).unwrap().is_none());
    }

    #[test]
    fn a_stale_socket_is_replaced_and_a_live_one_refused() {
        let directory = tempfile::tempdir().unwrap();
        let address = SocketAddress::Path(directory.path().join("game.sock"));

        let abandoned = seqpacket().unwrap();

        bind(&abandoned, &unix_address(&address).unwrap()).unwrap();
        drop(abandoned);

        let replaced = Listener::bind(&address).unwrap();
        let refused = Listener::bind(&address);

        assert!(Channel::connect(replaced.address()).is_ok());
        assert!(matches!(refused, Err(GamecapError::SocketInUse { .. })));
    }

    #[test]
    fn the_socket_file_goes_with_its_listener() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("game.sock");

        let listener = Listener::bind(&SocketAddress::Path(path.clone())).unwrap();
        let existed = path.exists();

        drop(listener);

        assert!(existed);
        assert!(!path.exists());
    }

    #[test]
    fn an_abstract_socket_needs_no_file_and_refuses_a_second_host() {
        let name = format!("rusplay-gamecap-test-{}", std::process::id());
        let address = SocketAddress::Abstract(name.into_bytes());

        let listener = Listener::bind(&address).unwrap();
        let refused = Listener::bind(&address);

        let layer = Channel::connect(&address).unwrap();
        let host = listener.accept().unwrap();

        assert!(matches!(refused, Err(GamecapError::SocketInUse { .. })));

        layer.require_same_user().unwrap();
        host.require_same_user().unwrap();

        drop(listener);

        assert!(Listener::bind(&address).is_ok());
    }

    #[test]
    fn a_full_peer_reports_back_pressure_instead_of_blocking() {
        let (left, _right) = Channel::pair().unwrap();
        let bytes = [0; 512];

        let outcome = (0..100_000)
            .map(|_| left.send(&bytes, None))
            .find(Result::is_err);

        assert!(matches!(outcome, Some(Err(GamecapError::ChannelFull))));
    }
}
