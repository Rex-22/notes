//! Runs the whole app without a window: input comes from the test, and frames go to an image.

use crate::{add_notes, session::Session, ui};
use bevy::{
    camera::RenderTarget,
    core_pipeline::mip_generation::experimental::depth::DownsampleDepthPipelines,
    input::{
        ButtonState,
        keyboard::{Key, KeyboardInput},
        mouse::{MouseButtonInput, MouseScrollUnit, MouseWheel},
        touch::TouchPhase,
    },
    prelude::*,
    render::{
        RenderApp,
        render_resource::TextureFormat,
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
    window::{ExitCondition, PrimaryWindow},
    winit::WinitPlugin,
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const SIZE: UVec2 = UVec2::new(900, 600);

#[derive(Resource, Default)]
struct Captured(Option<Image>);

struct Notes {
    app: App,
    window: Entity,
    target: Handle<Image>,
}

impl Notes {
    fn start(path: Option<&Path>) -> Self {
        let mut session = Session::default();
        if let Some(path) = path {
            session.open(path.into());
        }
        let window = WindowPlugin {
            primary_window: Some(Window {
                resolution: SIZE.into(),
                ..default()
            }),
            exit_condition: ExitCondition::DontExit,
            close_when_requested: false,
            ..default()
        };
        let mut app = App::new();
        app.add_plugins(DefaultPlugins.set(window).disable::<WinitPlugin>());
        add_notes(&mut app, session);
        app.init_resource::<Captured>();
        let image = Image::new_target_texture(SIZE.x, SIZE.y, TextureFormat::Rgba8UnormSrgb, None);
        let target = app.world_mut().resource_mut::<Assets<Image>>().add(image);
        let render_target = RenderTarget::Image(target.clone().into());
        app.add_systems(
            PostStartup,
            move |camera: Single<Entity, With<Camera>>, mut commands: Commands| {
                // Bevy only picks cameras that draw to a window by itself.
                commands
                    .entity(*camera)
                    .insert((render_target.clone(), IsDefaultUiCamera));
            },
        );
        app.finish();
        app.cleanup();
        app.update();

        let world = app.world_mut();
        let window = world
            .query_filtered::<Entity, With<PrimaryWindow>>()
            .single(world)
            .unwrap();
        let mut notes = Self {
            app,
            window,
            target,
        };
        for _ in 0..10 {
            notes.app.update();
        }
        notes
    }

    fn session(&mut self) -> Mut<'_, Session> {
        self.app.world_mut().resource_mut::<Session>()
    }

    fn text(&mut self) -> String {
        let buffer = &self.session().into_inner().editor.buffer;
        String::from_utf8(buffer.read(0..buffer.len()).unwrap()).unwrap()
    }

    fn key(&mut self, key_code: KeyCode, logical_key: Key, text: Option<&str>) {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.app.world_mut().write_message(KeyboardInput {
                key_code,
                logical_key: logical_key.clone(),
                state,
                text: text.map(Into::into),
                repeat: false,
                window: self.window,
            });
            self.app.update();
        }
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            let c = c.to_string();
            self.key(KeyCode::F35, Key::Character(c.as_str().into()), Some(&c));
        }
    }

    fn hold(&mut self, key_code: KeyCode, held: bool) {
        self.app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key: Key::Fn,
            state: if held {
                ButtonState::Pressed
            } else {
                ButtonState::Released
            },
            text: None,
            repeat: false,
            window: self.window,
        });
        self.app.update();
    }

    fn shortcut(&mut self, letter: &str) {
        let modifier = if cfg!(target_os = "macos") {
            KeyCode::SuperLeft
        } else {
            KeyCode::ControlLeft
        };
        self.hold(modifier, true);
        self.key(KeyCode::F35, Key::Character(letter.into()), Some(letter));
        self.hold(modifier, false);
    }

    fn move_mouse(&mut self, x: f32, y: f32) {
        self.app.world_mut().write_message(CursorMoved {
            window: self.window,
            position: Vec2::new(x, y),
            delta: None,
        });
        self.app.update();
    }

    fn button(&mut self, state: ButtonState) {
        self.app.world_mut().write_message(MouseButtonInput {
            button: MouseButton::Left,
            state,
            window: self.window,
        });
        self.app.update();
    }

    fn click(&mut self, x: f32, y: f32) {
        self.move_mouse(x, y);
        self.button(ButtonState::Pressed);
        self.button(ButtonState::Released);
    }

    fn wheel(&mut self, pixels: f32) {
        self.app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: pixels,
            window: self.window,
            phase: TouchPhase::Moved,
        });
        self.app.update();
    }

    fn wait_until(&mut self, done: impl Fn(&Session) -> bool) {
        let start = Instant::now();
        while !done(&self.session()) {
            assert!(start.elapsed() < Duration::from_secs(20), "timed out");
            self.app.update();
        }
    }

    /// Returns the pixels on screen. Also saves them as `<name>.ppm` in `NOTES_SCREENSHOTS`.
    fn screenshot(&mut self, name: &str) -> Vec<u8> {
        let target = self.target.clone();
        self.app.world_mut().resource_mut::<Captured>().0 = None;
        self.app
            .world_mut()
            .spawn(Screenshot::image(target))
            .observe(
                |captured: On<ScreenshotCaptured>, mut store: ResMut<Captured>| {
                    store.0 = Some(captured.image.clone());
                },
            );
        let start = Instant::now();
        let pixels = loop {
            self.app.update();
            if let Some(image) = self.app.world_mut().resource_mut::<Captured>().0.take() {
                break image.data.unwrap();
            }
            assert!(start.elapsed() < Duration::from_secs(20), "no screenshot");
        };
        if let Some(directory) = std::env::var_os("NOTES_SCREENSHOTS") {
            let mut file = format!("P6 {} {} 255\n", SIZE.x, SIZE.y).into_bytes();
            file.extend(pixels.chunks(4).flat_map(|pixel| &pixel[..3]));
            std::fs::write(Path::new(&directory).join(format!("{name}.ppm")), file).unwrap();
        }
        pixels
    }
}

fn file(name: &str, content: &[u8]) -> PathBuf {
    let path = std::env::temp_dir().join(format!("notes-ui-{}-{name}", std::process::id()));
    std::fs::write(&path, content).unwrap();
    path
}

#[test]
#[ignore = "needs a GPU"]
fn edit_and_save() {
    let content = "Hello\tworld\nunicode: héllo 漢字 😀\n\nlast line\n";
    let path = file("small.txt", content.as_bytes());
    let mut notes = Notes::start(Some(&path));
    let before = notes.screenshot("1-open");
    let renderer = notes.app.sub_app(RenderApp).world();
    assert!(
        !renderer.contains_resource::<DownsampleDepthPipelines>(),
        "compiles shaders that are slow on Windows"
    );

    // Clicking puts the caret where the text is, and typing goes there.
    let row = |row: f32| 30.0 + (row + 0.5) * ui::ROW_HEIGHT;
    notes.click(6.0 + 3.2 * ui::CELL_WIDTH, row(0.0));
    assert_eq!(notes.session().editor.caret, 3);
    notes.click(500.0, row(1.0));
    let end_of_second = "Hello\tworld\nunicode: héllo 漢字 😀".len() as u64;
    assert_eq!(notes.session().editor.caret, end_of_second);
    notes.click(100.0, row(2.0));
    notes.type_text("typed é");
    notes.key(KeyCode::Enter, Key::Enter, Some("\r"));
    notes.key(KeyCode::Tab, Key::Tab, Some("\t"));
    let expected = content.replace("\n\nlast", "\ntyped é\n\t\nlast");
    assert_eq!(notes.text(), expected);

    // Dragging selects.
    notes.move_mouse(6.0 + 2.0 * ui::CELL_WIDTH, row(0.0));
    notes.button(ButtonState::Pressed);
    notes.move_mouse(6.0 + 7.2 * ui::CELL_WIDTH, row(1.0));
    notes.button(ButtonState::Released);
    assert_eq!(notes.session().editor.selection(), 2..19);
    // Not `assert_ne`, which would print all pixels.
    assert!(
        before != notes.screenshot("2-selection"),
        "nothing is drawn"
    );

    // Leaving asks, and saving writes the file.
    notes.shortcut("n");
    assert!(notes.session().prompt.is_some());
    notes.screenshot("3-question");
    notes.key(KeyCode::Escape, Key::Escape, None);
    assert!(notes.session().prompt.is_none());
    notes.shortcut("s");
    notes.wait_until(Session::is_safe_to_quit);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    notes.shortcut("z");
    assert!(!notes.session().is_safe_to_quit());

    // Buttons work: "New" asks because of the undo, "Don't Save" discards it.
    notes.click(25.0, 15.0);
    assert!(notes.session().prompt.is_some());
    notes.session().answer(1);
    assert_eq!(notes.text(), "");
    std::fs::remove_file(path).unwrap();
}

/// Opens the file in `NOTES_LARGE_FILE`, or a file of 100 MB.
#[test]
#[ignore = "needs a GPU"]
fn large_files_are_smooth() {
    let given = std::env::var_os("NOTES_LARGE_FILE").map(PathBuf::from);
    let line = "The quick brown fox jumps over the lazy dog, again and again.\n";
    let path = given
        .clone()
        .unwrap_or_else(|| file("large.txt", line.repeat(1_600_000).as_bytes()));
    let mut notes = Notes::start(Some(&path));
    notes.wait_until(|session| !session.editor.buffer.needs_newline_index());

    let mut measure = |what: &str, step: &mut dyn FnMut(&mut Notes, usize)| {
        let mut times: Vec<_> = (0..300)
            .map(|i| {
                let start = Instant::now();
                step(&mut notes, i);
                start.elapsed()
            })
            .collect();
        times.sort();
        let (median, slow) = (times[150], times[296]);
        println!(
            "{what:<10} median {median:>9.2?}   99% {slow:>9.2?}   max {:>9.2?}",
            times[299]
        );
        assert!(median < Duration::from_millis(16), "{what} stutters");
    };
    measure("idle", &mut |notes, _| notes.app.update());
    measure("scroll", &mut |notes, _| notes.wheel(-87.0));
    measure("jump", &mut |notes, i| {
        notes
            .session()
            .editor
            .scroll_to((i * 37 % 300) as f64 / 300.0);
        notes.app.update();
    });
    measure("type", &mut |notes, _| notes.type_text("x"));
    notes.screenshot("4-large");
    drop(notes);
    if given.is_none() {
        std::fs::remove_file(path).unwrap();
    }
}
