# Notes

A text editor like the old Notepad: it opens, edits and saves plain text files, and does nothing
else. It runs on Windows, macOS and Linux, and does not care how large a file is.

Download it from the [releases](https://github.com/Rex-22/notes/releases). The programs are not
signed, so macOS and Windows ask for confirmation the first time.

## Using it

Open files with the button, by dropping them on the window, or with `notes file.txt`.

| Keys (Cmd instead of Ctrl on macOS) |                     |
| ----------------------------------- | ------------------- |
| Ctrl+N, Ctrl+O                      | New, open           |
| Ctrl+S, Ctrl+Shift+S                | Save, save as       |
| Ctrl+Z, Ctrl+Y or Ctrl+Shift+Z      | Undo, redo          |
| Ctrl+X, Ctrl+C, Ctrl+V              | Cut, copy, paste    |
| Ctrl+A                              | Select everything   |
| Ctrl+Q                              | Quit                |

Good to know:

- Text is UTF-8. Bytes that are not are shown as `�` and saved unchanged. UTF-16 is not supported.
- Lines do not wrap. Lines longer than about 4000 characters are shown in several rows.
- Files over 8 MB are read from the disk as needed. If another program changes such a file in place
  while it is open, the changes show up in the editor. Saving asks before overwriting them.

## How it works

- `buffer.rs`: The document is a piece table. It starts as a single reference to the whole file, and
  edits only rearrange references, so nothing has to be loaded.
- `rows.rs`: Finds the rows around a position by looking at a few kilobytes of text.
- `editor.rs`: The caret, selection and scrolling.
- `storage.rs`: Saves to a temporary file that then replaces the original.
- `session.rs`, `input.rs`, `ui.rs`: The app, made with [Bevy](https://bevy.org). Only the rows on
  screen exist as entities, and nothing is drawn while nothing happens.

## Development

```sh
git config core.hooksPath .githooks   # once, after cloning
cargo run --release -- file.txt
cargo test
cargo test --release -- --ignored     # needs a GPU and 2 GB of disk space
```

On Linux, install `libfontconfig1-dev`, `libwayland-dev` and `libxkbcommon-dev` first.

Commits follow [Conventional Commits](https://www.conventionalcommits.org). The hooks check that,
and refuse to credit AI agents.

To make a release, move the entries under "Unreleased" in `CHANGELOG.md` to a new version, set the
same version in `Cargo.toml`, commit, and push a tag:

```sh
git tag v0.2.0 && git push origin main v0.2.0
```

GitHub then builds the programs and publishes them with the notes from the changelog.
