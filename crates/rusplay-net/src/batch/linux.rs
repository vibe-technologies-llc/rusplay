use std::{
    fmt,
    io::{self, IoSlice},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    os::fd::AsRawFd,
    ptr,
};

use rustix::{
    io::Errno,
    net::{MMsgHdr, SendAncillaryBuffer, SendFlags, addr::SocketAddrArg, sendmmsg},
};

use super::{MAX_DATAGRAMS_PER_CALL, RecvBatch};
use crate::{NetError, Transport};

const SOCKADDR_LEN: usize = 28;
const SOCKADDR_LEN_C: libc::socklen_t = 28;

pub(super) struct ReceiveCall {
    names: Vec<[u8; SOCKADDR_LEN]>,
    iovecs: Vec<libc::iovec>,
    headers: Vec<libc::mmsghdr>,
}

impl fmt::Debug for ReceiveCall {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReceiveCall")
            .field("slots", &self.names.len())
            .finish_non_exhaustive()
    }
}

impl ReceiveCall {
    pub(super) fn new(datagrams: usize) -> Self {
        let empty_iovec = libc::iovec {
            iov_base: ptr::null_mut(),
            iov_len: 0,
        };
        let empty_header = libc::mmsghdr {
            msg_hdr: libc::msghdr {
                msg_name: ptr::null_mut(),
                msg_namelen: 0,
                msg_iov: ptr::null_mut(),
                msg_iovlen: 0,
                msg_control: ptr::null_mut(),
                msg_controllen: 0,
                msg_flags: 0,
            },
            msg_len: 0,
        };

        Self {
            names: vec![[0; SOCKADDR_LEN]; datagrams],
            iovecs: vec![empty_iovec; datagrams],
            headers: vec![empty_header; datagrams],
        }
    }

    fn arm(&mut self, buffers: &mut [Vec<u8>]) {
        let slots = self
            .names
            .iter_mut()
            .zip(self.iovecs.iter_mut())
            .zip(self.headers.iter_mut())
            .zip(buffers);

        for (((name, iovec), header), buffer) in slots {
            iovec.iov_base = buffer.as_mut_ptr().cast();
            iovec.iov_len = buffer.len();
            header.msg_hdr.msg_name = ptr::from_mut(name).cast();
            header.msg_hdr.msg_namelen = SOCKADDR_LEN_C;
            header.msg_hdr.msg_iov = ptr::from_mut(iovec);
            header.msg_hdr.msg_iovlen = 1;
            header.msg_hdr.msg_flags = 0;
            header.msg_len = 0;
        }
    }
}

impl Transport {
    pub(super) fn send_wire(
        &self,
        wire: &[[IoSlice<'_>; 2]],
        peer: SocketAddr,
    ) -> Result<usize, NetError> {
        let address = peer.as_any();
        let mut sent = 0;

        while sent < wire.len() {
            let chunk = &wire[sent..wire.len().min(sent + MAX_DATAGRAMS_PER_CALL)];
            let mut controls: [SendAncillaryBuffer<'_, '_, '_>; MAX_DATAGRAMS_PER_CALL] =
                std::array::from_fn(|_| SendAncillaryBuffer::default());

            let mut controls = controls.iter_mut();

            let mut messages: [MMsgHdr<'_>; MAX_DATAGRAMS_PER_CALL] =
                std::array::from_fn(|index| {
                    MMsgHdr::new_with_addr(
                        &address,
                        &chunk[index.min(chunk.len() - 1)],
                        controls.next().unwrap(),
                    )
                });

            match sendmmsg(
                self.socket(),
                &mut messages[..chunk.len()],
                SendFlags::DONTWAIT,
            ) {
                Ok(0) | Err(Errno::AGAIN) => break,
                Ok(count) => sent += count,
                Err(_) if sent > 0 => break,

                Err(errno) => {
                    return Err(NetError::Send {
                        peer,
                        source: errno.into(),
                    });
                }
            }
        }

        Ok(sent)
    }

    pub fn recv_batch(&self, batch: &mut RecvBatch) -> Result<usize, NetError> {
        batch.filled = 0;

        if batch.capacity() == 0 {
            return Ok(0);
        }

        batch.call.arm(&mut batch.buffers);

        let headers = &mut batch.call.headers;
        let count = libc::c_uint::try_from(headers.len()).unwrap_or(libc::c_uint::MAX);

        let received = unsafe {
            libc::recvmmsg(
                self.socket().as_raw_fd(),
                headers.as_mut_ptr(),
                count,
                libc::MSG_WAITFORONE,
                ptr::null_mut(),
            )
        };

        if received < 0 {
            let error = io::Error::last_os_error();

            return if error.kind() == io::ErrorKind::WouldBlock {
                Ok(0)
            } else {
                Err(NetError::Receive(error))
            };
        }

        let received = usize::try_from(received).unwrap_or(0);

        for index in 0..received {
            let header = &batch.call.headers[index];
            let truncated = header.msg_hdr.msg_flags & libc::MSG_TRUNC != 0;
            let length_received = header.msg_len as usize;
            let source = parse_sockaddr(&batch.call.names[index][..]);

            let length = match (truncated, source) {
                (false, Some(source)) => {
                    batch.sources[index] = source;
                    self.unseal(&mut batch.buffers[index], length_received)
                }

                _ => None,
            };

            batch.lengths[index] = length.unwrap_or(0);
        }

        batch.filled = received;

        Ok(batch.iter().count())
    }
}

fn parse_sockaddr(bytes: &[u8]) -> Option<SocketAddr> {
    let family = i32::from(u16::from_ne_bytes([bytes[0], bytes[1]]));
    let port = u16::from_be_bytes([bytes[2], bytes[3]]);

    if family == libc::AF_INET {
        let octets: [u8; 4] = bytes[4..8].try_into().ok()?;

        return Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(octets)), port));
    }

    if family == libc::AF_INET6 {
        let flow_info = u32::from_be_bytes(bytes[4..8].try_into().ok()?);
        let octets: [u8; 16] = bytes[8..24].try_into().ok()?;
        let scope_id = u32::from_ne_bytes(bytes[24..28].try_into().ok()?);

        return Some(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::from(octets),
            port,
            flow_info,
            scope_id,
        )));
    }

    None
}
