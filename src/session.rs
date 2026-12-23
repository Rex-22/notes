//! The open document and its file: opening, saving, and not losing changes.

use crate::events::{self, Event};
use bevy::{
    ecs::system::NonSendMarker,
    prelude::*,
    window::{PrimaryWindow, WindowCloseRequested},
    winit::WINIT_WINDOWS,
};
use notes::{
    buffer::Buffer,
    editor::Editor,
    storage::{self, Stamp},
};
use std::{
    io,
    path::{Path, PathBuf},
    thread,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    New,
    Open,
    Save,
    SaveAs,
    Quit,
}

/// Something that discards the open document.
enum Action {
    New,
    Open,
    OpenPath(PathBuf),
    Quit,
}

/// A question the user has to answer before anything else.
pub enum Prompt {
    Unsaved(ActionBox),
    ChangedOnDisk,
}

/// Hides [`Action`] from the user interface, which only needs to know which question to show.
pub struct ActionBox(Action);

impl Prompt {
    /// The question and the possible answers. The first is the default, the last is to cancel.
    pub fn content(&self, name: &str) -> (String, [&'static str; 3]) {
        match self {
            Self::Unsaved(_) => (
                format!("Do you want to save changes to {name}?"),
                ["Save", "Don't Save", "Cancel"],
            ),
            Self::ChangedOnDisk => (
                format!("{name} was changed by another program."),
                ["Save As", "Overwrite", "Cancel"],
            ),
        }
    }
}

#[derive(Clone, Copy)]
enum Dialog {
    Open,
    Save,
}

#[derive(Resource, Default)]
pub struct Session {
    pub editor: Editor,
    path: Option<PathBuf>,
    /// The version of the file that was opened or saved last.
    stamp: Option<Stamp>,
    pub prompt: Option<Prompt>,
    /// Shown in the status bar until the next key press or click.
    pub notice: Option<String>,

    /// A dialog that has to be opened, and whether one is open.
    wanted_dialog: Option<Dialog>,
    dialog_open: bool,
    /// Whether the document is being written.
    saving: bool,
    /// Saves that have not reached the disk yet.
    unfinished_saves: usize,
    /// What to do once the document is saved.
    after_save: Option<Action>,
    quit: bool,
}

impl Session {
    pub fn name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|path| path.file_name())
            .map_or("Untitled".into(), |name| name.to_string_lossy().into())
    }

    /// Whether quitting right now would lose nothing.
    #[cfg(any(test, target_os = "macos"))]
    pub fn is_safe_to_quit(&self) -> bool {
        !self.editor.buffer.is_modified() && self.unfinished_saves == 0
    }

    /// Whether the user has to deal with something else before editing.
    pub fn is_blocked(&self) -> bool {
        self.prompt.is_some() || self.dialog_open
    }

    pub fn run(&mut self, command: Command) {
        if self.is_blocked() {
            return;
        }
        self.after_save = None;
        match command {
            Command::New => self.request(Action::New),
            Command::Open => self.request(Action::Open),
            Command::Quit => self.request(Action::Quit),
            Command::Save => self.save(),
            Command::SaveAs => self.wanted_dialog = Some(Dialog::Save),
        }
    }

    pub fn request_open(&mut self, path: PathBuf) {
        if !self.is_blocked() {
            self.request(Action::OpenPath(path));
        }
    }

    /// Performs an action, after giving the user a chance to save.
    fn request(&mut self, action: Action) {
        if self.saving {
            self.after_save = Some(action);
        } else if self.editor.buffer.is_modified() {
            self.prompt = Some(Prompt::Unsaved(ActionBox(action)));
        } else {
            self.perform(action);
        }
    }

    pub fn answer(&mut self, choice: usize) {
        match (self.prompt.take(), choice) {
            (Some(Prompt::Unsaved(ActionBox(action))), 0) => {
                self.after_save = Some(action);
                self.save();
            }
            (Some(Prompt::Unsaved(ActionBox(action))), 1) => self.perform(action),
            (Some(Prompt::ChangedOnDisk), 0) => self.wanted_dialog = Some(Dialog::Save),
            (Some(Prompt::ChangedOnDisk), 1) => {
                if let Some(path) = self.path.clone() {
                    self.save_to(path);
                }
            }
            _ => self.after_save = None,
        }
    }

    fn perform(&mut self, action: Action) {
        match action {
            Action::New => {
                self.editor.load(Buffer::default());
                self.path = None;
                self.stamp = None;
            }
            Action::Open => self.wanted_dialog = Some(Dialog::Open),
            Action::OpenPath(path) => self.open(path),
            Action::Quit => self.quit = true,
        }
    }

    /// Opens a file. A file that does not exist yet is created when saving.
    pub fn open(&mut self, path: PathBuf) {
        let stamp = Stamp::of(&path);
        let buffer = match Buffer::open(&path) {
            Ok(buffer) => buffer,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Buffer::default(),
            Err(e) => {
                self.notice = Some(format!("Cannot open {}: {e}", path.display()));
                return;
            }
        };
        if buffer.needs_newline_index() {
            let storage = buffer.storage().clone();
            thread::spawn(move || {
                if storage.build_newline_index().is_ok() {
                    events::send(Event::Indexed);
                }
            });
        }
        self.editor.load(buffer);
        self.stamp = stamp;
        self.path = Some(path);
    }

    fn save(&mut self) {
        match &self.path {
            None => self.wanted_dialog = Some(Dialog::Save),
            Some(path) => {
                let on_disk = Stamp::of(path);
                if on_disk.is_some() && on_disk != self.stamp && !self.saving {
                    self.prompt = Some(Prompt::ChangedOnDisk);
                } else {
                    self.save_to(path.clone());
                }
            }
        }
    }

    fn save_to(&mut self, path: PathBuf) {
        if self.saving {
            return;
        }
        self.saving = true;
        self.unfinished_saves += 1;
        let snapshot = self.editor.buffer.snapshot();
        thread::spawn(move || {
            let result = storage::save(&snapshot, &path, |stamp| {
                events::send(Event::Saved {
                    path: path.clone(),
                    revision: snapshot.revision,
                    stamp,
                });
            });
            events::send(Event::SaveFinished(result));
        });
    }

    fn handle(&mut self, event: Event) {
        match event {
            #[cfg(target_os = "macos")]
            Event::Open(path) => self.request_open(path),
            #[cfg(target_os = "macos")]
            Event::Quit => self.run(Command::Quit),
            Event::OpenPicked(path) => {
                self.dialog_open = false;
                if let Some(path) = path {
                    // The document could not be changed while the dialog was open.
                    self.open(path);
                }
            }
            Event::SavePicked(path) => {
                self.dialog_open = false;
                match path {
                    Some(path) => self.save_to(path),
                    None => self.after_save = None,
                }
            }
            Event::Saved {
                path,
                revision,
                stamp,
            } => {
                self.saving = false;
                self.editor.buffer.mark_saved(revision);
                self.path = Some(path);
                self.stamp = stamp;
                if let Some(action) = self.after_save.take() {
                    self.request(action);
                }
            }
            Event::SaveFinished(result) => {
                self.unfinished_saves -= 1;
                if let Err(e) = result {
                    self.saving = false;
                    self.after_save = None;
                    self.notice = Some(format!("Cannot save: {e}"));
                }
            }
            Event::Indexed => {}
        }
        self.editor.changed = true;
    }

    fn directory(&self) -> Option<&Path> {
        self.path.as_deref()?.parent()
    }
}

pub fn handle_events(mut session: ResMut<Session>) {
    for event in events::take() {
        session.handle(event);
    }
}

pub fn handle_window_messages(
    mut session: ResMut<Session>,
    mut close: MessageReader<WindowCloseRequested>,
    mut drops: MessageReader<FileDragAndDrop>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
) {
    if close.read().count() > 0 {
        session.run(Command::Quit);
        session.editor.changed = true;
        if session.prompt.is_some() {
            // The window can be closed from the taskbar while it is minimized.
            window.set_minimized(false);
        }
    }
    for drop in drops.read() {
        if let FileDragAndDrop::DroppedFile { path_buf, .. } = drop {
            session.request_open(path_buf.clone());
            session.editor.changed = true;
        }
    }
}

/// Opens the dialog the session asked for. Dialogs have to be created on the main thread.
pub fn open_dialog(
    mut session: ResMut<Session>,
    window: Single<Entity, With<PrimaryWindow>>,
    _main_thread: NonSendMarker,
) {
    // Looking first avoids marking the session as changed.
    if session.wanted_dialog.is_none() {
        return;
    }
    let Some(kind) = session.wanted_dialog.take() else {
        return;
    };
    let mut dialog = rfd::AsyncFileDialog::new();
    if let Some(directory) = session.directory().filter(|d| !d.as_os_str().is_empty()) {
        dialog = dialog.set_directory(directory);
    }
    WINIT_WINDOWS.with_borrow(|windows| {
        if let Some(window) = windows.get_window(*window) {
            dialog = std::mem::take(&mut dialog).set_parent(&**window);
        }
    });
    session.dialog_open = true;
    match kind {
        Dialog::Open => wait_for(dialog.pick_file(), Event::OpenPicked),
        Dialog::Save => {
            let name = match session.path {
                Some(_) => session.name(),
                None => "Untitled.txt".into(),
            };
            wait_for(dialog.set_file_name(name).save_file(), Event::SavePicked);
        }
    }
}

fn wait_for(
    choice: impl Future<Output = Option<rfd::FileHandle>> + Send + 'static,
    event: fn(Option<PathBuf>) -> Event,
) {
    thread::spawn(move || {
        let choice = bevy::platform::future::block_on(choice);
        events::send(event(choice.map(|file| file.path().to_path_buf())));
    });
}

pub fn quit(session: Res<Session>, mut exit: MessageWriter<AppExit>) {
    if session.quit {
        exit.write(AppExit::Success);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Handles events until the last save is over.
    fn settle(session: &mut Session) {
        while session.unfinished_saves > 0 {
            for event in events::take() {
                session.handle(event);
            }
            thread::yield_now();
        }
    }

    // One test, because events are global.
    #[test]
    fn changes_are_never_lost_silently() {
        let path = std::env::temp_dir().join(format!("notes-session-{}", std::process::id()));
        let read = || std::fs::read_to_string(&path).unwrap();
        let mut session = Session::default();
        session.open(path.clone());
        assert!(session.notice.is_none() && session.is_safe_to_quit());

        // Quitting asks, and cancelling stays.
        session.editor.insert("one");
        session.run(Command::Quit);
        assert!(session.prompt.is_some() && !session.quit);
        session.answer(2);
        assert!(!session.quit && session.editor.buffer.is_modified());

        // Saving when asked quits afterwards.
        session.run(Command::Quit);
        session.answer(0);
        settle(&mut session);
        assert!(session.quit && session.is_safe_to_quit());
        assert_eq!(read(), "one");

        // Typing during a save is not part of it, and still counts as a change.
        session.quit = false;
        session.editor.insert(" two");
        session.run(Command::Save);
        session.editor.insert(" three");
        session.run(Command::New);
        assert!(session.prompt.is_none());
        settle(&mut session);
        assert_eq!(read(), "one two");
        assert!(matches!(session.prompt, Some(Prompt::Unsaved(_))));
        session.answer(2);

        // Changes by other programs are not overwritten without asking.
        std::fs::write(&path, "something else").unwrap();
        session.run(Command::Save);
        assert!(matches!(session.prompt, Some(Prompt::ChangedOnDisk)));
        session.answer(2);
        assert_eq!(read(), "something else");
        session.run(Command::Save);
        session.answer(1);
        settle(&mut session);
        assert_eq!(read(), "one two three");

        // A failed save keeps the document, and does not go on to discard it.
        std::fs::remove_file(&path).unwrap();
        session.editor.insert("!");
        session.path = Some(path.join("not a directory"));
        session.run(Command::New);
        session.answer(0);
        settle(&mut session);
        assert!(session.notice.is_some() && session.editor.buffer.is_modified());
        assert!(!session.editor.buffer.is_empty());
    }
}
