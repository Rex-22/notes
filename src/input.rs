//! Keyboard and mouse.

use crate::{
    session::{Command, Session},
    ui::{self, Button, Screen},
};
use bevy::{
    clipboard::Clipboard,
    input::{
        ButtonState,
        keyboard::{Key, KeyboardInput},
        mouse::{MouseScrollUnit, MouseWheel},
    },
    prelude::*,
    ui::UiGlobalTransform,
    window::{CursorIcon, PrimaryWindow, RequestRedraw, SystemCursorIcon},
};
use notes::editor::Motion;
use std::time::{Duration, Instant};

const MAC: bool = cfg!(target_os = "macos");
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Rows scrolled per notch of a mouse wheel.
const WHEEL_ROWS: f32 = 3.0;

#[derive(Clone, Copy, Default)]
struct Modifiers {
    shift: bool,
    /// The modifier for shortcuts: command on macOS, control elsewhere.
    command: bool,
    /// The modifier for moving by words.
    word: bool,
}

impl Modifiers {
    fn new(keys: &ButtonInput<KeyCode>) -> Self {
        let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
        let control = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
        let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        if MAC {
            Self {
                shift,
                command: keys.any_pressed([KeyCode::SuperLeft, KeyCode::SuperRight]),
                word: alt,
            }
        } else {
            // Control and alt together are AltGr, which types characters.
            let control = control && !alt;
            Self {
                shift,
                command: control,
                word: control,
            }
        }
    }
}

pub fn keyboard(
    mut inputs: MessageReader<KeyboardInput>,
    mut ime: MessageReader<Ime>,
    keys: Res<ButtonInput<KeyCode>>,
    mut session: ResMut<Session>,
    mut clipboard: ResMut<Clipboard>,
) {
    let modifiers = Modifiers::new(&keys);
    for input in inputs.read() {
        if input.state == ButtonState::Released {
            continue;
        }
        session.editor.changed = true;
        if session.prompt.is_some() {
            match input.logical_key {
                Key::Enter => session.answer(0),
                Key::Escape => session.answer(2),
                _ => {}
            }
        } else if !session.is_blocked() {
            session.notice = None;
            press(&mut session, &mut clipboard, input, modifiers);
        }
    }
    for input in ime.read() {
        if let Ime::Commit { value, .. } = input
            && !session.is_blocked()
        {
            session.editor.insert(value);
        }
    }
}

fn press(
    session: &mut Session,
    clipboard: &mut Clipboard,
    input: &KeyboardInput,
    modifiers: Modifiers,
) {
    let editor = &mut session.editor;
    if let Some(motion) = motion(&input.logical_key, modifiers) {
        return editor.move_caret(motion, modifiers.shift);
    }
    let word_or = |word, char| if modifiers.word { word } else { char };
    match &input.logical_key {
        Key::Backspace if MAC && modifiers.command => editor.delete(Motion::RowStart),
        Key::Backspace => editor.delete(word_or(Motion::WordLeft, Motion::Left)),
        Key::Delete if modifiers.shift => cut(session, clipboard),
        Key::Delete => editor.delete(word_or(Motion::WordRight, Motion::Right)),
        Key::Insert if modifiers.shift => paste(session, clipboard),
        Key::Insert if modifiers.command => copy(session, clipboard),
        Key::Enter => editor.insert_newline(),
        Key::Tab if !modifiers.command => editor.insert("\t"),
        _ if modifiers.command => shortcut(session, clipboard, input, modifiers.shift),
        _ => {
            if let Some(text) = &input.text
                && !text.chars().any(char::is_control)
            {
                editor.insert(text);
            }
        }
    }
}

fn motion(key: &Key, modifiers: Modifiers) -> Option<Motion> {
    let mac_command = MAC && modifiers.command;
    Some(match key {
        Key::ArrowLeft if mac_command => Motion::RowStart,
        Key::ArrowRight if mac_command => Motion::RowEnd,
        Key::ArrowUp if mac_command => Motion::Start,
        Key::ArrowDown if mac_command => Motion::End,
        Key::ArrowLeft if modifiers.word => Motion::WordLeft,
        Key::ArrowRight if modifiers.word => Motion::WordRight,
        Key::ArrowLeft => Motion::Left,
        Key::ArrowRight => Motion::Right,
        Key::ArrowUp => Motion::Up,
        Key::ArrowDown => Motion::Down,
        Key::Home if modifiers.command => Motion::Start,
        Key::End if modifiers.command => Motion::End,
        Key::Home => Motion::RowStart,
        Key::End => Motion::RowEnd,
        Key::PageUp => Motion::PageUp,
        Key::PageDown => Motion::PageDown,
        _ => return None,
    })
}

/// The letter of a shortcut. Keyboards for other scripts use the position of the key instead.
fn shortcut_letter(input: &KeyboardInput) -> Option<char> {
    if let Key::Character(text) = &input.logical_key
        && let Some(c) = text.chars().next().filter(char::is_ascii)
    {
        return Some(c.to_ascii_lowercase());
    }
    Some(match input.key_code {
        KeyCode::KeyA => 'a',
        KeyCode::KeyC => 'c',
        KeyCode::KeyN => 'n',
        KeyCode::KeyO => 'o',
        KeyCode::KeyQ => 'q',
        KeyCode::KeyS => 's',
        KeyCode::KeyV => 'v',
        KeyCode::KeyW => 'w',
        KeyCode::KeyX => 'x',
        KeyCode::KeyY => 'y',
        KeyCode::KeyZ => 'z',
        _ => return None,
    })
}

fn shortcut(session: &mut Session, clipboard: &mut Clipboard, input: &KeyboardInput, shift: bool) {
    match shortcut_letter(input) {
        Some('a') => session.editor.select_all(),
        Some('c') => copy(session, clipboard),
        Some('x') => cut(session, clipboard),
        Some('v') => paste(session, clipboard),
        Some('z') if shift => session.editor.redo(),
        Some('z') => session.editor.undo(),
        Some('y') => session.editor.redo(),
        // Holding a key must not do these over and over.
        _ if input.repeat => {}
        Some('n') => session.run(Command::New),
        Some('o') => session.run(Command::Open),
        Some('s') if shift => session.run(Command::SaveAs),
        Some('s') => session.run(Command::Save),
        Some('q' | 'w') => session.run(Command::Quit),
        _ => {}
    }
}

fn try_copy(session: &Session, clipboard: &mut Clipboard) -> Result<(), String> {
    let text = session.editor.copy().map_err(|e| e.to_string())?;
    clipboard.set_text(text).map_err(|e| e.to_string())
}

fn copy(session: &mut Session, clipboard: &mut Clipboard) {
    if !session.editor.selection().is_empty()
        && let Err(e) = try_copy(session, clipboard)
    {
        session.notice = Some(format!("Cannot copy: {e}"));
    }
}

fn cut(session: &mut Session, clipboard: &mut Clipboard) {
    if session.editor.selection().is_empty() {
        return;
    }
    match try_copy(session, clipboard) {
        Ok(()) => session.editor.delete(Motion::Left),
        Err(e) => session.notice = Some(format!("Cannot cut: {e}")),
    }
}

fn paste(session: &mut Session, clipboard: &mut Clipboard) {
    // Fails if there is no text in the clipboard, which needs no message.
    if let Some(Ok(text)) = clipboard.fetch_text().poll_result() {
        session.editor.paste(&text);
    }
}

#[derive(Default)]
enum Drag {
    #[default]
    None,
    Text,
    /// The scroll bar, and where on it the drag started.
    Thumb(f32),
}

#[derive(Default)]
pub struct Mouse {
    /// In logical pixels. Keeps being updated outside of the window during a drag.
    cursor: Option<Vec2>,
    drag: Drag,
    last_click: Option<(Instant, u64)>,
    /// Sideways scrolling that does not amount to a column yet.
    sideways: f32,
}

pub fn mouse(
    mut mouse: Local<Mouse>,
    mut moves: MessageReader<CursorMoved>,
    mut leaves: MessageReader<CursorLeft>,
    mut wheel: MessageReader<MouseWheel>,
    mut redraw: MessageWriter<RequestRedraw>,
    pressed: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    mut session: ResMut<Session>,
    screen: Res<Screen>,
    lines: Query<&bevy::text::ComputedTextBlock>,
    window: Single<(Entity, &Window, Option<&CursorIcon>), With<PrimaryWindow>>,
    mut buttons: Query<(
        &Button,
        &ComputedNode,
        &UiGlobalTransform,
        &InheritedVisibility,
        &mut BackgroundColor,
    )>,
    mut commands: Commands,
) {
    let (window_entity, window, icon) = *window;
    let mouse = &mut *mouse;
    if leaves.read().count() > 0 && matches!(mouse.drag, Drag::None) {
        mouse.cursor = None;
    }
    if let Some(moved) = moves.read().last() {
        mouse.cursor = Some(moved.position);
    }

    // Buttons
    let mut hovered = None;
    let in_prompt = session.prompt.is_some();
    for (button, node, transform, visible, mut color) in &mut buttons {
        let is_hovered = visible.get()
            && matches!(mouse.drag, Drag::None)
            && matches!(button, Button::Answer(_)) == in_prompt
            && mouse
                .cursor
                .is_some_and(|c| node.contains_point(*transform, c * window.scale_factor()));
        if is_hovered {
            hovered = Some(*button);
        }
        color.set_if_neq(BackgroundColor(ui::button_color(is_hovered)));
    }

    let view = ui::View::new(window);
    let in_text = mouse.cursor.is_some_and(|c| view.text().contains(c));
    let wanted = if in_text && !session.is_blocked() {
        SystemCursorIcon::Text
    } else {
        SystemCursorIcon::Default
    };
    if icon != Some(&CursorIcon::System(wanted)) {
        commands
            .entity(window_entity)
            .insert(CursorIcon::System(wanted));
    }

    let clicked = pressed.just_pressed(MouseButton::Left);
    if clicked && let Some(button) = hovered {
        session.notice = None;
        session.editor.changed = true;
        return match button {
            Button::Command(command) => session.run(command),
            Button::Answer(choice) => session.answer(choice),
        };
    }
    if session.is_blocked() {
        wheel.clear();
        mouse.drag = Drag::None;
        return;
    }

    // Scrolling
    for wheel in wheel.read() {
        let (columns, rows) = match wheel.unit {
            MouseScrollUnit::Line => (wheel.x * WHEEL_ROWS, wheel.y * WHEEL_ROWS),
            MouseScrollUnit::Pixel => (wheel.x / ui::CELL_WIDTH, wheel.y / ui::ROW_HEIGHT),
        };
        if rows != 0.0 {
            session.editor.scroll(-rows);
        }
        mouse.sideways -= columns;
        let whole = mouse.sideways.trunc();
        if whole != 0.0 {
            mouse.sideways -= whole;
            session.editor.scroll_sideways(whole as i32);
        }
    }

    if !pressed.pressed(MouseButton::Left) {
        mouse.drag = Drag::None;
        return;
    }
    let Some(cursor) = mouse.cursor else {
        return;
    };

    if clicked {
        session.notice = None;
        let bar = view.scroll_bar();
        if in_text {
            let pos = ui::position_at(cursor, &view, &session.editor, &screen, &lines);
            let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
            let now = Instant::now();
            let is_double = mouse
                .last_click
                .is_some_and(|(at, place)| place == pos && now - at < DOUBLE_CLICK);
            if is_double && !shift {
                session.editor.select_word(pos);
                mouse.last_click = None;
            } else {
                session.editor.place_caret(pos, shift);
                mouse.last_click = Some((now, pos));
                mouse.drag = Drag::Text;
            }
        } else if bar.contains(cursor) {
            let (top, height) = view.thumb(&session.editor);
            let on_thumb = (top..top + height).contains(&(cursor.y - bar.min.y));
            mouse.drag = Drag::Thumb(if on_thumb {
                cursor.y - bar.min.y - top
            } else {
                height / 2.0
            });
        }
    }

    match mouse.drag {
        Drag::Text if !clicked => {
            let text = view.text();
            let outside = (cursor.y - text.max.y).max(0.0) + (cursor.y - text.min.y).min(0.0);
            if outside != 0.0 {
                // The further away the mouse is, the faster it scrolls.
                let speed = outside / ui::ROW_HEIGHT * 15.0;
                session.editor.scroll(speed * time.delta_secs().min(0.1));
                redraw.write(RequestRedraw);
            }
            let pos = ui::position_at(cursor, &view, &session.editor, &screen, &lines);
            if pos != session.editor.caret {
                session.editor.drag_caret(pos);
            }
        }
        Drag::Thumb(grab) => {
            let (_, height) = view.thumb(&session.editor);
            let bar = view.scroll_bar();
            let room = (bar.height() - height).max(1.0);
            let place = (cursor.y - bar.min.y - grab) / room;
            session.editor.scroll_to(place as f64);
        }
        _ => {}
    }
}
