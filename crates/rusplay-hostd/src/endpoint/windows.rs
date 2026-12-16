use std::{
    fmt::Write as _,
    fs,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    time::Duration,
};

use crate::control::ControlError;

pub const FILE_NAME: &str = "control.endpoint";
const TOKEN_BYTES: usize = 32;
const TOKEN_TEXT_LEN: usize = TOKEN_BYTES * 2;
const PROBE_TIMEOUT: Duration = Duration::from_millis(500);

pub type Stream = TcpStream;

#[derive(Debug)]
pub struct Listener {
    inner: TcpListener,
    token: String,
}

impl Listener {
    pub fn bind(path: &Path) -> Result<Self, ControlError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ControlError::CreateDirectory {
                path: parent.to_owned(),
                source,
            })?;
        }

        remove_stale(path)?;

        let bind_error = |source| ControlError::Bind {
            path: path.to_owned(),
            source,
        };
        let inner = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(bind_error)?;

        let port = inner.local_addr().map_err(bind_error)?.port();
        let token = token().map_err(bind_error)?;

        inner.set_nonblocking(true).map_err(bind_error)?;
        rusplay_core::write_owner_only(path, &format!("{port} {token}\n")).map_err(bind_error)?;

        Ok(Self { inner, token })
    }

    pub fn accept(&self) -> io::Result<Stream> {
        let (stream, peer) = self.inner.accept()?;

        if !peer.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "control peer is not on this machine",
            ));
        }

        Ok(stream)
    }

    pub fn authorize(&self, stream: &Stream) -> io::Result<()> {
        let presented = read_token_line(stream)?;

        if constant_time_equal(presented.as_bytes(), self.token.as_bytes()) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "control peer presented the wrong token",
            ))
        }
    }
}

fn token() -> io::Result<String> {
    let mut bytes = [0; TOKEN_BYTES];

    getrandom::fill(&mut bytes).map_err(io::Error::from)?;

    Ok(bytes
        .iter()
        .fold(String::with_capacity(TOKEN_TEXT_LEN), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        }))
}

fn read_token_line(mut stream: &Stream) -> io::Result<String> {
    let mut line = Vec::with_capacity(TOKEN_TEXT_LEN + 1);
    let mut byte = [0];

    while line.len() <= TOKEN_TEXT_LEN {
        stream.read_exact(&mut byte)?;

        if byte[0] == b'\n' {
            return String::from_utf8(line)
                .map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied));
        }

        line.push(byte[0]);
    }

    Err(io::Error::from(io::ErrorKind::PermissionDenied))
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0, |difference, (a, b)| difference | (a ^ b))
            == 0
}

struct Endpoint {
    port: u16,
    token: String,
}

fn read_endpoint(path: &Path) -> io::Result<Endpoint> {
    let text = rusplay_core::read_regular(path)?;

    parse_endpoint(&text).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
}

fn parse_endpoint(text: &str) -> Option<Endpoint> {
    let (port, token) = text.trim().split_once(' ')?;
    let token = token.trim();

    if token.len() != TOKEN_TEXT_LEN || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }

    Some(Endpoint {
        port: port.parse().ok()?,
        token: token.to_owned(),
    })
}

fn address(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

pub fn connect(path: &Path) -> io::Result<Stream> {
    let endpoint = read_endpoint(path)?;
    let mut stream = TcpStream::connect(address(endpoint.port))?;

    stream.write_all(format!("{}\n", endpoint.token).as_bytes())?;

    Ok(stream)
}

pub fn remove_stale(path: &Path) -> Result<(), ControlError> {
    let io_error = |source| ControlError::Io {
        path: path.to_owned(),
        source,
    };
    let text = match rusplay_core::read_regular(path) {
        Ok(text) => text,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => return Err(io_error(source)),
    };
    let Some(endpoint) = parse_endpoint(&text) else {
        return Err(ControlError::NotASocket {
            path: path.to_owned(),
        });
    };

    match TcpStream::connect_timeout(&address(endpoint.port), PROBE_TIMEOUT) {
        Ok(_) => Err(ControlError::AlreadyRunning {
            path: path.to_owned(),
        }),
        Err(_) => fs::remove_file(path).map_err(io_error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_endpoint_file_names_a_port_and_a_full_token() {
        let token = "ab".repeat(TOKEN_BYTES);

        let parsed = parse_endpoint(&format!("4711 {token}\n")).unwrap();

        assert_eq!(parsed.port, 4711);
        assert_eq!(parsed.token, token);
        assert!(parse_endpoint("4711 abcd").is_none());
        assert!(parse_endpoint(&format!("port {token}")).is_none());
        assert!(parse_endpoint(&format!("4711 {}", "zz".repeat(TOKEN_BYTES))).is_none());
    }

    #[test]
    fn tokens_are_compared_whole() {
        assert!(constant_time_equal(b"abcd", b"abcd"));
        assert!(!constant_time_equal(b"abcd", b"abce"));
        assert!(!constant_time_equal(b"abc", b"abcd"));
    }

    #[test]
    fn a_fresh_token_is_hex_of_the_full_length() {
        let token = token().unwrap();

        assert_eq!(token.len(), TOKEN_TEXT_LEN);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
}
