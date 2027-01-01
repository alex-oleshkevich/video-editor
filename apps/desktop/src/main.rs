#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod account;
mod agent_layer;
mod app;
mod assets;
mod assistant;
mod color_match;
mod creation;
mod cut;
mod echo;
mod editor;
mod files;
mod grid;
mod insert;
mod language;
mod library;
mod mac_menu;
mod media_library;
mod model_menu;
mod parts;
mod playback;
mod previews;
mod projects;
mod review;
mod see;
mod session;
mod settings;
mod theme;

use std::path::PathBuf;

use anyhow::Result;
use gpui::{App, AppContext, Bounds, WindowBounds, WindowDecorations, WindowOptions, px, size};
use gpui_component::{Root, TitleBar};
use tracing_subscriber::filter::{FilterExt, LevelFilter, filter_fn};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer, fmt, registry};

use crate::app::Workspace;
use crate::assets::Assets;
use crate::language::tr;
use crate::settings::Settings;

const WINDOW_WIDTH: f32 = 1440.0;
const WINDOW_HEIGHT: f32 = 900.0;
const MIN_WINDOW_WIDTH: f32 = 1100.0;
const MIN_WINDOW_HEIGHT: f32 = 640.0;

/// These libraries log whole messages, and a message can hold what the person wrote or said. No
/// setting of `RUST_LOG` turns them on.
fn logs_messages(target: &str) -> bool {
    [
        "agent_client_protocol",
        "rmcp",
        "tungstenite",
        "tokio_tungstenite",
    ]
    .iter()
    .any(|library| target.starts_with(library))
}

fn main() -> Result<()> {
    // The bridge owns the standard output, so nothing may print before it.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|argument| argument == editor_agent::TOOLS_ARGUMENT)
    {
        return editor_agent::run_tools_bridge();
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    if let Some(result) = editor_media::speech_worker() {
        return result;
    }

    // Without a level of its own this filter would let every record of `log` through to the check.
    let is_loggable =
        filter_fn(|record| !logs_messages(record.target())).with_max_level_hint(LevelFilter::TRACE);
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("warn"))
        .and(is_loggable);
    let agent_log = files::AgentLog::start();
    let agent_steps = fmt::layer()
        .with_ansi(false)
        .with_writer(move || agent_log.clone())
        .with_filter(EnvFilter::new(
            "off,editor_agent::builtin=debug,editor_agent::openrouter=debug",
        ));
    // The file goes first: the fields of a span are formatted once, and it takes no colors.
    registry()
        .with(agent_steps)
        .with(fmt::layer().with_filter(filter))
        .init();

    let project = std::env::args_os().nth(1).map(PathBuf::from);
    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx| {
            if let Err(error) = start(project, cx) {
                tracing::error!(error = format!("{error:#}"), "cannot start");
                cx.quit();
            }
        });

    // libEGL can abort in its own exit handler once the window system is gone, so the handlers of
    // the libraries are not run. GPUI may stop waiting for the quit handlers: finish their work here.
    #[cfg(target_os = "linux")]
    {
        settings::flush();
        creation::flush_waiting();
        session::write_waiting();
        account::flush_ledger();
        _exit(0);
    }
    #[cfg(not(target_os = "linux"))]
    Ok(())
}

#[cfg(target_os = "linux")]
unsafe extern "C" {
    safe fn _exit(status: i32) -> !;
}

fn start(project: Option<PathBuf>, cx: &mut App) -> Result<()> {
    let settings = Settings::load();
    settings.language.use_everywhere();
    cx.set_global(settings);
    settings::find_installed_agent(cx);
    assets::load_fonts(cx)?;
    gpui_component::init(cx);
    theme::init(cx);
    if cfg!(target_os = "macos") {
        mac_menu::init(cx);
    }
    editor::bind_keys(cx);
    creation::init(cx);
    media_library::init(cx);
    projects::init(cx);
    // Its own handler: the time GPUI gives to quit must not run out on a large project first.
    cx.on_app_quit(|cx| {
        settings::sign_in::end_all(cx);
        cx.background_spawn(async {
            settings::flush();
            creation::flush_waiting();
        })
    })
    .detach();
    // Never behind the ledger: a busy budget file holds its flush for longer than that time.
    cx.on_app_quit(|cx| {
        cx.background_spawn(async {
            session::write_waiting();
        })
    })
    .detach();
    cx.on_app_quit(|cx| cx.background_spawn(async { account::flush_ledger() }))
        .detach();

    let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
        app_id: Some("video-editor".into()),
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    };
    let opening = cx.open_window(options, |window, cx| {
        window.set_window_title(tr("Video Editor", "Видеоредактор"));
        editor_engine::warm_up_preview();
        let workspace = cx.new(|cx| Workspace::new(project, window, cx));
        cx.new(|cx| Root::new(workspace, window, cx))
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            tracing::error!(error = format!("{error:#}"), "cannot open the window");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
    cx.activate(true);

    Ok(())
}
