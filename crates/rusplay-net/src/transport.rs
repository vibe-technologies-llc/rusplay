use std::{
    borrow::Cow,
    io,
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use parking_lot::{Mutex, RwLock};
use rusplay_config::NetworkConfig;
use rusplay_protocol::PacketHeader;
use socket2::{Domain, Protocol, SockRef, Socket, Type};

use crate::{
    NetError,
    session::{SEALED_OVERHEAD, SessionCipher, SessionKeys, requires_sealing},
};

const IPV4_UDP_OVERHEAD: usize = 28;
const IPV6_UDP_OVERHEAD: usize = 48;
const ECN_BITS: u32 = 2;

pub fn max_datagram_len(mtu: u16, peer: &SocketAddr) -> usize {
    let overhead = if peer.is_ipv6() {
        IPV6_UDP_OVERHEAD
    } else {
        IPV4_UDP_OVERHEAD
    };

    usize::from(mtu).saturating_sub(overhead)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportOptions {
    pub mtu: u16,
    pub socket_buffer_bytes: u32,
    pub dscp: u8,
}

impl Default for TransportOptions {
    fn default() -> Self {
        Self::from(&NetworkConfig::default())
    }
}

impl From<&NetworkConfig> for TransportOptions {
    fn from(config: &NetworkConfig) -> Self {
        Self {
            mtu: config.mtu,
            socket_buffer_bytes: config.socket_buffer_bytes,
            dscp: config.dscp,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SocketBuffers {
    pub send_bytes: usize,
    pub receive_bytes: usize,
}

#[derive(Debug)]
pub struct Transport {
    socket: UdpSocket,
    mtu: u16,
    session: RwLock<Option<Arc<SessionCipher>>>,
    rejected: AtomicU64,
    read_timeout: Mutex<Option<Duration>>,
    dscp_refusals: Vec<NetError>,
}

pub(crate) fn seal_with<'a>(
    cipher: Option<&SessionCipher>,
    datagram: &'a [u8],
) -> Result<Cow<'a, [u8]>, NetError> {
    let Some(cipher) = cipher else {
        return Ok(Cow::Borrowed(datagram));
    };

    let header = PacketHeader::read(datagram)?;

    if !requires_sealing(header.stream) {
        return Ok(Cow::Borrowed(datagram));
    }

    cipher.seal(datagram).map(Cow::Owned)
}

fn bind_dual_stack(addr: SocketAddr) -> Result<UdpSocket, NetError> {
    let bind_error = |source| NetError::Bind { addr, source };
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))
        .map_err(bind_error)?;

    if addr.is_ipv6() {
        socket
            .set_only_v6(false)
            .map_err(|source| NetError::DualStack { addr, source })?;
    }

    socket.bind(&addr.into()).map_err(bind_error)?;

    Ok(socket.into())
}

fn serves_ipv4(addr: SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(_) => true,
        IpAddr::V6(ip) => ip.is_unspecified() || ip.to_ipv4_mapped().is_some(),
    }
}

fn serves_ipv6(addr: SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(_) => false,
        IpAddr::V6(ip) => ip.to_ipv4_mapped().is_none(),
    }
}

fn mark_ipv4(socket: &SockRef<'_>, dscp: u8) -> Result<(), NetError> {
    socket
        .set_tos_v4(u32::from(dscp) << ECN_BITS)
        .map_err(|source| NetError::DscpIpv4 { dscp, source })
}

#[cfg(unix)]
fn mark_ipv6(socket: &SockRef<'_>, dscp: u8) -> Result<(), NetError> {
    socket
        .set_tclass_v6(u32::from(dscp) << ECN_BITS)
        .map_err(|source| NetError::DscpIpv6 { dscp, source })
}

#[cfg(not(unix))]
fn mark_ipv6(_: &SockRef<'_>, dscp: u8) -> Result<(), NetError> {
    Err(NetError::DscpIpv6Unsupported { dscp })
}

fn mark_packets(socket: &UdpSocket, addr: SocketAddr, dscp: u8) -> Vec<NetError> {
    if dscp == 0 {
        return Vec::new();
    }

    let socket = SockRef::from(socket);
    let ipv4 = serves_ipv4(addr).then(|| mark_ipv4(&socket, dscp));
    let ipv6 = serves_ipv6(addr).then(|| mark_ipv6(&socket, dscp));

    [ipv4, ipv6]
        .into_iter()
        .flatten()
        .filter_map(Result::err)
        .collect()
}

impl Transport {
    pub fn bind(addr: SocketAddr, options: TransportOptions) -> Result<Self, NetError> {
        let socket = bind_dual_stack(addr)?;

        if options.socket_buffer_bytes > 0 {
            let requested = options.socket_buffer_bytes as usize;

            let options = SockRef::from(&socket);

            options
                .set_send_buffer_size(requested)
                .map_err(|source| NetError::SendBufferSize { requested, source })?;
            options
                .set_recv_buffer_size(requested)
                .map_err(|source| NetError::ReceiveBufferSize { requested, source })?;
        }

        let dscp_refusals = mark_packets(&socket, addr, options.dscp);

        Ok(Self {
            socket,
            mtu: options.mtu,
            session: RwLock::new(None),
            rejected: AtomicU64::new(0),
            read_timeout: Mutex::new(None),
            dscp_refusals,
        })
    }

    pub fn dscp_refusals(&self) -> &[NetError] {
        &self.dscp_refusals
    }

    pub fn socket_buffers(&self) -> Result<SocketBuffers, NetError> {
        let options = SockRef::from(&self.socket);

        Ok(SocketBuffers {
            send_bytes: options
                .send_buffer_size()
                .map_err(NetError::BufferSizeQuery)?,
            receive_bytes: options
                .recv_buffer_size()
                .map_err(NetError::BufferSizeQuery)?,
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, NetError> {
        self.socket.local_addr().map_err(NetError::LocalAddr)
    }

    pub const fn mtu(&self) -> u16 {
        self.mtu
    }

    pub(crate) fn socket(&self) -> &UdpSocket {
        &self.socket
    }

    pub(crate) fn set_read_timeout_cached(&self, timeout: Duration) -> Result<(), NetError> {
        let mut applied = self.read_timeout.lock();

        if *applied == Some(timeout) {
            return Ok(());
        }

        self.socket
            .set_read_timeout(Some(timeout))
            .map_err(NetError::ReadTimeout)?;
        *applied = Some(timeout);

        Ok(())
    }

    pub fn install_session(&self, keys: &SessionKeys) {
        *self.session.write() = Some(Arc::new(SessionCipher::new(keys)));
    }

    pub fn has_session(&self) -> bool {
        self.session.read().is_some()
    }

    pub fn rejected_datagrams(&self) -> u64 {
        self.rejected.load(Ordering::Relaxed)
    }

    pub fn max_datagram_len(&self, peer: &SocketAddr) -> usize {
        let overhead = if self.has_session() {
            SEALED_OVERHEAD
        } else {
            0
        };

        max_datagram_len(self.mtu, peer).saturating_sub(overhead)
    }

    pub(crate) fn current_cipher(&self) -> Option<Arc<SessionCipher>> {
        self.session.read().clone()
    }

    pub(crate) fn seal<'a>(&self, datagram: &'a [u8]) -> Result<Cow<'a, [u8]>, NetError> {
        seal_with(self.current_cipher().as_deref(), datagram)
    }

    pub(crate) fn unseal(&self, buf: &mut [u8], len: usize) -> Option<usize> {
        let Some(cipher) = self.session.read().clone() else {
            return Some(len);
        };

        let datagram = &mut buf[..len];
        let opened = match PacketHeader::read(datagram) {
            Ok(header) if !requires_sealing(header.stream) => Some(len),
            Ok(_) => cipher.open_in_place(datagram).ok(),
            Err(_) => None,
        };

        if opened.is_none() {
            self.rejected.fetch_add(1, Ordering::Relaxed);
        }
        opened
    }

    pub fn send_to(&self, datagram: &[u8], peer: SocketAddr) -> Result<(), NetError> {
        if datagram.len() > self.max_datagram_len(&peer) {
            return Err(NetError::DatagramTooLarge {
                size: datagram.len(),
                mtu: self.mtu,
            });
        }

        self.socket
            .send_to(&self.seal(datagram)?, peer)
            .map(drop)
            .map_err(|source| NetError::Send { peer, source })
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), NetError> {
        self.socket
            .set_nonblocking(nonblocking)
            .map_err(NetError::NonBlocking)
    }

    pub fn try_send_to(&self, datagram: &[u8], peer: SocketAddr) -> Result<bool, NetError> {
        match self.send_to(datagram, peer) {
            Err(NetError::Send { source, .. }) if source.kind() == io::ErrorKind::WouldBlock => {
                Ok(false)
            }

            other => other.map(|()| true),
        }
    }

    pub fn try_recv_from(&self, buf: &mut [u8]) -> Result<Option<(usize, SocketAddr)>, NetError> {
        loop {
            match self.socket.recv_from(buf) {
                Ok((len, from)) => {
                    if let Some(len) = self.unseal(buf, len) {
                        return Ok(Some((len, from)));
                    }
                }

                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(error) => return Err(NetError::Receive(error)),
            }
        }
    }

    pub fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
        loop {
            let (len, from) = self.socket.recv_from(buf).map_err(NetError::Receive)?;

            if let Some(len) = self.unseal(buf, len) {
                return Ok((len, from));
            }
        }
    }

    pub fn recv_from_timeout(
        &self,
        buf: &mut [u8],
        timeout: Duration,
    ) -> Result<Option<(usize, SocketAddr)>, NetError> {
        let deadline = Instant::now() + timeout;

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());

            if remaining.is_zero() {
                return Ok(None);
            }

            self.set_read_timeout_cached(remaining)?;

            match self.socket.recv_from(buf) {
                Ok((len, from)) => {
                    if let Some(len) = self.unseal(buf, len) {
                        return Ok(Some((len, from)));
                    }
                }

                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }

                Err(error) => return Err(NetError::Receive(error)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    const LOOPBACK_V4: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

    #[test]
    fn datagram_budget_leaves_room_for_ip_and_udp_headers() {
        let v6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0);

        assert_eq!(max_datagram_len(1500, &LOOPBACK_V4), 1472);
        assert_eq!(max_datagram_len(1500, &v6), 1452);
        assert_eq!(max_datagram_len(10, &v6), 0);
    }

    fn options(mtu: u16) -> TransportOptions {
        TransportOptions {
            mtu,
            ..TransportOptions::default()
        }
    }

    #[test]
    fn configured_buffer_size_reaches_the_socket() {
        let transport = Transport::bind(
            LOOPBACK_V4,
            TransportOptions {
                socket_buffer_bytes: 65_536,
                ..options(1500)
            },
        )
        .unwrap();

        let buffers = transport.socket_buffers().unwrap();

        assert!(buffers.send_bytes >= 65_536);
        assert!(buffers.receive_bytes >= 65_536);
    }

    #[test]
    fn zero_buffer_size_keeps_the_kernel_default() {
        let default = Transport::bind(LOOPBACK_V4, options(1500)).unwrap();
        let untouched = Transport::bind(
            LOOPBACK_V4,
            TransportOptions {
                socket_buffer_bytes: 0,
                ..options(1500)
            },
        )
        .unwrap();
        let plain = UdpSocket::bind(LOOPBACK_V4).unwrap();

        assert_eq!(
            untouched.socket_buffers().unwrap().receive_bytes,
            SockRef::from(&plain).recv_buffer_size().unwrap()
        );
        assert!(default.socket_buffers().unwrap().receive_bytes > 0);
    }

    #[test]
    fn options_follow_the_network_config() {
        let config = NetworkConfig {
            mtu: 1400,
            socket_buffer_bytes: 123_456,
            dscp: 46,
            ..NetworkConfig::default()
        };

        assert_eq!(
            TransportOptions::from(&config),
            TransportOptions {
                mtu: 1400,
                socket_buffer_bytes: 123_456,
                dscp: 46,
            }
        );
    }

    const EXPEDITED_FORWARDING: u8 = 46;
    #[cfg(unix)]
    const EXPEDITED_FORWARDING_CLASS: u32 = 0xb8;
    const WILDCARD_V6: SocketAddr = SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0);

    fn marked(addr: SocketAddr) -> Transport {
        Transport::bind(
            addr,
            TransportOptions {
                dscp: EXPEDITED_FORWARDING,
                ..options(1500)
            },
        )
        .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn an_ipv4_transport_marks_its_packets_only_when_asked() {
        let plain = Transport::bind(LOOPBACK_V4, options(1500)).unwrap();
        let marked = marked(LOOPBACK_V4);

        let plain_class = SockRef::from(&plain.socket).tos_v4().unwrap();
        let marked_class = SockRef::from(&marked.socket).tos_v4().unwrap();

        assert_eq!(plain_class, 0);
        assert_eq!(marked_class, EXPEDITED_FORWARDING_CLASS);
        assert!(marked.dscp_refusals().is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_dual_stack_transport_marks_ipv4_and_ipv6_packets() {
        let transport = marked(WILDCARD_V6);
        let socket = SockRef::from(&transport.socket);

        assert_eq!(socket.tos_v4().unwrap(), EXPEDITED_FORWARDING_CLASS);
        assert_eq!(socket.tclass_v6().unwrap(), EXPEDITED_FORWARDING_CLASS);
        assert!(transport.dscp_refusals().is_empty());
    }

    #[test]
    fn a_refused_mark_is_a_specific_error_beside_the_accepted_one() {
        let ipv4_only = UdpSocket::bind(LOOPBACK_V4).unwrap();

        let refusals = mark_packets(&ipv4_only, WILDCARD_V6, EXPEDITED_FORWARDING);

        assert!(matches!(
            refusals.as_slice(),
            [NetError::DscpIpv6 { dscp: 46, .. } | NetError::DscpIpv6Unsupported { dscp: 46 }]
        ));
    }

    #[test]
    fn a_marked_transport_still_carries_datagrams() {
        let sender = marked(LOOPBACK_V4);
        let receiver = marked(LOOPBACK_V4);
        let mut buf = [0; 64];

        sender
            .send_to(b"marked", receiver.local_addr().unwrap())
            .unwrap();

        let (len, _) = receiver
            .recv_from_timeout(&mut buf, Duration::from_secs(5))
            .unwrap()
            .unwrap();

        assert_eq!(&buf[..len], b"marked");
    }

    #[test]
    fn each_bind_address_is_marked_for_the_families_it_serves() {
        let mapped = SocketAddr::new(IpAddr::V6(Ipv4Addr::LOCALHOST.to_ipv6_mapped()), 0);
        let loopback_v6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0);

        let families = [LOOPBACK_V4, WILDCARD_V6, mapped, loopback_v6]
            .map(|addr| (serves_ipv4(addr), serves_ipv6(addr)));

        assert_eq!(
            families,
            [(true, false), (true, true), (true, false), (false, true)]
        );
    }

    #[test]
    fn an_ipv6_wildcard_transport_serves_ipv4_peers() {
        let transport = Transport::bind(WILDCARD_V6, options(1500)).unwrap();
        let port = transport.local_addr().unwrap().port();
        let peer = UdpSocket::bind(LOOPBACK_V4).unwrap();

        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        peer.send_to(b"hello", (Ipv4Addr::LOCALHOST, port)).unwrap();

        let mut buf = [0; 64];

        let (len, from) = transport
            .recv_from_timeout(&mut buf, Duration::from_secs(5))
            .unwrap()
            .expect("the ipv4 datagram never reached the ipv6 wildcard socket");

        transport.send_to(b"welcome", from).unwrap();

        let (reply, replier) = peer.recv_from(&mut buf).unwrap();

        assert_eq!(len, 5);
        assert_eq!(from.port(), peer.local_addr().unwrap().port());
        assert_eq!(&buf[..reply], b"welcome");
        assert_eq!(replier.port(), port);
    }

    #[test]
    fn oversized_datagram_is_refused_before_sending() {
        let transport = Transport::bind(LOOPBACK_V4, options(576)).unwrap();
        let peer = transport.local_addr().unwrap();

        let result = transport.send_to(&vec![0; 549], peer);

        assert!(matches!(
            result,
            Err(NetError::DatagramTooLarge {
                size: 549,
                mtu: 576
            })
        ));
    }

    #[test]
    fn datagram_at_the_budget_travels_over_loopback() {
        let transport = Transport::bind(LOOPBACK_V4, options(576)).unwrap();
        let peer = transport.local_addr().unwrap();

        let datagram = vec![7; transport.max_datagram_len(&peer)];

        transport.send_to(&datagram, peer).unwrap();

        let mut buf = [0; 2048];

        let (len, from) = transport.recv_from(&mut buf).unwrap();

        assert_eq!(&buf[..len], datagram.as_slice());
        assert_eq!(from, peer);
    }
}
