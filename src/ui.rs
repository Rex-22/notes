//! What is on screen: a row of buttons, the text, a scroll bar and a status bar.
//!
//! Only the rows on screen exist as Bevy entities. They are reused while scrolling.

use crate::session::{Command, Session};
use bevy::{
    prelude::*,
    text::{ComputedTextBlock, LineHeight, TextCursorStyle, TextLayoutInfo, TextReadWriteMode},
    window::PrimaryWindow,
};
use notes::{editor::Editor, rows::VisibleRow};
use parley::{Affinity, editing::Cursor};

const FONT_SIZE: f32 = 14.0;
pub const ROW_HEIGHT: f32 = 20.0;
/// The width of a character in Fira Mono.
pub const CELL_WIDTH: f32 = FONT_SIZE * 0.6;
const TOOLBAR_HEIGHT: f32 = 30.0;
const STATUS_HEIGHT: f32 = 24.0;
const SCROLL_BAR_WIDTH: f32 = 14.0;
const TEXT_MARGIN: f32 = 6.0;
const MIN_THUMB_HEIGHT: f32 = 24.0;

const PAPER: Color = Color::WHITE;
const INK: Color = Color::srgb(0.1, 0.1, 0.1);
const FAINT_INK: Color = Color::srgb(0.35, 0.35, 0.35);
const BAR: Color = Color::srgb(0.95, 0.95, 0.95);
const HOVERED: Color = Color::srgb(0.85, 0.88, 0.92);
const THUMB: Color = Color::srgb(0.75, 0.75, 0.75);
const SELECTION: Color = Color::srgb(0.7, 0.84, 1.0);

pub fn button_color(hovered: bool) -> Color {
    if hovered { HOVERED } else { Color::NONE }
}

/// Where things are, in logical pixels.
pub struct View {
    size: Vec2,
}

impl View {
    pub fn new(window: &Window) -> Self {
        Self {
            size: window.size(),
        }
    }

    pub fn text(&self) -> Rect {
        Rect::new(
            0.0,
            TOOLBAR_HEIGHT,
            self.size.x - SCROLL_BAR_WIDTH,
            self.size.y - STATUS_HEIGHT,
        )
    }

    pub fn scroll_bar(&self) -> Rect {
        Rect {
            min: Vec2::new(self.size.x - SCROLL_BAR_WIDTH, TOOLBAR_HEIGHT),
            max: self.size - Vec2::new(0.0, STATUS_HEIGHT),
        }
    }

    /// Top and height of the scroll bar's thumb, relative to the scroll bar.
    pub fn thumb(&self, editor: &Editor) -> (f32, f32) {
        let track = self.scroll_bar().height();
        let (place, size) = editor.scroll_position();
        if size >= 1.0 {
            return (0.0, 0.0);
        }
        let height = (track * size as f32).max(MIN_THUMB_HEIGHT).min(track);
        ((track - height) * place as f32, height)
    }
}

/// The rows on screen, matching the [`Line`] entities.
#[derive(Resource, Default)]
pub struct Screen {
    rows: Vec<VisibleRow>,
    lines: Vec<Entity>,
}

#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Command(Command),
    /// One of the answers to the current question.
    Answer(usize),
}

/// Contains the lines, and moves them by fractions of a row.
#[derive(Component)]
pub struct Page;

/// Shows the row with this index on screen.
#[derive(Component)]
pub struct Line(usize);

#[derive(Component)]
pub struct Thumb;

#[derive(Component)]
pub struct Overlay;

/// Texts outside of the document.
#[derive(Component, Clone, Copy)]
pub enum Label {
    Notice,
    Status,
    Question,
    Answer(usize),
}

fn text_style(color: Color) -> impl Bundle {
    (
        TextFont::from_font_size(FONT_SIZE - 1.0),
        TextColor(color),
        TextLayout::no_wrap(),
    )
}

fn button(button: Button) -> impl Bundle {
    (
        button,
        Node {
            padding: UiRect::axes(px(10), px(4)),
            border_radius: BorderRadius::all(px(4)),
            ..default()
        },
        BackgroundColor(Color::NONE),
    )
}

pub fn setup(mut commands: Commands) {
    commands.spawn((Camera2d, Msaa::Off));

    let bar = |height: f32| {
        (
            Node {
                height: px(height),
                flex_shrink: 0.0,
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(4)),
                column_gap: px(2),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(BAR),
        )
    };
    let root = Node {
        width: percent(100),
        height: percent(100),
        flex_direction: FlexDirection::Column,
        ..default()
    };
    commands.spawn(root).with_children(|root| {
        root.spawn(bar(TOOLBAR_HEIGHT)).with_children(|bar| {
            for (label, command) in [
                ("New", Command::New),
                ("Open", Command::Open),
                ("Save", Command::Save),
                ("Save As", Command::SaveAs),
            ] {
                bar.spawn(button(Button::Command(command)))
                    .with_child((Text::new(label), text_style(INK)));
            }
        });
        let middle = Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            min_height: px(0),
            ..default()
        };
        root.spawn(middle).with_children(|middle| {
            middle
                .spawn(Node {
                    flex_grow: 1.0,
                    overflow: Overflow::clip(),
                    ..default()
                })
                .with_child((
                    Page,
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(TEXT_MARGIN),
                        right: px(0),
                        ..default()
                    },
                    UiTransform::IDENTITY,
                ));
            middle
                .spawn((
                    Node {
                        width: px(SCROLL_BAR_WIDTH),
                        flex_shrink: 0.0,
                        ..default()
                    },
                    BackgroundColor(BAR),
                ))
                .with_child((
                    Thumb,
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(3),
                        right: px(3),
                        border_radius: BorderRadius::all(px(4)),
                        ..default()
                    },
                    BackgroundColor(THUMB),
                ));
        });
        root.spawn(bar(STATUS_HEIGHT)).with_children(|bar| {
            bar.spawn((Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                padding: UiRect::left(px(4)),
                overflow: Overflow::clip(),
                ..default()
            },))
                .with_child((Label::Notice, Text::default(), text_style(INK)));
            bar.spawn((
                Label::Status,
                Node {
                    flex_shrink: 0.0,
                    margin: UiRect::horizontal(px(8)),
                    ..default()
                },
                Text::default(),
                text_style(FAINT_INK),
            ));
        });
    });

    commands
        .spawn((
            Overlay,
            GlobalZIndex(1),
            Visibility::Hidden,
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.25)),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                ..default()
            },
        ))
        .with_children(|overlay| {
            let panel = Node {
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(20)),
                row_gap: px(18),
                max_width: percent(90),
                border_radius: BorderRadius::all(px(8)),
                overflow: Overflow::clip(),
                ..default()
            };
            overlay
                .spawn((panel, BackgroundColor(PAPER)))
                .with_children(|panel| {
                    panel.spawn((Label::Question, Text::default(), text_style(INK)));
                    let answers = Node {
                        justify_content: JustifyContent::End,
                        column_gap: px(8),
                        ..default()
                    };
                    panel.spawn(answers).with_children(|answers| {
                        for i in 0..3 {
                            answers.spawn(button(Button::Answer(i))).with_child((
                                Label::Answer(i),
                                Text::default(),
                                text_style(INK),
                            ));
                        }
                    });
                });
        });
}

/// Updates the entities if anything has changed since the last frame.
pub fn refresh(
    mut commands: Commands,
    mut session: ResMut<Session>,
    mut screen: ResMut<Screen>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
    page: Single<(Entity, &mut UiTransform), With<Page>>,
    mut lines: Query<&mut Text, (With<Line>, Without<Label>)>,
    mut labels: Query<(&Label, &mut Text)>,
    mut thumb: Single<&mut Node, With<Thumb>>,
    mut overlay: Single<&mut Visibility, With<Overlay>>,
) {
    let view = View::new(&window);
    let text = view.text();
    session.editor.resize(
        (text.height() / ROW_HEIGHT).max(1.0),
        ((text.width() - TEXT_MARGIN) / CELL_WIDTH).max(1.0) as u32,
    );
    if !session.editor.changed {
        return;
    }
    session.editor.changed = false;

    // The document
    let (page, mut transform) = page.into_inner();
    transform.translation.y = px(-session.editor.top_fraction * ROW_HEIGHT);
    screen.rows = session.editor.visible_rows();
    while screen.lines.len() < screen.rows.len() {
        let line = spawn_line(&mut commands, page, screen.lines.len(), &screen.rows);
        screen.lines.push(line);
    }
    for (i, &line) in screen.lines.iter().enumerate() {
        // Lines that were just spawned already have the right text.
        if let Ok(mut text) = lines.get_mut(line) {
            let row = screen.rows.get(i).map_or("", |row| &row.text);
            set_text(&mut text, row);
        }
    }

    let (top, height) = view.thumb(&session.editor);
    if (thumb.top, thumb.height) != (px(top), px(height)) {
        (thumb.top, thumb.height) = (px(top), px(height));
    }

    // Everything around it
    let name = session.name();
    let modified = session.editor.buffer.is_modified();
    let title = format!("{}{name} - Notes", if modified { "*" } else { "" });
    if window.title != title {
        window.title = title;
    }
    #[cfg(target_os = "macos")]
    crate::macos::set_safe_to_quit(session.is_safe_to_quit());

    let status = status(&mut session.editor);
    let question = session.prompt.as_ref().map(|prompt| prompt.content(&name));
    for (label, mut text) in &mut labels {
        let content = match (label, &question) {
            (Label::Notice, _) => session.notice.as_deref().unwrap_or_default(),
            (Label::Status, _) => &status,
            (Label::Question, Some((question, _))) => question,
            (Label::Answer(i), Some((_, answers))) => answers[*i],
            _ => continue,
        };
        set_text(&mut text, content);
    }
    overlay.set_if_neq(if question.is_some() {
        Visibility::Visible
    } else {
        Visibility::Hidden
    });
}

/// Changing a text makes Bevy lay it out again, so only do it if necessary.
fn set_text(text: &mut Mut<Text>, content: &str) {
    if text.0 != content {
        text.0.clear();
        text.0.push_str(content);
    }
}

fn spawn_line(commands: &mut Commands, page: Entity, i: usize, rows: &[VisibleRow]) -> Entity {
    commands
        .spawn((
            Line(i),
            ChildOf(page),
            Node {
                position_type: PositionType::Absolute,
                top: px(i as f32 * ROW_HEIGHT),
                width: percent(100),
                height: px(ROW_HEIGHT),
                ..default()
            },
            Text::new(rows[i].text.clone()),
            TextFont::from_font_size(FONT_SIZE),
            TextColor(INK),
            LineHeight::Px(ROW_HEIGHT),
            TextLayout::no_wrap(),
            // These two make Bevy draw the caret and selection found in `TextLayoutInfo`.
            TextReadWriteMode::Editable,
            TextCursorStyle {
                color: INK,
                selection_color: SELECTION,
                unfocused_selection_color: SELECTION,
                ..default()
            },
        ))
        .id()
}

fn status(editor: &mut Editor) -> String {
    let line_ending = if editor.uses_crlf() { "CRLF" } else { "LF" };
    let size = format_size(editor.buffer.len());
    let (line, column) = editor.line_and_column();
    let line = line.map_or("...".into(), |line| line.to_string());
    let column = column.map_or("...".into(), |column| column.to_string());
    format!("Ln {line}, Col {column}    {size}    {line_ending}")
}

fn format_size(bytes: u64) -> String {
    let mut size = bytes as f64;
    let mut unit = "bytes";
    for larger in ["KB", "MB", "GB", "TB"] {
        if size < 1024.0 {
            break;
        }
        size /= 1024.0;
        unit = larger;
    }
    if unit == "bytes" {
        format!("{bytes} bytes")
    } else {
        format!("{size:.1} {unit}")
    }
}

/// Puts the caret and the selection into the lines. Runs right after Bevy has laid out the text,
/// so they are always in line with it.
pub fn draw_caret(
    session: Res<Session>,
    screen: Res<Screen>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
    mut lines: Query<(&Line, &ComputedTextBlock, &mut TextLayoutInfo)>,
) {
    let scale = window.scale_factor();
    let height = ROW_HEIGHT * scale;
    let caret_width = (1.5 * scale).round().max(1.0);
    let selection = session.editor.selection();
    let caret = session.editor.caret;
    let mut caret_position = None;

    for (line, block, mut info) in &mut lines {
        let mut cursor = None;
        let mut selected = None;
        if let Some(row) = screen.rows.get(line.0) {
            let x = |offset: usize| {
                if row.text.is_empty() {
                    return 0.0;
                }
                let layout = block.buffer();
                let cursor = Cursor::from_byte_index(layout, offset, Affinity::Downstream);
                cursor.geometry(layout, 0.0).x0 as f32
            };
            // The end of a row that is not the end of a line is shown as the start of the next.
            let is_here = (row.start..=row.end).contains(&caret) && row.next != Some(caret);
            if is_here && let Some(offset) = row.offset_of(caret) {
                let x = x(offset);
                cursor = Some((true, Rect::new(x, 0.0, x + caret_width, height)));
                caret_position = Some((x, line.0));
            }
            let includes_line_ending = row
                .next
                .is_some_and(|next| selection.start <= row.end && selection.end >= next);
            if !selection.is_empty()
                && let Some((start, end)) = row.clip(selection.start, selection.end)
                && (start != end || includes_line_ending)
            {
                let (a, b) = (x(start), x(end));
                let extra = if includes_line_ending && row.next != Some(row.end) {
                    CELL_WIDTH * scale / 2.0
                } else {
                    0.0
                };
                selected = Some(Rect::new(a.min(b), 0.0, a.max(b) + extra, height));
            }
        }
        if info.cursor != cursor || info.selection_rects.first() != selected.as_ref() {
            info.cursor = cursor;
            info.selection_rects.clear();
            info.selection_rects.extend(selected);
        }
    }

    // Tell input methods where to show their windows.
    if let Some((x, row)) = caret_position {
        let position = Vec2::new(
            TEXT_MARGIN + x / scale,
            TOOLBAR_HEIGHT + (row as f32 - session.editor.top_fraction) * ROW_HEIGHT,
        );
        if window.ime_position != position {
            window.ime_position = position;
        }
    }
}

/// The position in the document that is shown closest to `point`.
pub fn position_at(
    point: Vec2,
    view: &View,
    editor: &Editor,
    screen: &Screen,
    lines: &Query<&ComputedTextBlock>,
) -> u64 {
    let text = view.text();
    let y = point.y.clamp(text.min.y, text.max.y - 1.0) - text.min.y;
    let i = (y / ROW_HEIGHT + editor.top_fraction) as usize;
    let Some(row) = screen.rows.get(i) else {
        return editor.buffer.len();
    };
    let Some(block) = screen.lines.get(i).and_then(|&line| lines.get(line).ok()) else {
        return row.start;
    };
    if row.text.is_empty() {
        return row.position_of(0);
    }
    let layout = block.buffer();
    let x = (point.x - text.min.x - TEXT_MARGIN) * layout.scale();
    let offset = Cursor::from_point(layout, x, layout.height() / 2.0).index();
    row.position_of(offset)
}
