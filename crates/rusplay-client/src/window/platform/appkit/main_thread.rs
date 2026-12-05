use std::{mem::ManuallyDrop, sync::Arc};

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;

pub(super) struct MainOnly<T: 'static>(ManuallyDrop<T>);

unsafe impl<T: 'static> Send for MainOnly<T> {}

unsafe impl<T: 'static> Sync for MainOnly<T> {}

impl<T: 'static> MainOnly<T> {
    pub(super) fn new(value: T, _main: MainThreadMarker) -> Self {
        Self(ManuallyDrop::new(value))
    }

    pub(super) fn get(&self, _main: MainThreadMarker) -> &T {
        &self.0
    }
}

impl<T: 'static> Drop for MainOnly<T> {
    fn drop(&mut self) {
        let value = BoundForMain(unsafe { ManuallyDrop::take(&mut self.0) });

        if MainThreadMarker::new().is_some() {
            drop(value);
        } else {
            DispatchQueue::main().exec_async(move || drop(value));
        }
    }
}

struct BoundForMain<T>(T);

unsafe impl<T> Send for BoundForMain<T> {}

pub(super) fn on_main<T: Send + Sync + 'static>(
    owner: &Arc<T>,
    work: impl FnOnce(&T, MainThreadMarker) + Send + 'static,
) {
    if let Some(main) = MainThreadMarker::new() {
        work(owner, main);
        return;
    }

    let owner = Arc::clone(owner);

    DispatchQueue::main().exec_async(move || {
        if let Some(main) = MainThreadMarker::new() {
            work(&owner, main);
        }
    });
}
