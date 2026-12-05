use rusplay_config::PeersConfig;
use rusplay_protocol::ClientName;

#[cfg(target_os = "linux")]
const HOSTNAME_FILE: &str = "/proc/sys/kernel/hostname";
#[cfg(windows)]
const COMPUTER_NAME_VARIABLE: &str = "COMPUTERNAME";
#[cfg(target_os = "macos")]
const HOSTNAME_BYTES: usize = 256;

pub(crate) fn announced_name(peers: &PeersConfig) -> ClientName {
    let hostname = hostname();

    choose(peers.client_name.as_deref(), hostname.as_deref())
}

#[cfg(target_os = "linux")]
fn hostname() -> Option<String> {
    std::fs::read_to_string(HOSTNAME_FILE).ok()
}

#[cfg(windows)]
fn hostname() -> Option<String> {
    std::env::var(COMPUTER_NAME_VARIABLE).ok()
}

#[cfg(target_os = "macos")]
fn hostname() -> Option<String> {
    let mut buffer = [0_u8; HOSTNAME_BYTES];

    let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };

    if status != 0 {
        return None;
    }

    let name = std::ffi::CStr::from_bytes_until_nul(&buffer).ok()?;

    Some(name.to_string_lossy().into_owned())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn hostname() -> Option<String> {
    None
}

fn choose(configured: Option<&str>, hostname: Option<&str>) -> ClientName {
    configured
        .or(hostname.map(str::trim))
        .map_or(ClientName::EMPTY, ClientName::lossy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_name_wins_over_the_hostname() {
        let name = choose(Some("desk"), Some("machine\n"));

        assert_eq!(name.as_str(), "desk");
    }

    #[test]
    fn the_hostname_is_the_default_and_is_trimmed() {
        let name = choose(None, Some("machine\n"));

        assert_eq!(name.as_str(), "machine");
    }

    #[test]
    fn nothing_known_announces_no_name() {
        assert!(choose(None, None).is_empty());
    }

    #[test]
    fn a_long_hostname_is_cut_to_the_limit() {
        let name = choose(None, Some(&"h".repeat(200)));

        assert_eq!(name.as_bytes().len(), ClientName::MAX_LEN);
    }
}
