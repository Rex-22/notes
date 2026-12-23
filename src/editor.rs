//! The state of the editor and everything the user can do to it, independent of any windowing.

use crate::{
    buffer::Buffer,
    rows::{self, Row, VisibleRow},
};
use std::{io, ops::Range};

/// The most text that can be copied at once. The clipboard needs all of it in memory.
const CLIPBOARD_LIMIT: u64 = 256 << 20;
/// How far into a file to look for the line ending it uses.
const LINE_ENDING_SAMPLE: u64 = 64 << 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    RowStart,
    RowEnd,
    PageUp,
    PageDown,
    Start,
    End,
}

pub struct Editor {
    pub buffer: Buffer,
    pub caret: u64,
    /// The other end of the selection.
    anchor: u64,
    /// The column vertical motions aim for.
    goal: Option<u32>,

    /// Start of the topmost row on screen.
    top: u64,
    /// The part of the topmost row that is scrolled off screen, from 0 to 1.
    pub top_fraction: f32,
    first_column: u32,
    /// Size of the view in rows and columns.
    height: f32,
    columns: u32,

    crlf: bool,
    /// Set when what is on screen is out of date.
    pub changed: bool,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new(Buffer::default())
    }
}

impl Editor {
    pub fn new(buffer: Buffer) -> Self {
        let sample = buffer.peek(0..LINE_ENDING_SAMPLE);
        let crlf = match memchr::memchr(b'\n', &sample) {
            Some(i) => i > 0 && sample[i - 1] == b'\r',
            None => cfg!(windows),
        };
        Self {
            buffer,
            caret: 0,
            anchor: 0,
            goal: None,
            top: 0,
            top_fraction: 0.0,
            first_column: 0,
            height: 1.0,
            columns: 1,
            crlf,
            changed: true,
        }
    }

    /// Switches to another document in the same view.
    pub fn load(&mut self, buffer: Buffer) {
        *self = Self {
            height: self.height,
            columns: self.columns,
            ..Self::new(buffer)
        };
    }

    pub fn uses_crlf(&self) -> bool {
        self.crlf
    }

    pub fn selection(&self) -> Range<u64> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    // Editing

    /// Replaces the selection.
    pub fn insert(&mut self, text: &str) {
        let selection = self.selection();
        let typing = selection.is_empty() && text.len() <= 16 && !text.contains('\n');
        self.replace(selection, text.as_bytes(), typing);
    }

    pub fn insert_newline(&mut self) {
        self.insert(if self.crlf { "\r\n" } else { "\n" });
    }

    /// Inserts text from elsewhere, converting its line endings to those of the document.
    pub fn paste(&mut self, text: &str) {
        let mut text = std::borrow::Cow::Borrowed(text);
        if text.contains('\r') {
            text = text.replace("\r\n", "\n").replace('\r', "\n").into();
        }
        if self.crlf && text.contains('\n') {
            text = text.replace('\n', "\r\n").into();
        }
        let selection = self.selection();
        self.replace(selection, text.as_bytes(), false);
    }

    /// Deletes the selection, or up to where `motion` leads if there is none.
    pub fn delete(&mut self, motion: Motion) {
        let selection = self.selection();
        if !selection.is_empty() {
            return self.replace(selection, b"", false);
        }
        let target = self.target(motion);
        self.replace(
            self.caret.min(target)..self.caret.max(target),
            b"",
            matches!(motion, Motion::Left | Motion::Right),
        );
    }

    fn replace(&mut self, range: Range<u64>, text: &[u8], mergeable: bool) {
        let end = range.start + text.len() as u64;
        self.buffer.replace(range, text, mergeable);
        self.text_changed(end..end);
    }

    pub fn undo(&mut self) {
        if let Some(range) = self.buffer.undo() {
            self.text_changed(range);
        }
    }

    pub fn redo(&mut self) {
        if let Some(range) = self.buffer.redo() {
            self.text_changed(range);
        }
    }

    fn text_changed(&mut self, selection: Range<u64>) {
        self.anchor = selection.start;
        self.caret = selection.end;
        self.goal = None;
        // The old top may not be the start of a row any more.
        let top = rows::row_start(&self.buffer, self.top.min(self.buffer.len()));
        if top != self.top {
            self.top = top;
            self.top_fraction = 0.0;
        }
        self.reveal_caret();
    }

    /// The selected text, for the clipboard.
    pub fn copy(&self) -> io::Result<String> {
        let selection = self.selection();
        if selection.end - selection.start > CLIPBOARD_LIMIT {
            return Err(io::Error::other("the selection is too large to copy"));
        }
        let text = self.buffer.read(selection)?;
        Ok(String::from_utf8(text)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }

    // Moving around

    pub fn select_all(&mut self) {
        self.buffer.end_undo_group();
        self.anchor = 0;
        self.caret = self.buffer.len();
        self.goal = None;
        self.changed = true;
    }

    pub fn select_word(&mut self, pos: u64) {
        let (start, end) = rows::word_at(&self.buffer, pos);
        self.place_caret(start, false);
        self.place_caret(end, true);
    }

    pub fn place_caret(&mut self, pos: u64, select: bool) {
        self.buffer.end_undo_group();
        self.caret = pos;
        if !select {
            self.anchor = pos;
        }
        self.goal = None;
        self.reveal_caret();
    }

    /// Extends the selection to a position on screen, without scrolling.
    pub fn drag_caret(&mut self, pos: u64) {
        self.caret = pos;
        self.goal = None;
        self.changed = true;
    }

    pub fn move_caret(&mut self, motion: Motion, select: bool) {
        let selection = self.selection();
        let target = match motion {
            // Collapse the selection.
            Motion::Left if !select && !selection.is_empty() => selection.start,
            Motion::Right if !select && !selection.is_empty() => selection.end,
            _ => self.target(motion),
        };
        let vertical = matches!(
            motion,
            Motion::Up | Motion::Down | Motion::PageUp | Motion::PageDown
        );
        let goal = vertical.then(|| self.goal.unwrap_or_else(|| self.caret_column()));
        if matches!(motion, Motion::PageUp | Motion::PageDown) {
            let page = self.page() as f32;
            self.scroll(if motion == Motion::PageUp {
                -page
            } else {
                page
            });
        }
        self.place_caret(target, select);
        self.goal = goal;
    }

    fn page(&self) -> usize {
        (self.height as usize).saturating_sub(1).max(1)
    }

    fn caret_row(&self) -> Row {
        let start = rows::row_start(&self.buffer, self.caret);
        Row::read(&self.buffer, start)
    }

    fn caret_column(&self) -> u32 {
        self.caret_row().column_of(self.caret)
    }

    fn target(&self, motion: Motion) -> u64 {
        let buffer = &self.buffer;
        match motion {
            Motion::Left => rows::previous_char(buffer, self.caret),
            Motion::Right => rows::next_char(buffer, self.caret),
            Motion::WordLeft => rows::previous_word(buffer, self.caret),
            Motion::WordRight => rows::next_word(buffer, self.caret),
            Motion::Up => self.vertical(-1),
            Motion::Down => self.vertical(1),
            Motion::PageUp => self.vertical(-(self.page() as isize)),
            Motion::PageDown => self.vertical(self.page() as isize),
            Motion::RowStart => rows::row_start(buffer, self.caret),
            Motion::RowEnd => self.row_end(&self.caret_row()),
            Motion::Start => 0,
            Motion::End => buffer.len(),
        }
    }

    /// The last position in a row. In the middle of a long line, the end of a row is already the
    /// start of the next one.
    fn row_end(&self, row: &Row) -> u64 {
        if row.next == Some(row.end) {
            rows::previous_char(&self.buffer, row.end)
        } else {
            row.end
        }
    }

    fn vertical(&self, count: isize) -> u64 {
        let mut row = self.caret_row();
        let goal = self.goal.unwrap_or_else(|| row.column_of(self.caret));
        for _ in 0..count.unsigned_abs() {
            let next = if count < 0 {
                rows::previous_row(&self.buffer, row.start)
            } else {
                row.next
            };
            match next {
                Some(start) => row = Row::read(&self.buffer, start),
                None if count < 0 => return 0,
                None => return self.buffer.len(),
            }
        }
        row.position_at_column(goal).min(self.row_end(&row))
    }

    // The view

    pub fn resize(&mut self, height: f32, columns: u32) {
        if (self.height, self.columns) != (height, columns) {
            (self.height, self.columns) = (height, columns);
            self.limit_scroll();
        }
    }

    /// The rows that are at least partly on screen.
    pub fn visible_rows(&self) -> Vec<VisibleRow> {
        let count = self.height.ceil() as usize + 1;
        let mut visible = Vec::with_capacity(count);
        let mut next = Some(self.top);
        while let Some(start) = next.filter(|_| visible.len() < count) {
            let row = Row::read(&self.buffer, start);
            next = row.next;
            // One more column, which may be partly visible.
            visible.push(row.visible(self.first_column, self.columns + 1));
        }
        visible
    }

    /// Scrolls by a number of rows.
    pub fn scroll(&mut self, rows: f32) {
        let rows = self.top_fraction + rows;
        let whole = rows.floor();
        self.top_fraction = rows - whole;
        let mut steps = whole as i64;
        while steps > 0 {
            let Some(next) = Row::read(&self.buffer, self.top).next else {
                break;
            };
            self.top = next;
            steps -= 1;
        }
        while steps < 0 {
            let Some(previous) = rows::previous_row(&self.buffer, self.top) else {
                self.top_fraction = 0.0;
                break;
            };
            self.top = previous;
            steps += 1;
        }
        self.limit_scroll();
    }

    pub fn scroll_sideways(&mut self, columns: i32) {
        let longest = self
            .visible_rows()
            .iter()
            .map(|row| Row::read(&self.buffer, row.start).column_of(row.end))
            .max()
            .unwrap_or(0);
        let limit = (longest + 1).saturating_sub(self.columns);
        self.first_column = self
            .first_column
            .saturating_add_signed(columns)
            .min(limit.max(if columns < 0 { self.first_column } else { 0 }));
        self.changed = true;
    }

    /// Scrolls to a place between the start (0) and end (1) of the document.
    pub fn scroll_to(&mut self, place: f64) {
        let last = self.buffer.len().saturating_sub(self.visible_len());
        self.top = rows::row_start(&self.buffer, (place.clamp(0.0, 1.0) * last as f64) as u64);
        self.top_fraction = 0.0;
        self.limit_scroll();
    }

    /// Place and size of the view relative to the whole document, both from 0 to 1.
    pub fn scroll_position(&self) -> (f64, f64) {
        let len = self.buffer.len() as f64;
        let visible = self.visible_len();
        let hidden = self.buffer.len() - visible;
        if hidden == 0 {
            return (0.0, 1.0);
        }
        let place = (self.top as f64 / hidden as f64).min(1.0);
        (place, visible as f64 / len)
    }

    fn visible_len(&self) -> u64 {
        let mut end = self.top;
        for _ in 0..self.height.max(1.0) as usize {
            match Row::read(&self.buffer, end).next {
                Some(next) => end = next,
                None => return self.buffer.len() - self.top,
            }
        }
        end - self.top
    }

    /// Keeps the last row from moving above the bottom of the view.
    fn limit_scroll(&mut self) {
        self.changed = true;
        let mut below = 0;
        let mut row = Row::read(&self.buffer, self.top);
        while let Some(next) = row.next {
            below += 1;
            if below as f32 >= self.height {
                return;
            }
            row = Row::read(&self.buffer, next);
        }
        // The document ends on screen. Measure how much of the view it leaves empty.
        let mut empty = self.height - (below as f32 + 1.0 - self.top_fraction);
        while empty > 0.0 {
            if self.top_fraction > 0.0 {
                let shown = self.top_fraction.min(empty);
                self.top_fraction -= shown;
                empty -= shown;
            } else if let Some(previous) = rows::previous_row(&self.buffer, self.top) {
                self.top = previous;
                self.top_fraction = 1.0;
            } else {
                break;
            }
        }
        if self.top_fraction >= 1.0 {
            self.top_fraction = 0.0;
            self.top = Row::read(&self.buffer, self.top).next.unwrap_or(self.top);
        }
    }

    pub fn reveal_caret(&mut self) {
        self.limit_scroll();
        let row = self.caret_row();
        let full_rows = (self.height as usize).max(1);

        if row.start <= self.top {
            self.top = row.start;
            self.top_fraction = 0.0;
        } else {
            // Look upwards from the caret for the top of the view.
            let mut start = row.start;
            let mut distance = 0;
            while start > self.top && distance < full_rows {
                start = rows::previous_row(&self.buffer, start).unwrap_or(0);
                distance += 1;
            }
            let bottom = distance as f32 + 1.0 - self.top_fraction;
            if start > self.top || bottom > self.height {
                // Put the caret in the last row.
                let mut top = row.start;
                for _ in 1..full_rows {
                    top = rows::previous_row(&self.buffer, top).unwrap_or(0);
                }
                self.top = top;
                self.top_fraction = if self.height >= 1.0 {
                    1.0 - self.height.fract()
                } else {
                    0.0
                };
                if self.top_fraction >= 1.0 || self.top == row.start {
                    self.top_fraction = 0.0;
                } else {
                    self.top = rows::previous_row(&self.buffer, self.top).unwrap_or(self.top);
                }
            }
        }

        let column = row.column_of(self.caret);
        let margin = (self.columns / 4).min(8);
        if column < self.first_column + margin.min(self.first_column) {
            self.first_column = column.saturating_sub(margin);
        } else if column >= self.first_column + self.columns {
            self.first_column = column + margin + 1 - self.columns;
        }
    }

    /// Line and column of the caret, counted from 1. Unknown while a large file is being indexed,
    /// and in the middle of extremely long lines.
    pub fn line_and_column(&mut self) -> (Option<u64>, Option<usize>) {
        let row = self.caret_row();
        let is_line_start = row.start == 0 || self.buffer.peek(row.start - 1..row.start) == b"\n";
        let line = self.buffer.line_of(self.caret).map(|line| line + 1);
        let column = is_line_start.then(|| row.chars_before(self.caret) + 1);
        (line, column)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::tests::{Rng, buffer};

    fn editor(text: &str) -> Editor {
        let mut editor = Editor::new(buffer(text.as_bytes()));
        editor.resize(10.5, 40);
        editor
    }

    fn text(editor: &Editor) -> String {
        String::from_utf8(editor.buffer.read(0..editor.buffer.len()).unwrap()).unwrap()
    }

    #[test]
    fn typing_selecting_and_undoing() {
        let mut editor = editor("");
        for c in ["h", "e", "y"] {
            editor.insert(c);
        }
        editor.move_caret(Motion::RowStart, true);
        assert_eq!(editor.copy().unwrap(), "hey");
        editor.insert("x");
        assert_eq!(text(&editor), "x");
        editor.undo();
        assert_eq!(text(&editor), "hey");
        assert_eq!(editor.selection(), 0..3);
        editor.delete(Motion::Left);
        assert_eq!(text(&editor), "");
    }

    #[test]
    fn line_endings_follow_the_document() {
        let mut editor = editor("a\r\nb");
        editor.insert_newline();
        editor.paste("1\n2\r\n3");
        assert_eq!(text(&editor), "\r\n1\r\n2\r\n3a\r\nb");
        let mut editor = self::editor("a\nb");
        editor.paste("1\r\n2");
        assert_eq!(text(&editor), "1\n2a\nb");
    }

    #[test]
    fn vertical_motion_remembers_the_column() {
        let mut editor = editor("long line\nx\nlong line");
        editor.move_caret(Motion::RowEnd, false);
        editor.move_caret(Motion::Down, false);
        assert_eq!(editor.caret, 11);
        editor.move_caret(Motion::Down, false);
        assert_eq!(editor.caret, 21);
        editor.move_caret(Motion::Down, false);
        assert_eq!(editor.caret, 21);
    }

    #[test]
    fn scrolling_stops_at_both_ends() {
        let mut editor = editor(&"line\n".repeat(100));
        editor.scroll(1000.0);
        assert_eq!(editor.top, 90 * 5);
        assert!((editor.top_fraction - 0.5).abs() < 1e-3);
        assert_eq!(editor.scroll_position().0, 1.0);
        editor.scroll(-0.75);
        assert_eq!(editor.top, 89 * 5);
        editor.scroll(-1000.0);
        assert_eq!((editor.top, editor.top_fraction), (0, 0.0));
        editor.scroll_to(1.0);
        assert_eq!(editor.top, 90 * 5);
        let mut short = self::editor("one\ntwo");
        short.scroll(5.0);
        assert_eq!((short.top, short.top_fraction), (0, 0.0));
    }

    #[test]
    fn caret_is_always_on_screen() {
        let mut rng = Rng(3);
        let mut editor = editor(&"some words here\n\tand there\n".repeat(200));
        let motions = [
            Motion::Up,
            Motion::Down,
            Motion::PageUp,
            Motion::PageDown,
            Motion::WordLeft,
            Motion::WordRight,
            Motion::Left,
            Motion::RowEnd,
            Motion::End,
            Motion::Start,
        ];
        for _ in 0..3000 {
            match rng.below(6) {
                0 => editor.insert_newline(),
                1 => editor.insert("some text that is not very short"),
                2 => editor.scroll(rng.below(100) as f32 / 3.0 - 16.0),
                3 => editor.delete(motions[rng.below(8) as usize]),
                _ => {}
            }
            editor.move_caret(motions[rng.below(10) as usize], rng.below(3) == 0);
            let rows = editor.visible_rows();
            let row = rows
                .iter()
                .position(|row| (row.start..=row.end).contains(&editor.caret))
                .expect("caret row is visible");
            let y = row as f32 - editor.top_fraction;
            assert!(y > -1e-3 && y + 1.0 <= 10.5 + 1e-3, "row at {y}");
            assert!(rows[row].offset_of(editor.caret).is_some());
        }
    }

    #[test]
    fn end_stays_in_a_broken_up_line() {
        let mut editor = editor(&"x".repeat(10_000));
        editor.move_caret(Motion::RowEnd, false);
        editor.move_caret(Motion::RowEnd, false);
        assert_eq!(editor.caret, 4095);
        assert_eq!(editor.line_and_column(), (Some(1), Some(4096)));
        editor.move_caret(Motion::Down, false);
        assert_eq!(editor.line_and_column(), (Some(1), None));
    }
}
