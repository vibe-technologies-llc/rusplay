use std::{net::SocketAddr, path::PathBuf, sync::atomic::AtomicBool, time::Duration};

use gpui::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use rusplay_client::{
    ClientDisplay, ClientError, ClientSession, ClientStream, ClipboardOpener, Credentials,
    DiscoveredHost, DiscoveryBrowser, DiscoveryOptions, FrameSink, Gpu, LinkTest, LinkTestProgress,
    LinkTestResult, StreamWindow, WindowTarget,
};
use rusplay_config::{Config, ConfigEnvironment, ConfigError, ConfigRole, HostProfile};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("the host's overrides do not fit the client config")]
    HostProfile(#[source] ConfigError),
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("the window offers no native window handle")]
    WindowHandleUnavailable,
}

pub fn load_client_config(environment: &ConfigEnvironment) -> Result<Config, ConfigError> {
    let path = environment.config_path(ConfigRole::Client)?;

    Config::load_or_default(&path)
}

pub fn merge_profile(profile: &HostProfile, config: &Config) -> Result<Config, SessionError> {
    profile.apply(config).map_err(SessionError::HostProfile)
}

pub fn discover(environment: &ConfigEnvironment) -> Result<Vec<DiscoveredHost>, SessionError> {
    let config = load_client_config(environment)?;
    let scan_time = Duration::from_millis(u64::from(config.network.discovery_scan_ms));

    let browser = DiscoveryBrowser::with_options(DiscoveryOptions::from(&config.network))
        .map_err(ClientError::from)?;

    Ok(browser.scan(scan_time).map_err(ClientError::from)?)
}

pub fn test_link(
    environment: &ConfigEnvironment,
    host: SocketAddr,
    credentials: &Credentials,
    progress: impl FnMut(LinkTestProgress),
    cancel: &AtomicBool,
) -> Result<LinkTestResult, SessionError> {
    let config = load_client_config(environment)?;

    Ok(LinkTest::new(config).run(host, credentials, progress, cancel)?)
}

pub fn save_client_bitrate(
    environment: &ConfigEnvironment,
    kbps: u32,
) -> Result<PathBuf, SessionError> {
    let path = environment.config_path(ConfigRole::Client)?;
    let mut config = Config::load_or_default(&path)?;

    config.video.bitrate_kbps = kbps;
    config.save(&path)?;

    Ok(path)
}

pub fn attach_window(window: &Window, config: &Config) -> Result<StreamWindow, SessionError> {
    let target = window_target(window).ok_or(SessionError::WindowHandleUnavailable)?;

    Ok(unsafe { StreamWindow::attach(target, config) }?)
}

pub fn connect(
    config: Config,
    host: SocketAddr,
    credentials: &Credentials,
    gpu: Gpu,
    sink: impl FrameSink,
    display: Option<ClientDisplay>,
    clipboard: ClipboardOpener,
) -> Result<ClientStream, SessionError> {
    let session = match display {
        Some(display) => ClientSession::new(config).with_display(display),
        None => ClientSession::new(config),
    }
    .with_clipboard(clipboard);

    Ok(session.connect(host, credentials, gpu, sink)?)
}

fn window_target(window: &Window) -> Option<WindowTarget> {
    let display = HasDisplayHandle::display_handle(window).ok()?.as_raw();
    let window = HasWindowHandle::window_handle(window).ok()?.as_raw();

    Some(WindowTarget { window, display })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn environment(directory: &TempDir) -> ConfigEnvironment {
        ConfigEnvironment::rooted_at(directory.path().to_owned())
    }

    #[test]
    fn saving_a_bitrate_keeps_the_rest_of_the_client_config() {
        let directory = TempDir::new().unwrap();
        let environment = environment(&directory);
        let path = environment.config_path(ConfigRole::Client).unwrap();
        let mut config = Config::default();

        config.network.port = 47_900;
        config.save(&path).unwrap();

        let saved = save_client_bitrate(&environment, 512_000).unwrap();
        let loaded = Config::load(&path).unwrap();

        assert_eq!(saved, path);
        assert_eq!(loaded.video.bitrate_kbps, 512_000);
        assert_eq!(loaded.network.port, 47_900);
    }

    #[test]
    fn a_missing_client_config_is_created_with_the_bitrate() {
        let directory = TempDir::new().unwrap();
        let environment = environment(&directory);

        let saved = save_client_bitrate(&environment, 40_000).unwrap();

        assert_eq!(Config::load(&saved).unwrap().video.bitrate_kbps, 40_000);
    }

    #[test]
    fn a_malformed_client_config_is_left_alone() {
        let directory = TempDir::new().unwrap();
        let environment = environment(&directory);
        let path = environment.config_path(ConfigRole::Client).unwrap();

        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "video = [").unwrap();

        let saved = save_client_bitrate(&environment, 40_000);

        assert!(matches!(saved, Err(SessionError::Config(_))));
        assert_eq!(fs::read_to_string(&path).unwrap(), "video = [");
    }
}
