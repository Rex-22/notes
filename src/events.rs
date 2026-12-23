//! Things that happen outside of Bevy's schedule: results from threads and requests from the
//! operating system. Sending one wakes up the otherwise idle app.

use bevy::winit::{EventLoopProxy, WinitUserEvent};
use notes::storage::Stamp;
use std::{
    io,
    path::PathBuf,
    sync::{Mutex, OnceLock, PoisonError},
};

pub enum Event {
    /// The operating system asks to open a file.
    #[cfg(target_os = "macos")]
    Open(PathBuf),
    /// The operating system asks to quit.
    #[cfg(target_os = "macos")]
    Quit,
    /// The user chose a file in a dialog, or closed the dialog.
    OpenPicked(Option<PathBuf>),
    SavePicked(Option<PathBuf>),
    /// A save is in place on the disk.
    Saved {
        path: PathBuf,
        revision: u64,
        stamp: Option<Stamp>,
    },
    /// A save is over, successfully or not.
    SaveFinished(io::Result<()>),
    /// The line numbers of a large file are known.
    Indexed,
}

static QUEUE: Mutex<Vec<Event>> = Mutex::new(Vec::new());
static WAKER: OnceLock<EventLoopProxy<WinitUserEvent>> = OnceLock::new();

pub fn set_waker(waker: EventLoopProxy<WinitUserEvent>) {
    let _ = WAKER.set(waker);
}

pub fn send(event: Event) {
    let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
    queue.push(event);
    drop(queue);
    if let Some(waker) = WAKER.get() {
        let _ = waker.send_event(WinitUserEvent::WakeUp);
    }
}

pub fn take() -> Vec<Event> {
    std::mem::take(&mut *QUEUE.lock().unwrap_or_else(PoisonError::into_inner))
}
