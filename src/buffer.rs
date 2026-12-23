//! The document: a piece table over the file on disk.
//!
//! Opening a file does not read it. The document starts as one piece pointing at the whole file,
//! and edits only rearrange pieces, so the cost of opening and editing does not depend on the size
//! of the file. Typed and pasted text is kept in an append-only buffer that pieces also point into.

use std::{
    fs::File,
    io,
    ops::Range,
    path::Path,
    sync::{
        Arc, OnceLock, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

/// Files up to this size are copied into memory when opened, which makes them immune to other
/// programs changing the file underneath us.
const IN_MEMORY_LIMIT: u64 = 8 << 20;
/// Distance between the entries of the newline index.
const INDEX_BLOCK: u64 = 64 << 10;
/// How much is moved per read and write when saving.
const COPY_CHUNK: usize = 1 << 20;
/// Threads used for saving.
const WRITERS: u64 = 4;
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Origin {
    File,
    Added,
}

/// A run of document text that is contiguous in one of the two origins.
#[derive(Clone, Copy, Debug)]
struct Piece {
    origin: Origin,
    start: u64,
    len: u64,
    /// Number of newlines in the piece, once somebody asked for it.
    newlines: Option<u64>,
}

impl Piece {
    fn new(origin: Origin, start: u64, len: u64) -> Self {
        Self {
            origin,
            start,
            len,
            newlines: None,
        }
    }

    /// Absorbs `next` if its text directly follows this piece's text in the same origin.
    fn try_append(&mut self, next: &Piece) -> bool {
        if self.origin != next.origin || self.start + self.len != next.start {
            return false;
        }
        self.len += next.len;
        self.newlines = self.newlines.zip(next.newlines).map(|(a, b)| a + b);
        true
    }
}

fn append_pieces(to: &mut Vec<Piece>, pieces: impl IntoIterator<Item = Piece>) {
    for piece in pieces {
        if !to.last_mut().is_some_and(|last| last.try_append(&piece)) {
            to.push(piece);
        }
    }
}

fn total_len(pieces: &[Piece]) -> u64 {
    pieces.iter().map(|p| p.len).sum()
}

enum FileText {
    Memory(Vec<u8>),
    Disk(File),
}

/// The text the pieces point into. Shared with the threads that save and index the document.
pub struct Storage {
    file: FileText,
    file_len: u64,
    /// Append-only, so offsets stay valid while the document is edited during a save.
    added: RwLock<Vec<u8>>,
    /// Entry `i` is the number of newlines in the first `i * INDEX_BLOCK` bytes of the file.
    newline_index: OnceLock<Vec<u64>>,
}

impl Storage {
    fn read(&self, origin: Origin, start: u64, out: &mut [u8]) -> io::Result<()> {
        let in_memory = |text: &[u8], out: &mut [u8]| {
            let start = start as usize;
            out.copy_from_slice(&text[start..start + out.len()]);
        };
        match (origin, &self.file) {
            (Origin::Added, _) => in_memory(&self.added.read().unwrap(), out),
            (Origin::File, FileText::Memory(text)) => in_memory(text, out),
            (Origin::File, FileText::Disk(file)) => read_exact_at(file, start, out)?,
        }
        Ok(())
    }

    /// Reads through the whole file once to count newlines. Slow for large files; meant to be
    /// called from a background thread. Until it finishes, line numbers are unknown.
    pub fn build_newline_index(self: &Arc<Self>) -> io::Result<()> {
        let mut index = Vec::with_capacity((self.file_len / INDEX_BLOCK + 1) as usize);
        let mut buf = vec![0; COPY_CHUNK];
        let mut newlines = 0;
        let mut pos = 0;
        while pos < self.file_len {
            // The document was closed in the meantime.
            if Arc::strong_count(self) == 1 {
                return Ok(());
            }
            let len = (self.file_len - pos).min(COPY_CHUNK as u64) as usize;
            self.read(Origin::File, pos, &mut buf[..len])?;
            for block in buf[..len].chunks(INDEX_BLOCK as usize) {
                index.push(newlines);
                newlines += count_newlines(block);
            }
            pos += len as u64;
        }
        index.push(newlines);
        let _ = self.newline_index.set(index);
        Ok(())
    }

    fn newlines_in(&self, origin: Origin, range: Range<u64>) -> Option<u64> {
        if origin == Origin::Added {
            let added = self.added.read().unwrap();
            return Some(count_newlines(
                &added[range.start as usize..range.end as usize],
            ));
        }
        let count = |range: Range<u64>| {
            let mut buf = vec![0; (range.end - range.start) as usize];
            self.read(Origin::File, range.start, &mut buf).ok()?;
            Some(count_newlines(&buf))
        };
        if range.end - range.start <= INDEX_BLOCK {
            return count(range);
        }
        let index = self.newline_index.get()?;
        let before = |pos: u64| {
            let block = pos / INDEX_BLOCK;
            Some(index[block as usize] + count(block * INDEX_BLOCK..pos)?)
        };
        Some(before(range.end)? - before(range.start)?)
    }
}

fn count_newlines(text: &[u8]) -> u64 {
    memchr::memchr_iter(b'\n', text).count() as u64
}

#[cfg(unix)]
fn read_exact_at(file: &File, pos: u64, out: &mut [u8]) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, out, pos)
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut pos: u64, mut out: &mut [u8]) -> io::Result<()> {
    while !out.is_empty() {
        match std::os::windows::fs::FileExt::seek_read(file, out, pos) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                pos += n as u64;
                out = &mut out[n..];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn write_all_at(file: &File, pos: u64, text: &[u8]) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, text, pos)
}

#[cfg(windows)]
fn write_all_at(file: &File, mut pos: u64, mut text: &[u8]) -> io::Result<()> {
    while !text.is_empty() {
        match std::os::windows::fs::FileExt::seek_write(file, text, pos) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                pos += n as u64;
                text = &text[n..];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Fills `out` with the text that starts at `pos` in the document made up of `pieces`.
fn read_pieces(storage: &Storage, pieces: &[Piece], pos: u64, out: &mut [u8]) -> io::Result<()> {
    let mut filled = 0;
    let mut piece_start = 0;
    for piece in pieces {
        if filled == out.len() {
            break;
        }
        let skipped = (pos + filled as u64).saturating_sub(piece_start);
        if skipped < piece.len {
            let n = (piece.len - skipped).min((out.len() - filled) as u64) as usize;
            let target = &mut out[filled..filled + n];
            storage.read(piece.origin, piece.start + skipped, target)?;
            filled += n;
        }
        piece_start += piece.len;
    }
    debug_assert_eq!(filled, out.len());
    Ok(())
}

/// One undoable change: `old` was replaced by `new` at `pos`.
struct Edit {
    pos: u64,
    old: Vec<Piece>,
    new: Vec<Piece>,
    /// Revisions of the document on either side of the change.
    before: u64,
    after: u64,
}

pub struct Buffer {
    storage: Arc<Storage>,
    pieces: Vec<Piece>,
    len: u64,
    has_bom: bool,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    /// Whether the next edit may be merged into the last undo step.
    group_open: bool,
    revision: u64,
    last_revision: u64,
    saved_revision: u64,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::from_storage(FileText::Memory(Vec::new()), 0, false)
    }
}

impl Buffer {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let mut len = metadata.len();
        let text = if len <= IN_MEMORY_LIMIT {
            let mut text = Vec::with_capacity(len as usize);
            io::Read::read_to_end(&mut &file, &mut text)?;
            len = text.len() as u64;
            FileText::Memory(text)
        } else {
            FileText::Disk(file)
        };

        let mut head = [0; 3];
        let head = &mut head[..len.min(3) as usize];
        match &text {
            FileText::Memory(text) => head.copy_from_slice(&text[..head.len()]),
            FileText::Disk(file) => read_exact_at(file, 0, head)?,
        }
        if head.starts_with(b"\xFF\xFE") || head.starts_with(b"\xFE\xFF") {
            return Err(io::Error::other("UTF-16 files are not supported"));
        }
        let has_bom = head == UTF8_BOM;
        Ok(Self::from_storage(text, len, has_bom))
    }

    fn from_storage(file: FileText, file_len: u64, has_bom: bool) -> Self {
        let in_memory = matches!(file, FileText::Memory(_));
        let storage = Arc::new(Storage {
            file,
            file_len,
            added: RwLock::default(),
            newline_index: OnceLock::new(),
        });
        if in_memory {
            // Quick, and cannot fail.
            let shared = storage.clone();
            let _ = shared.build_newline_index();
        }
        let bom_len = if has_bom { UTF8_BOM.len() as u64 } else { 0 };
        let len = file_len - bom_len;
        let pieces = if len > 0 {
            vec![Piece::new(Origin::File, bom_len, len)]
        } else {
            Vec::new()
        };
        Self {
            storage,
            pieces,
            len,
            has_bom,
            undo: Vec::new(),
            redo: Vec::new(),
            group_open: false,
            revision: 0,
            last_revision: 0,
            saved_revision: 0,
        }
    }

    pub fn storage(&self) -> &Arc<Storage> {
        &self.storage
    }

    pub fn needs_newline_index(&self) -> bool {
        self.storage.newline_index.get().is_none()
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the text in `range`, clamped to the document.
    pub fn read(&self, range: Range<u64>) -> io::Result<Vec<u8>> {
        let end = range.end.min(self.len);
        let start = range.start.min(end);
        let mut out = vec![0; (end - start) as usize];
        read_pieces(&self.storage, &self.pieces, start, &mut out)?;
        Ok(out)
    }

    /// Like [`Self::read`], for showing text: what cannot be read shows up as NUL characters.
    pub fn peek(&self, range: Range<u64>) -> Vec<u8> {
        let len = range.end.min(self.len).saturating_sub(range.start) as usize;
        self.read(range).unwrap_or_else(|_| vec![0; len])
    }

    /// Number of newlines before `pos`, or `None` while the index is still being built.
    pub fn line_of(&mut self, pos: u64) -> Option<u64> {
        let mut lines = 0;
        let mut piece_start = 0;
        for piece in &mut self.pieces {
            let n = (pos - piece_start).min(piece.len);
            if n < piece.len {
                let range = piece.start..piece.start + n;
                return Some(lines + self.storage.newlines_in(piece.origin, range)?);
            }
            if piece.newlines.is_none() {
                let range = piece.start..piece.start + piece.len;
                piece.newlines = self.storage.newlines_in(piece.origin, range);
            }
            lines += piece.newlines?;
            piece_start += piece.len;
        }
        Some(lines)
    }

    /// Replaces the text in `range`. Consecutive edits with `mergeable` set that touch each other
    /// become a single undo step.
    pub fn replace(&mut self, range: Range<u64>, text: &[u8], mergeable: bool) {
        if range.is_empty() && text.is_empty() {
            return;
        }
        let new = if text.is_empty() {
            Vec::new()
        } else {
            let mut added = self.storage.added.write().unwrap();
            let start = added.len() as u64;
            added.extend_from_slice(text);
            vec![Piece::new(Origin::Added, start, text.len() as u64)]
        };
        let old = self.splice(range.clone(), &new);

        let before = self.revision;
        self.last_revision += 1;
        self.revision = self.last_revision;
        self.redo.clear();

        let merge = mergeable && self.group_open;
        self.group_open = mergeable;
        if merge && let Some(last) = self.undo.last_mut() {
            let merged = if old.is_empty() && range.start == last.pos + total_len(&last.new) {
                append_pieces(&mut last.new, new.iter().copied());
                true
            } else if new.is_empty() && last.new.is_empty() && range.end == last.pos {
                let mut joined = old.clone();
                append_pieces(&mut joined, last.old.drain(..));
                last.old = joined;
                last.pos = range.start;
                true
            } else if new.is_empty() && last.new.is_empty() && range.start == last.pos {
                append_pieces(&mut last.old, old.iter().copied());
                true
            } else {
                false
            };
            if merged {
                last.after = self.revision;
                return;
            }
        }
        self.undo.push(Edit {
            pos: range.start,
            old,
            new,
            before,
            after: self.revision,
        });
    }

    /// Makes the next edit start a new undo step.
    pub fn end_undo_group(&mut self) {
        self.group_open = false;
    }

    /// Undoes one step and returns the range of the text that was brought back.
    pub fn undo(&mut self) -> Option<Range<u64>> {
        let edit = self.undo.pop()?;
        let end = edit.pos + total_len(&edit.new);
        self.splice(edit.pos..end, &edit.old);
        self.revision = edit.before;
        self.group_open = false;
        let restored = edit.pos..edit.pos + total_len(&edit.old);
        self.redo.push(edit);
        Some(restored)
    }

    pub fn redo(&mut self) -> Option<Range<u64>> {
        let edit = self.redo.pop()?;
        let end = edit.pos + total_len(&edit.old);
        self.splice(edit.pos..end, &edit.new);
        self.revision = edit.after;
        self.group_open = false;
        let restored = edit.pos..edit.pos + total_len(&edit.new);
        self.undo.push(edit);
        Some(restored)
    }

    pub fn is_modified(&self) -> bool {
        self.revision != self.saved_revision
    }

    pub fn mark_saved(&mut self, revision: u64) {
        self.saved_revision = revision;
    }

    /// Captures the current text for saving. Later edits do not affect it.
    pub fn snapshot(&mut self) -> Snapshot {
        self.group_open = false;
        Snapshot {
            storage: self.storage.clone(),
            pieces: self.pieces.clone(),
            has_bom: self.has_bom,
            revision: self.revision,
        }
    }

    /// Swaps the pieces covering `range` for `new` and returns the old ones.
    fn splice(&mut self, range: Range<u64>, new: &[Piece]) -> Vec<Piece> {
        let first = self.split_at(range.start);
        let last = self.split_at(range.end);
        let old = self
            .pieces
            .splice(first..last, new.iter().copied())
            .collect();
        self.len = self.len - (range.end - range.start) + total_len(new);
        // Back to front, because joining removes a piece.
        self.join_at(first + new.len());
        self.join_at(first);
        old
    }

    /// Makes sure a piece starts at `pos` and returns its index.
    fn split_at(&mut self, pos: u64) -> usize {
        let mut piece_start = 0;
        for (i, piece) in self.pieces.iter_mut().enumerate() {
            if pos == piece_start {
                return i;
            }
            if pos < piece_start + piece.len {
                let n = pos - piece_start;
                let tail = Piece::new(piece.origin, piece.start + n, piece.len - n);
                *piece = Piece::new(piece.origin, piece.start, n);
                self.pieces.insert(i + 1, tail);
                return i + 1;
            }
            piece_start += piece.len;
        }
        self.pieces.len()
    }

    fn join_at(&mut self, i: usize) {
        if i == 0 || i >= self.pieces.len() {
            return;
        }
        let next = self.pieces[i];
        if self.pieces[i - 1].try_append(&next) {
            self.pieces.remove(i);
        }
    }
}

/// The text of a document at one point in time.
pub struct Snapshot {
    storage: Arc<Storage>,
    pieces: Vec<Piece>,
    has_bom: bool,
    pub revision: u64,
}

impl Snapshot {
    /// Size of the file this makes.
    pub fn file_len(&self) -> u64 {
        self.bom().len() as u64 + total_len(&self.pieces)
    }

    fn bom(&self) -> &'static [u8] {
        if self.has_bom { UTF8_BOM } else { b"" }
    }

    /// Fills an empty file with the text. Large files are written by several threads, which is
    /// many times faster than one as long as the operating system can cache the data.
    pub fn write_to(&self, file: &File) -> io::Result<()> {
        let bom = self.bom();
        let text_start = bom.len() as u64;
        let len = total_len(&self.pieces);
        file.set_len(text_start + len)?;
        write_all_at(file, 0, bom)?;

        let chunks = len.div_ceil(COPY_CHUNK as u64);
        let next_chunk = AtomicU64::new(0);
        let copy = || {
            let mut buf = vec![0; len.min(COPY_CHUNK as u64) as usize];
            loop {
                let chunk = next_chunk.fetch_add(1, Ordering::Relaxed);
                if chunk >= chunks {
                    return Ok(());
                }
                let pos = chunk * COPY_CHUNK as u64;
                let n = (len - pos).min(COPY_CHUNK as u64) as usize;
                let result = read_pieces(&self.storage, &self.pieces, pos, &mut buf[..n])
                    .and_then(|()| write_all_at(file, text_start + pos, &buf[..n]));
                if result.is_err() {
                    // Stop the other threads too.
                    next_chunk.store(chunks, Ordering::Relaxed);
                    return result;
                }
            }
        };
        let extra_threads = chunks.saturating_sub(1).min(WRITERS - 1);
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..extra_threads).map(|_| scope.spawn(copy)).collect();
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .fold(copy(), io::Result::and)
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tiny deterministic random number generator.
    pub(crate) struct Rng(pub u64);

    impl Rng {
        pub(crate) fn below(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            (z ^ (z >> 31)) % n
        }
    }

    pub(crate) fn buffer(text: &[u8]) -> Buffer {
        Buffer::from_storage(FileText::Memory(text.to_vec()), text.len() as u64, false)
    }

    fn text(buffer: &Buffer) -> Vec<u8> {
        buffer.read(0..buffer.len()).unwrap()
    }

    #[test]
    fn behaves_like_a_vec() {
        let mut rng = Rng(1);
        let mut expected = b"one\ntwo\nthree\n".repeat(20);
        let mut buffer = buffer(&expected);
        let mut history = vec![expected.clone()];

        for _ in 0..2000 {
            let start = rng.below(expected.len() as u64 + 1);
            let end = start + rng.below((expected.len() as u64 - start).min(12) + 1);
            let insert = &b"x\nyz\n"[..rng.below(6) as usize];
            if start == end && insert.is_empty() {
                continue;
            }
            buffer.replace(start..end, insert, false);
            expected.splice(start as usize..end as usize, insert.iter().copied());
            history.push(expected.clone());

            assert_eq!(buffer.len(), expected.len() as u64);
            let pos = rng.below(expected.len() as u64 + 1);
            assert_eq!(
                buffer.line_of(pos),
                Some(count_newlines(&expected[..pos as usize]))
            );
        }
        assert_eq!(text(&buffer), expected);

        for state in history.iter().rev().skip(1) {
            buffer.undo().unwrap();
            assert_eq!(&text(&buffer), state);
        }
        assert!(buffer.undo().is_none());
        assert!(!buffer.is_modified());
        assert_eq!(buffer.pieces.len(), 1, "undo joins split pieces again");
        for state in history.iter().skip(1) {
            buffer.redo().unwrap();
            assert_eq!(&text(&buffer), state);
        }
    }

    #[test]
    fn typing_is_one_undo_step() {
        let mut buffer = buffer(b"ab");
        for (i, c) in b"hello".iter().enumerate() {
            let pos = 1 + i as u64;
            buffer.replace(pos..pos, &[*c], true);
        }
        assert_eq!(text(&buffer), b"ahellob");
        assert_eq!(buffer.pieces.len(), 3);
        for end in (1..=6).rev() {
            buffer.replace(end - 1..end, b"", true);
        }
        assert_eq!(text(&buffer), b"b");
        buffer.undo();
        assert_eq!(text(&buffer), b"ahellob");
        buffer.undo();
        assert_eq!(text(&buffer), b"ab");
        assert!(buffer.undo().is_none());
    }

    #[test]
    fn modified_follows_undo_and_saves() {
        let mut buffer = buffer(b"");
        assert!(!buffer.is_modified());
        buffer.replace(0..0, b"a", true);
        let snapshot = buffer.snapshot();
        buffer.replace(1..1, b"b", true);
        buffer.mark_saved(snapshot.revision);
        assert!(buffer.is_modified());
        buffer.undo();
        assert!(!buffer.is_modified());
        buffer.undo();
        assert!(buffer.is_modified());

        let mut saved = [0; 1];
        read_pieces(&snapshot.storage, &snapshot.pieces, 0, &mut saved).unwrap();
        assert_eq!((snapshot.file_len(), &saved), (1, b"a"));
    }
}
