#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod events;
#[cfg(test)]
mod headless;
mod input;
#[cfg(target_os = "macos")]
mod macos;
mod session;
mod ui;

use bevy::{
    prelude::*,
    render::{
        RenderApp, RenderPlugin, RenderStartup,
        batching::gpu_preprocessing::{GpuPreprocessingMode, GpuPreprocessingSupport},
        init_gpu_resource,
        settings::{MemoryHints, PowerPreference, WgpuSettings},
    },
    ui::UiSystems,
    window::{ExitCondition, RequestRedraw},
    winit::{EventLoopProxyWrapper, UpdateMode, WinitSettings},
};
use session::Session;
use std::{num::NonZero, time::Duration};

fn main() -> AppExit {
    let mut session = Session::default();
    if let Some(path) = std::env::args_os().nth(1) {
        session.open(path.into());
    }

    let window = WindowPlugin {
        primary_window: Some(Window {
            title: "Notes".into(),
            name: Some("notes".into()),
            resolution: (900, 600).into(),
            resize_constraints: WindowResizeConstraints {
                min_width: 360.0,
                min_height: 200.0,
                ..default()
            },
            ime_enabled: true,
            // Fewer frames in flight take less memory and show key presses sooner.
            desired_maximum_frame_latency: NonZero::new(1),
            ..default()
        }),
        // The session decides when to quit.
        exit_condition: ExitCondition::DontExit,
        close_when_requested: false,
        ..default()
    };
    let render = RenderPlugin {
        render_creation: WgpuSettings {
            power_preference: PowerPreference::LowPower,
            memory_hints: MemoryHints::MemoryUsage,
            ..default()
        }
        .into(),
        ..default()
    };
    // Only do something when something happens.
    let idle = UpdateMode::reactive_low_power(Duration::MAX);

    let mut app = App::new();
    app.add_plugins(DefaultPlugins.set(window).set(render))
        .insert_resource(WinitSettings {
            focused_mode: idle,
            unfocused_mode: idle,
        });
    add_notes(&mut app, session);

    events::set_waker((**app.world().resource::<EventLoopProxyWrapper>()).clone());
    #[cfg(target_os = "macos")]
    macos::install();

    let exit = app.run();
    notes::storage::finish_saves();
    exit
}

/// Adds everything that is specific to this app.
fn add_notes(app: &mut App, session: Session) {
    // Bevy's built-in font has nothing beyond ASCII.
    let font = Font::from_bytes(include_bytes!("../assets/FiraMono-Medium.ttf").to_vec());
    let _ = app
        .world_mut()
        .resource_mut::<Assets<Font>>()
        .insert(AssetId::default(), font);

    app.insert_resource(ClearColor(Color::WHITE))
        .insert_resource(session)
        .init_resource::<ui::Screen>()
        .add_systems(Startup, ui::setup)
        .add_systems(
            Update,
            (
                session::handle_events,
                session::handle_window_messages,
                input::keyboard,
                input::mouse,
                session::open_dialog,
                ui::refresh,
                session::quit,
                warm_up,
            )
                .chain(),
        )
        .add_systems(PostUpdate, ui::draw_caret.after(UiSystems::PostLayout));
    app.sub_app_mut(RenderApp).add_systems(
        RenderStartup,
        disable_culling.after(init_gpu_resource::<GpuPreprocessingSupport>),
    );
}

/// Culling is for 3D scenes. DirectX needs minutes to compile its shaders, and nothing is drawn
/// until that is done.
fn disable_culling(mut support: ResMut<GpuPreprocessingSupport>) {
    if support.is_culling_supported() {
        support.max_supported_mode = GpuPreprocessingMode::PreprocessingOnly;
    }
}

/// Draws a few frames at the start, because fonts and shaders are not ready for the first one.
fn warm_up(mut frames: Local<u32>, mut redraw: MessageWriter<RequestRedraw>) {
    if *frames < 10 {
        *frames += 1;
        redraw.write(RequestRedraw);
    }
}
