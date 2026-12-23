//! Splits the document into the rows shown on screen.
//!
//! A row normally is a line. Lines longer than [`MAX_ROW`] are broken up, so that finding a row
//! never needs more than a few kilobytes around it, even if the whole file is a single line. (The
//! original Notepad did the same, at 1024 characters.) Everything here is a pure function of the
//! text near a position; there is no table of lines to build or keep up to date.

use crate::buffer::Buffer;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;

/// Lines are broken at multiples of this offset, unless a newline is closer than this before it.
const MAX_ROW: u64 = 4096;
const TAB_WIDTH: u32 = 8;
/// How far to look when moving by characters or words.
const LOOKAROUND: u64 = 1024;

/// A piece of the document's text and where it is.
struct Window {
    start: u64,
    text: Vec<u8>,
}

impl Window {
    fn new(buffer: &Buffer, start: u64, end: u64) -> Self {
        let text = buffer.peek(start..end);
        Self { start, text }
    }

    fn get(&self, pos: u64) -> Option<u8> {
        self.text.get((pos - self.start) as usize).copied()
    }

    fn slice(&self, start: u64, end: u64) -> &[u8] {
        let index = |pos: u64| (pos.saturating_sub(self.start) as usize).min(self.text.len());
        &self.text[index(start)..index(end)]
    }

    /// The row boundary that breaks up a long line at `mark`, a multiple of [`MAX_ROW`].
    fn soft_break(&self, mark: u64) -> Option<u64> {
        if mark == 0 || memchr::memchr(b'\n', self.slice(mark - MAX_ROW, mark)).is_some() {
            return None;
        }
        // Do not cut through a character.
        let pos = (mark..mark + 4)
            .find(|&pos| !self.get(pos).is_some_and(|b| b & 0xC0 == 0x80))
            .unwrap_or(mark);
        // Do not make a row out of just a line ending.
        match self.get(pos)? {
            b'\n' => None,
            b'\r' if self.get(pos + 1) == Some(b'\n') => None,
            _ => Some(pos),
        }
    }
}

/// Start of the row containing `pos`.
pub fn row_start(buffer: &Buffer, pos: u64) -> u64 {
    let mark = pos / MAX_ROW * MAX_ROW;
    let window = Window::new(buffer, mark.saturating_sub(2 * MAX_ROW), pos + 5);
    let after_newline = memchr::memrchr(b'\n', window.slice(window.start, pos))
        .map_or(0, |i| window.start + i as u64 + 1);
    [mark, mark.saturating_sub(MAX_ROW)]
        .into_iter()
        .filter_map(|mark| window.soft_break(mark))
        .filter(|&start| start <= pos)
        .fold(after_newline, u64::max)
}

/// Start of the row before the one starting at `start`.
pub fn previous_row(buffer: &Buffer, start: u64) -> Option<u64> {
    (start > 0).then(|| row_start(buffer, start - 1))
}

/// One character of a row.
#[derive(Clone, Copy, Debug)]
struct Cell {
    pos: u64,
    column: u32,
    shown: char,
}

/// A row, with its characters placed on a grid of columns.
pub struct Row {
    pub start: u64,
    /// End of the text, before the line ending.
    pub end: u64,
    /// Start of the next row.
    pub next: Option<u64>,
    cells: Vec<Cell>,
    columns: u32,
}

impl Row {
    /// Reads the row starting at `start`, which must be a row boundary.
    pub fn read(buffer: &Buffer, start: u64) -> Self {
        let first_mark = (start / MAX_ROW + 1) * MAX_ROW;
        let window = Window::new(
            buffer,
            start.saturating_sub(MAX_ROW + 4),
            first_mark + MAX_ROW + 5,
        );
        let newline = memchr::memchr(b'\n', window.slice(start, u64::MAX));
        let after_newline = newline.map(|i| start + i as u64 + 1);
        let next = [first_mark - MAX_ROW, first_mark, first_mark + MAX_ROW]
            .into_iter()
            .filter_map(|mark| window.soft_break(mark))
            .filter(|&pos| pos > start)
            .chain(after_newline)
            .min();

        let mut end = next.unwrap_or(buffer.len());
        if next.is_some() && next == after_newline {
            end -= 1;
            if end > start && window.get(end - 1) == Some(b'\r') {
                end -= 1;
            }
        }

        let mut row = Self {
            start,
            end,
            next,
            cells: Vec::new(),
            columns: 0,
        };
        let mut pos = start;
        for chunk in window.slice(start, end).utf8_chunks() {
            for c in chunk.valid().chars() {
                row.push(pos, c);
                pos += c.len_utf8() as u64;
            }
            for _ in chunk.invalid() {
                row.push(pos, char::REPLACEMENT_CHARACTER);
                pos += 1;
            }
        }
        row
    }

    fn push(&mut self, pos: u64, c: char) {
        let column = self.columns;
        self.columns += match c {
            '\t' => TAB_WIDTH - column % TAB_WIDTH,
            _ => c.width().unwrap_or(1) as u32,
        };
        let is_line_break = matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}');
        let shown = if c != '\t' && (c.is_control() || is_line_break) {
            char::REPLACEMENT_CHARACTER
        } else {
            c
        };
        self.cells.push(Cell { pos, column, shown });
    }

    pub fn column_of(&self, pos: u64) -> u32 {
        let i = self.cells.partition_point(|cell| cell.pos < pos);
        self.cells.get(i).map_or(self.columns, |cell| cell.column)
    }

    /// Number of characters before `pos`.
    pub fn chars_before(&self, pos: u64) -> usize {
        self.cells.partition_point(|cell| cell.pos < pos)
    }

    pub fn position_at_column(&self, column: u32) -> u64 {
        let i = self.cells.partition_point(|cell| cell.column < column);
        self.cells.get(i).map_or(self.end, |cell| cell.pos)
    }

    /// The part of the row between two columns.
    pub fn visible(&self, first_column: u32, columns: u32) -> VisibleRow {
        let last_column = first_column.saturating_add(columns);
        let first = self
            .cells
            .partition_point(|cell| cell.column < first_column);
        let mut visible = VisibleRow {
            start: self.start,
            end: self.end,
            next: self.next,
            text: String::new(),
            marks: Vec::new(),
        };
        for (i, cell) in self.cells.iter().enumerate().skip(first) {
            if cell.column >= last_column {
                break;
            }
            visible.marks.push((visible.text.len(), cell.pos));
            if cell.shown == '\t' {
                let next = self.cells.get(i + 1).map_or(self.columns, |c| c.column);
                visible.text.extend((cell.column..next).map(|_| ' '));
            } else {
                visible.text.push(cell.shown);
            }
        }
        let after = self
            .cells
            .get(first + visible.marks.len())
            .map_or(self.end, |cell| cell.pos);
        visible.marks.push((visible.text.len(), after));
        visible
    }
}

/// What is shown of a row, with a mapping between the shown and the document's text.
pub struct VisibleRow {
    pub start: u64,
    pub end: u64,
    pub next: Option<u64>,
    pub text: String,
    /// Offset in `text` and position in the document of each character, and of the end.
    marks: Vec<(usize, u64)>,
}

impl VisibleRow {
    /// Offset in the shown text of a position in the document, if it is on screen.
    pub fn offset_of(&self, pos: u64) -> Option<usize> {
        let (_, first) = *self.marks.first()?;
        let i = self.marks.partition_point(|&(_, p)| p < pos);
        (pos >= first).then(|| self.marks.get(i).map(|m| m.0))?
    }

    /// The offsets of the part of `range` that is on screen.
    pub fn clip(&self, start: u64, end: u64) -> Option<(usize, usize)> {
        let (first, last) = (self.marks.first()?.1, self.marks.last()?.1);
        if start > last || end < first {
            return None;
        }
        Some((
            self.offset_of(start.max(first))?,
            self.offset_of(end.min(last))?,
        ))
    }

    /// Position in the document closest to an offset in the shown text.
    pub fn position_of(&self, offset: usize) -> u64 {
        let i = self.marks.partition_point(|&(o, _)| o < offset);
        let Some(&(after, pos)) = self.marks.get(i) else {
            return self.end;
        };
        match i.checked_sub(1).map(|i| self.marks[i]) {
            // Inside of a tab.
            Some((before, previous)) if after != offset && offset - before < after - offset => {
                previous
            }
            _ => pos,
        }
    }
}

/// Position after the character at `pos`.
pub fn next_char(buffer: &Buffer, pos: u64) -> u64 {
    let text = buffer.peek(pos..pos + LOOKAROUND);
    let valid = text.utf8_chunks().next().map_or("", |chunk| chunk.valid());
    match valid.graphemes(true).next() {
        Some(char) => pos + char.len() as u64,
        None => (pos + 1).min(buffer.len()),
    }
}

/// Position of the character before `pos`.
pub fn previous_char(buffer: &Buffer, pos: u64) -> u64 {
    let text = buffer.peek(pos.saturating_sub(LOOKAROUND)..pos);
    let len = match text.utf8_chunks().last() {
        Some(chunk) if chunk.invalid().is_empty() => chunk
            .valid()
            .graphemes(true)
            .next_back()
            .map_or(1, str::len),
        _ => 1,
    };
    pos.saturating_sub(len as u64)
}

#[derive(PartialEq, Clone, Copy)]
enum Class {
    Space,
    Word,
    Other,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Other
    }
}

/// Characters around a position, and how many bytes they take up.
fn chars(text: &[u8]) -> Vec<(char, u64)> {
    let mut chars = Vec::with_capacity(text.len());
    for chunk in text.utf8_chunks() {
        chars.extend(chunk.valid().chars().map(|c| (c, c.len_utf8() as u64)));
        chars.extend(chunk.invalid().iter().map(|_| ('\u{FFFD}', 1)));
    }
    chars
}

fn run_len<'a>(chars: impl Iterator<Item = &'a (char, u64)>, wanted: Class) -> u64 {
    chars
        .take_while(|(c, _)| class(*c) == wanted)
        .map(|(_, len)| len)
        .sum()
}

/// Start of the next word.
pub fn next_word(buffer: &Buffer, pos: u64) -> u64 {
    let end = word_at(buffer, pos).1;
    let spaces = chars(&buffer.peek(end..end + LOOKAROUND));
    end + run_len(spaces.iter(), Class::Space)
}

/// Start of the current or previous word.
pub fn previous_word(buffer: &Buffer, pos: u64) -> u64 {
    let before = chars(&buffer.peek(pos.saturating_sub(LOOKAROUND)..pos));
    let pos = pos - run_len(before.iter().rev(), Class::Space);
    if pos == 0 {
        return 0;
    }
    word_at(buffer, previous_char(buffer, pos)).0
}

/// The run of similar characters that `pos` is in.
pub fn word_at(buffer: &Buffer, pos: u64) -> (u64, u64) {
    let before = chars(&buffer.peek(pos.saturating_sub(LOOKAROUND)..pos));
    let after = chars(&buffer.peek(pos..pos + LOOKAROUND));
    let Some(&(c, _)) = after.first() else {
        return (pos, pos);
    };
    let wanted = class(c);
    (
        pos - run_len(before.iter().rev(), wanted),
        pos + run_len(after.iter(), wanted),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::tests::{Rng, buffer};

    fn all_rows(buffer: &Buffer) -> Vec<Row> {
        let mut rows = vec![Row::read(buffer, 0)];
        while let Some(next) = rows.last().unwrap().next {
            rows.push(Row::read(buffer, next));
        }
        rows
    }

    #[test]
    fn rows_are_lines() {
        let buffer = buffer(b"one\r\n\ntwo\n");
        let rows: Vec<_> = all_rows(&buffer).iter().map(|r| (r.start, r.end)).collect();
        assert_eq!(rows, [(0, 3), (5, 5), (6, 9), (10, 10)]);
    }

    #[test]
    fn walking_and_searching_agree() {
        let mut rng = Rng(7);
        for _ in 0..40 {
            let mut text = Vec::new();
            for _ in 0..rng.below(8) {
                let len = [10, 4096, 9000, 20000][rng.below(4) as usize];
                for _ in 0..rng.below(len) {
                    text.extend_from_slice(
                        ["a", "é", "漢", "😀"][rng.below(4) as usize].as_bytes(),
                    );
                }
                text.extend_from_slice([&b"\n"[..], b"\r\n", b"\n\n"][rng.below(3) as usize]);
            }
            let buffer = buffer(&text);
            let rows = all_rows(&buffer);
            for pair in rows.windows(2) {
                assert!(pair[1].start > pair[0].start);
                assert!(pair[0].end - pair[0].start <= 2 * MAX_ROW + 3);
                assert_eq!(previous_row(&buffer, pair[1].start), Some(pair[0].start));
            }
            for row in &rows {
                assert!(std::str::from_utf8(&buffer.peek(row.start..row.end)).is_ok());
                for pos in [row.start, (row.start + row.end) / 2, row.end] {
                    // The end of a broken up line is the start of the next row.
                    if Some(pos) != row.next {
                        assert_eq!(row_start(&buffer, pos), row.start);
                    }
                }
            }
            assert_eq!(rows.last().unwrap().end, buffer.len());
        }
    }

    #[test]
    fn long_lines_are_broken_up_but_normal_ones_are_not() {
        let lines = buffer(&b"0123456789\n".repeat(5000));
        assert_eq!(all_rows(&lines).len(), 5001);
        let long = buffer(&b"x".repeat(100_000));
        assert_eq!(all_rows(&long).len(), 100_000usize.div_ceil(4096));
    }

    #[test]
    fn columns() {
        let buffer = buffer("a\tb漢c\u{1}\u{FF}".as_bytes());
        let row = Row::read(&buffer, 0);
        assert_eq!(row.column_of(2), 8);
        assert_eq!(row.column_of(6), 11);
        assert_eq!(row.position_at_column(9), 3);
        let visible = row.visible(0, 100);
        assert_eq!(visible.text, "a       b漢c\u{FFFD}ÿ");
        assert_eq!(visible.offset_of(2), Some(8));
        assert_eq!(visible.position_of(8), 2);
        assert_eq!(visible.position_of(2), 1);
        assert_eq!(visible.position_of(7), 2);
        let scrolled = row.visible(8, 2);
        assert_eq!(scrolled.text, "b漢");
        assert_eq!(scrolled.offset_of(0), None);
        assert_eq!(scrolled.offset_of(6), Some(4));
        assert_eq!(scrolled.clip(0, 3), Some((0, 1)));
    }

    #[test]
    fn invalid_utf8_is_navigable() {
        let buffer = buffer(b"a\xFF\xFEb");
        assert_eq!(
            Row::read(&buffer, 0).visible(0, 9).text,
            "a\u{FFFD}\u{FFFD}b"
        );
        assert_eq!(next_char(&buffer, 1), 2);
        assert_eq!(previous_char(&buffer, 3), 2);
        assert_eq!(previous_char(&buffer, 4), 3);
    }

    #[test]
    fn characters_and_words() {
        let buffer = buffer("héllo, wörld\r\n👨‍👩‍👧 x".as_bytes());
        assert_eq!(next_char(&buffer, 1), 3);
        assert_eq!(previous_char(&buffer, 3), 1);
        assert_eq!(next_char(&buffer, 14), 16);
        assert_eq!(next_char(&buffer, 16), 34);
        assert_eq!(previous_char(&buffer, 34), 16);
        assert_eq!(word_at(&buffer, 3), (0, 6));
        assert_eq!(next_word(&buffer, 0), 6);
        assert_eq!(next_word(&buffer, 6), 8);
        assert_eq!(previous_word(&buffer, 8), 6);
        assert_eq!(previous_word(&buffer, 14), 8);
    }
}
