use std::{
    io::{self, IoSlice},
    net::{SocketAddr, UdpSocket},
};

use super::{RecvBatch, TRUNCATION_PROBE};
use crate::{NetError, Transport};

enum Received {
    Datagram { length: usize, source: SocketAddr },
    Skipped,
    Drained,
}

impl Transport {
    pub(super) fn send_wire(
        &self,
        wire: &[[IoSlice<'_>; 2]],
        peer: SocketAddr,
    ) -> Result<usize, NetError> {
        let mut joined = Vec::new();
        let mut sent = 0;

        for [head, tail] in wire {
            let datagram: &[u8] = if tail.is_empty() {
                head
            } else {
                joined.clear();
                joined.extend_from_slice(head);
                joined.extend_from_slice(tail);
                &joined
            };

            match self.socket().send_to(datagram, peer) {
                Ok(_) => sent += 1,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) if sent > 0 => break,
                Err(source) => return Err(NetError::Send { peer, source }),
            }
        }

        Ok(sent)
    }

    pub fn recv_batch(&self, batch: &mut RecvBatch) -> Result<usize, NetError> {
        batch.filled = 0;

        while batch.filled < batch.capacity() {
            if batch.filled > 0 && pending_bytes(self.socket()).map_err(NetError::Receive)? == 0 {
                break;
            }

            let index = batch.filled;

            match receive_one(self.socket(), &mut batch.buffers[index])? {
                Received::Datagram { length, source } => {
                    let capacity = batch.buffers[index].len() - TRUNCATION_PROBE;

                    batch.lengths[index] = if length > capacity {
                        0
                    } else {
                        batch.sources[index] = source;
                        self.unseal(&mut batch.buffers[index], length).unwrap_or(0)
                    };
                    batch.filled += 1;
                }

                Received::Skipped => {}
                Received::Drained => break,
            }
        }

        Ok(batch.iter().count())
    }
}

fn receive_one(socket: &UdpSocket, buffer: &mut [u8]) -> Result<Received, NetError> {
    match socket.recv_from(buffer) {
        Ok((length, source)) => Ok(Received::Datagram { length, source }),

        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            Ok(Received::Drained)
        }

        Err(error) if is_skippable(&error) => Ok(Received::Skipped),
        Err(error) => Err(NetError::Receive(error)),
    }
}

#[cfg(unix)]
fn pending_bytes(socket: &UdpSocket) -> io::Result<usize> {
    rustix::io::ioctl_fionread(socket)
        .map(|bytes| usize::try_from(bytes).unwrap_or(usize::MAX))
        .map_err(io::Error::from)
}

#[cfg(windows)]
fn pending_bytes(socket: &UdpSocket) -> io::Result<usize> {
    use std::os::windows::io::AsRawSocket;

    use windows_sys::Win32::Networking::WinSock::{FIONREAD, SOCKET, SOCKET_ERROR, ioctlsocket};

    let mut bytes = 0_u32;
    let handle = SOCKET::try_from(socket.as_raw_socket()).unwrap_or(SOCKET::MAX);

    let status = unsafe { ioctlsocket(handle, FIONREAD, &raw mut bytes) };

    if status == SOCKET_ERROR {
        return Err(io::Error::last_os_error());
    }

    Ok(usize::try_from(bytes).unwrap_or(usize::MAX))
}

#[cfg(windows)]
fn is_skippable(error: &io::Error) -> bool {
    use windows_sys::Win32::Networking::WinSock::WSAEMSGSIZE;

    error.raw_os_error() == Some(WSAEMSGSIZE) || error.kind() == io::ErrorKind::ConnectionReset
}

#[cfg(not(windows))]
fn is_skippable(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::ConnectionReset
}
