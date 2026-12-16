use std::{
    env,
    ffi::OsStr,
    fmt,
    path::{Path, PathBuf},
};

use crate::{ABSTRACT_PREFIX, SOCKET_ENV, SOCKET_NAME_PREFIX};

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum SocketAddress {
    Abstract(Vec<u8>),
    Path(PathBuf),
}

impl SocketAddress {
    pub fn for_user(uid: u32) -> Self {
        Self::Abstract(format!("{SOCKET_NAME_PREFIX}{uid}").into_bytes())
    }

    pub fn from_setting(value: &OsStr) -> Self {
        match value
            .as_encoded_bytes()
            .strip_prefix(ABSTRACT_PREFIX.as_bytes())
        {
            Some(name) => Self::Abstract(name.to_vec()),
            None => Self::Path(PathBuf::from(value)),
        }
    }

    pub fn from_env_or_user(uid: u32) -> Self {
        env::var_os(SOCKET_ENV)
            .filter(|value| !value.is_empty())
            .map_or_else(|| Self::for_user(uid), |value| Self::from_setting(&value))
    }

    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Abstract(_) => None,
            Self::Path(path) => Some(path),
        }
    }
}

impl fmt::Display for SocketAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Abstract(name) => {
                write!(formatter, "{ABSTRACT_PREFIX}{}", name.escape_ascii())
            }

            Self::Path(path) => write!(formatter, "{}", path.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leading_at_sign_names_an_abstract_socket() {
        let named = SocketAddress::from_setting(OsStr::new("@rusplay-test"));
        let path = SocketAddress::from_setting(OsStr::new("/run/user/1000/game.sock"));

        assert_eq!(named, SocketAddress::Abstract(b"rusplay-test".to_vec()));
        assert_eq!(
            path,
            SocketAddress::Path(PathBuf::from("/run/user/1000/game.sock"))
        );
        assert_eq!(named.to_string(), "@rusplay-test");
        assert_eq!(path.to_string(), "/run/user/1000/game.sock");
    }

    #[test]
    fn the_default_is_abstract_and_names_the_user() {
        let address = SocketAddress::for_user(1000);

        assert_eq!(address.to_string(), "@rusplay-game-capture-1000");
        assert!(address.path().is_none());
    }
}
