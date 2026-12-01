use std::os::fd::OwnedFd;

use ashpd::desktop::{
    CreateSessionOptions, PersistMode, Session,
    screencast::{
        CursorMode as PortalCursorMode, IsScreencastSession, OpenPipeWireRemoteOptions, Screencast,
        SelectSourcesOptions, SourceType, StartCastOptions,
    },
};
use rusplay_config::{CaptureConfig, CursorMode, SourceKind};
use rusplay_core::Resolution;

use crate::{CaptureError, RestoreTokenStore};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortalStream {
    pub node_id: u32,
    pub size: Option<Resolution>,
    pub position: Option<(i32, i32)>,
    pub mapping_id: Option<String>,
}

#[derive(Debug)]
pub struct PortalSession {
    pub remote: OwnedFd,
    pub streams: Vec<PortalStream>,
    pub restore_token: Option<String>,
}

impl PortalSession {
    pub async fn open(config: &CaptureConfig) -> Result<Self, CaptureError> {
        Self::open_with_token(config, config.restore_token.as_deref()).await
    }

    pub async fn open_persistent(
        config: &CaptureConfig,
        store: &RestoreTokenStore,
    ) -> Result<Self, CaptureError> {
        if !config.persist_session {
            return Self::open(config).await;
        }

        let stored = match &config.restore_token {
            Some(token) => Some(token.clone()),
            None => store.load()?,
        };
        let session = Self::open_with_token(config, stored.as_deref()).await?;

        if let Some(token) = &session.restore_token {
            store.store(token)?;
        }
        Ok(session)
    }

    async fn open_with_token(
        config: &CaptureConfig,
        restore_token: Option<&str>,
    ) -> Result<Self, CaptureError> {
        let proxy = Screencast::new().await?;

        require_source(&proxy, config.source).await?;

        let session = proxy
            .create_session(CreateSessionOptions::default())
            .await?;

        let persist = if config.persist_session {
            PersistMode::ExplicitlyRevoked
        } else {
            PersistMode::DoNot
        };
        let sources = SelectSourcesOptions::default()
            .set_cursor_mode(portal_cursor(config.cursor))
            .set_sources(portal_sources(config.source))
            .set_multiple(selects_multiple(config))
            .set_persist_mode(persist)
            .set_restore_token(restore_token);

        proxy.select_sources(&session, sources).await?;

        let response = proxy
            .start(&session, None, StartCastOptions::default())
            .await?
            .response()?;
        let streams: Vec<PortalStream> = response
            .streams()
            .iter()
            .map(|stream| PortalStream {
                node_id: stream.pipe_wire_node_id(),
                size: stream.size().and_then(resolution_from_portal),
                position: stream.position(),
                mapping_id: stream.mapping_id().map(str::to_owned),
            })
            .collect();

        if streams.is_empty() {
            return Err(CaptureError::NoStreams);
        }

        let remote = proxy
            .open_pipe_wire_remote(&session, OpenPipeWireRemoteOptions::default())
            .await?;

        Ok(Self {
            remote,
            streams,
            restore_token: response.restore_token().map(str::to_owned),
        })
    }
}

#[derive(Debug)]
pub struct SharedScreencast {
    proxy: Screencast,
}

impl SharedScreencast {
    pub async fn select_sources(
        config: &CaptureConfig,
        session: &Session<impl IsScreencastSession>,
    ) -> Result<Self, CaptureError> {
        let proxy = Screencast::new().await?;

        require_source(&proxy, config.source).await?;

        let sources = SelectSourcesOptions::default()
            .set_cursor_mode(portal_cursor(config.cursor))
            .set_sources(portal_sources(config.source))
            .set_multiple(selects_multiple(config));

        proxy.select_sources(session, sources).await?;

        Ok(Self { proxy })
    }

    pub async fn open_remote(
        &self,
        session: &Session<impl IsScreencastSession>,
        streams: Vec<PortalStream>,
        restore_token: Option<String>,
    ) -> Result<PortalSession, CaptureError> {
        if streams.is_empty() {
            return Err(CaptureError::NoStreams);
        }

        let remote = self
            .proxy
            .open_pipe_wire_remote(session, OpenPipeWireRemoteOptions::default())
            .await?;

        Ok(PortalSession {
            remote,
            streams,
            restore_token,
        })
    }
}

pub fn portal_resolution(width: i32, height: i32) -> Option<Resolution> {
    resolution_from_portal((width, height))
}

fn selects_multiple(config: &CaptureConfig) -> bool {
    config.multiple_displays && config.source == SourceKind::Monitor
}

fn portal_cursor(mode: CursorMode) -> PortalCursorMode {
    match mode {
        CursorMode::Hidden => PortalCursorMode::HIDDEN,
        CursorMode::Embedded => PortalCursorMode::EMBEDDED,
        CursorMode::Metadata => PortalCursorMode::METADATA,
    }
}

async fn require_source(proxy: &Screencast, kind: SourceKind) -> Result<(), CaptureError> {
    if kind != SourceKind::Virtual {
        return Ok(());
    }

    check_source_available(kind, proxy.available_source_types().await?)
}

fn check_source_available(kind: SourceKind, available: SourceType) -> Result<(), CaptureError> {
    if available.contains(portal_sources(kind)) {
        Ok(())
    } else {
        Err(CaptureError::SourceUnavailable { requested: kind })
    }
}

fn portal_sources(kind: SourceKind) -> SourceType {
    match kind {
        SourceKind::Monitor => SourceType::MONITOR,
        SourceKind::Window => SourceType::WINDOW,
        SourceKind::Any => SourceType::MONITOR | SourceType::WINDOW,
        SourceKind::Virtual => SourceType::VIRTUAL,
    }
}

fn resolution_from_portal((width, height): (i32, i32)) -> Option<Resolution> {
    Some(Resolution::new(
        u32::try_from(width).ok()?,
        u32::try_from(height).ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_source_kind_maps_to_its_portal_type() {
        assert_eq!(portal_sources(SourceKind::Monitor), SourceType::MONITOR);
        assert_eq!(portal_sources(SourceKind::Window), SourceType::WINDOW);
        assert_eq!(
            portal_sources(SourceKind::Any),
            SourceType::MONITOR | SourceType::WINDOW
        );
        assert_eq!(portal_sources(SourceKind::Virtual), SourceType::VIRTUAL);
    }

    #[test]
    fn only_monitor_capture_asks_the_chooser_for_several_displays() {
        let monitor = CaptureConfig::default();
        let single = CaptureConfig {
            multiple_displays: false,
            ..CaptureConfig::default()
        };
        let others = [SourceKind::Window, SourceKind::Any, SourceKind::Virtual].map(|source| {
            CaptureConfig {
                source,
                ..CaptureConfig::default()
            }
        });

        assert!(selects_multiple(&monitor));
        assert!(!selects_multiple(&single));
        assert!(others.iter().all(|config| !selects_multiple(config)));
    }

    #[test]
    fn a_portal_advertising_virtual_sources_satisfies_a_virtual_request() {
        let advertised = SourceType::MONITOR | SourceType::WINDOW | SourceType::VIRTUAL;

        assert!(check_source_available(SourceKind::Virtual, advertised).is_ok());
    }

    #[test]
    fn a_portal_without_virtual_sources_refuses_a_virtual_request() {
        let advertised = SourceType::MONITOR | SourceType::WINDOW;

        assert!(matches!(
            check_source_available(SourceKind::Virtual, advertised),
            Err(CaptureError::SourceUnavailable {
                requested: SourceKind::Virtual
            })
        ));
    }
}
