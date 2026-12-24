use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use parking_lot::Mutex;
use rusplay_config::PointerMode;
use rusplay_input::{
    InputEvent,
    capture::{ActivePointer, CaptureCore, CaptureOptions, ClientAction, EscapeHold, StreamRegion},
};

use super::{
    handle::Window,
    subclass::AppSubclass,
    worker::{self, WorkerLink},
};
use crate::{ClientError, Stage};

const THREAD_NAME: &str = "rusplay-win32-input";

#[derive(Clone, Copy, Debug)]
pub(super) enum Command {
    Release,
    SetMode(PointerMode),
    CycleMode,
    HostCursor { visible: bool },
}

#[derive(Clone, Debug)]
pub(crate) struct CursorObserver {
    commands: Sender<Command>,
}

impl CursorObserver {
    pub(crate) fn observe(&self, visible: bool) {
        self.commands.send(Command::HostCursor { visible }).ok();
    }
}

pub(crate) struct Capture {
    core: Arc<Mutex<CaptureCore>>,
    region: Arc<Mutex<Option<StreamRegion>>>,
    commands: Sender<Command>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<(), ClientError>>>,
    subclass: AppSubclass,
}

impl Capture {
    pub(super) fn attach(
        window: Window,
        options: CaptureOptions,
        on_thread_start: impl FnOnce() + Send + 'static,
        sink: impl FnMut(&[InputEvent]) + Send + 'static,
    ) -> Result<Self, ClientError> {
        let subclass = AppSubclass::attach(window)?;
        let core = Arc::new(Mutex::new(CaptureCore::new(options)));
        let region = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));

        let (commands, queued) = mpsc::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let link = WorkerLink {
            core: Arc::clone(&core),
            region: Arc::clone(&region),
            gate: subclass.gate(),
            app: window,
            sink: Box::new(sink),
            commands: queued,
            stop: Arc::clone(&stop),
        };

        let thread = thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || {
                on_thread_start();
                worker::run(link, &ready)
            })
            .map_err(|source| ClientError::SpawnStage {
                stage: Stage::Input,
                source,
            })?;

        match started.recv() {
            Ok(Ok(())) => {}

            Ok(Err(error)) => {
                thread.join().ok();
                return Err(error);
            }

            Err(_) => {
                return Err(match thread.join() {
                    Ok(Err(error)) => error,
                    Ok(Ok(())) => ClientError::StageNotReady {
                        stage: Stage::Input,
                    },
                    Err(_) => ClientError::StagePanicked {
                        stage: Stage::Input,
                    },
                });
            }
        }

        Ok(Self {
            core,
            region,
            commands,
            stop,
            thread: Some(thread),
            subclass,
        })
    }

    pub(crate) fn set_region(&self, region: Option<StreamRegion>) {
        *self.region.lock() = region;
        self.core.lock().set_region(region);
    }

    pub(crate) fn is_engaged(&self) -> bool {
        self.core.lock().is_engaged()
    }

    pub(crate) fn take_actions(&self) -> Vec<ClientAction> {
        self.core.lock().take_actions()
    }

    pub(crate) fn escape_hold(&self) -> Option<EscapeHold> {
        self.core.lock().escape_hold(Instant::now())
    }

    pub(crate) fn release(&self) {
        self.commands.send(Command::Release).ok();
    }

    pub(crate) fn set_pointer_mode(&self, mode: PointerMode) {
        self.commands.send(Command::SetMode(mode)).ok();
    }

    pub(crate) fn cycle_pointer_mode(&self) {
        self.commands.send(Command::CycleMode).ok();
    }

    pub(crate) fn pointer_mode(&self) -> PointerMode {
        self.core.lock().mode()
    }

    pub(crate) fn active_pointer(&self) -> ActivePointer {
        self.core.lock().active_pointer()
    }

    pub(crate) fn host_cursor_observer(&self) -> CursorObserver {
        CursorObserver {
            commands: self.commands.clone(),
        }
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub(super) fn stop(mut self) -> Result<(), ClientError> {
        self.shut_down()
    }

    fn shut_down(&mut self) -> Result<(), ClientError> {
        self.stop.store(true, Ordering::Relaxed);

        let stopped = match self.thread.take() {
            Some(thread) => thread.join().unwrap_or(Err(ClientError::StagePanicked {
                stage: Stage::Input,
            })),
            None => Ok(()),
        };

        self.subclass.detach();

        stopped
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.shut_down().ok();
    }
}
