//! Checks the promise the editor is built around: a 1 GB file opens, edits and saves without
//! waiting. Needs 2 GB of disk space, so it only runs when asked for:
//!
//! ```sh
//! cargo test --release --test large_file -- --ignored --nocapture
//! ```

use notes::{
    buffer::Buffer,
    editor::{Editor, Motion},
    storage,
};
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    time::{Duration, Instant},
};

const SIZE: u64 = 1 << 30;
/// A frame at 60 Hz. No single interaction may take longer.
const FRAME: Duration = Duration::from_millis(16);

fn timed<T>(what: &str, limit: Duration, run: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = run();
    let time = start.elapsed();
    println!("{what:<44} {time:>10.2?}");
    assert!(time < limit, "{what} took {time:?}, more than {limit:?}");
    result
}

#[test]
#[ignore = "writes 2 GB to disk"]
fn one_gigabyte() {
    let directory = std::env::temp_dir().join(format!("notes-large-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let path = directory.join("large.txt");
    let mut file = BufWriter::with_capacity(1 << 20, File::create(&path).unwrap());
    let mut written = 0;
    for line in 0u64.. {
        let text = format!("{line:>10} The quick brown fox jumps over the lazy dog.\n");
        file.write_all(text.as_bytes()).unwrap();
        written += text.len() as u64;
        if written >= SIZE {
            break;
        }
    }
    file.into_inner().unwrap().sync_all().unwrap();

    let mut editor = timed("open and show the first screen", FRAME, || {
        let mut editor = Editor::new(Buffer::open(&path).unwrap());
        editor.resize(60.0, 200);
        assert_eq!(editor.visible_rows().len(), 61);
        editor
    });
    timed(
        "count lines (in the background)",
        Duration::from_secs(5),
        || {
            editor
                .buffer
                .storage()
                .clone()
                .build_newline_index()
                .unwrap();
        },
    );
    timed("jump to the end, type, show", FRAME, || {
        editor.move_caret(Motion::End, false);
        editor.insert("the end");
        editor.visible_rows();
        editor.line_and_column()
    });
    timed("jump to the middle, type, show", FRAME, || {
        editor.scroll_to(0.5);
        let middle = editor.visible_rows()[30].start;
        editor.place_caret(middle, false);
        editor.insert("the middle");
        editor.visible_rows();
        editor.line_and_column()
    });
    timed("select all, delete, undo, show", FRAME, || {
        editor.select_all();
        editor.delete(Motion::Left);
        assert!(editor.buffer.is_empty());
        editor.undo();
        editor.visible_rows();
    });
    timed("jump to the start, type, show", FRAME, || {
        editor.move_caret(Motion::Start, false);
        editor.insert("the start");
        editor.visible_rows();
    });
    let mut times: Vec<_> = (0..5000u64)
        .map(|i| {
            let start = Instant::now();
            editor.place_caret(i * 7_919_317 % (SIZE - 1000), false);
            editor.insert("edit");
            editor.visible_rows();
            start.elapsed()
        })
        .collect();
    times.sort();
    let (median, most, slowest) = (times[2500], times[4950], times[4999]);
    println!(
        "5000 edits all over the file: median {median:.2?}, 99% {most:.2?}, max {slowest:.2?}"
    );
    // The shared machines of GitHub Actions pause now and then, whatever the program does.
    let limited = if std::env::var_os("CI").is_some() {
        most
    } else {
        slowest
    };
    assert!(limited < FRAME, "edits took {limited:?}");

    // Disks differ, so there is no limit here. The interface never waits for this anyway.
    let expected = editor.buffer.len();
    let snapshot = timed("start saving", FRAME, || editor.buffer.snapshot());
    for what in ["save (in the background)", "save again (in the background)"] {
        let start = Instant::now();
        storage::save(&snapshot, &path, |_| {
            println!("{what:<44} {:>10.2?}", start.elapsed());
        })
        .unwrap();
        println!(
            "{:<44} {:>10.2?}",
            "  and flush to the disk",
            start.elapsed()
        );
        assert_eq!(fs::metadata(&path).unwrap().len(), expected);
    }

    drop((editor, snapshot));
    fs::remove_dir_all(directory).unwrap();
}
