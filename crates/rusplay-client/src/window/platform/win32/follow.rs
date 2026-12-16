use std::{
    io,
    sync::mpsc::{self, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::Duration,
};

use crate::{ClientError, DisplayImage, Stage, display::window_display};

const POLL_INTERVAL: Duration = Duration::from_millis(250);
const THREAD_NAME: &str = "rusplay-client-output";

pub(crate) struct Follower {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Follower {
    pub(crate) fn start(
        window: isize,
        mut publish: impl FnMut(DisplayImage) + Send + 'static,
    ) -> Result<Self, io::Error> {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || {
                let mut last = window_display(window);

                while stopped.recv_timeout(POLL_INTERVAL) == Err(RecvTimeoutError::Timeout) {
                    let current = window_display(window);

                    if let Some(image) = current.filter(|image| last != Some(*image)) {
                        publish(image);
                    }

                    last = current;
                }
            })?;

        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    pub(crate) fn stop(mut self) -> Result<(), ClientError> {
        self.shut_down()
    }

    fn shut_down(&mut self) -> Result<(), ClientError> {
        drop(self.stop.take());

        match self.thread.take() {
            Some(thread) => thread.join().map_err(|_| ClientError::StagePanicked {
                stage: Stage::Window,
            }),
            None => Ok(()),
        }
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.shut_down().ok();
    }
}
