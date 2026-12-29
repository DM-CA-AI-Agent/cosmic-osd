// SPDX-License-Identifier: GPL-3.0-only

//! COSMIC's on-screen display: indicators for hotkeys, the questions asked
//! before a session ends, and the password prompt for privileged actions.

mod audio;
mod config;
mod confirm;
mod daemon;
mod display;
mod indicator;
mod keyboard_layout;
mod polkit;
mod sound;
mod task;
mod views;

use std::sync::LazyLock;

use clap::Parser;
use cosmic_comp_config::CosmicCompConfig;
use cosmic_config::{Config, CosmicConfigEntry};
use cosmic_gpui::{Activation, CosmicTheme, Instance, single_instance};
use cosmic_services::airplane_mode::airplane_mode;
use cosmic_services::brightness;
use futures::channel::mpsc;
use futures::{Stream, StreamExt};
use gpui::{App, AppContext, Entity, QuitMode};
use i18n_embed::DesktopLanguageRequester;
use i18n_embed::fluent::{FluentLanguageLoader, fluent_language_loader};
use rust_embed::RustEmbed;

use daemon::{Daemon, Input};
use task::OsdTask;

pub const APP_ID: &str = "com.system76.CosmicOnScreenDisplay";
/// The name other components know the daemon's session bus connection by.
const BUS_NAME: &str = "com.system76.CosmicOsd";

pub static LANG_LOADER: LazyLock<FluentLanguageLoader> =
    LazyLock::new(|| fluent_language_loader!());

#[derive(RustEmbed)]
#[folder = "i18n"]
struct Localizations;

#[macro_export]
macro_rules! fl {
    ($message_id:literal) => {{
        i18n_embed_fl::fl!($crate::LANG_LOADER, $message_id)
    }};

    ($message_id:literal, $($args:expr),*) => {{
        i18n_embed_fl::fl!($crate::LANG_LOADER, $message_id, $($args), *)
    }};
}

#[derive(Parser)]
#[command(author, version, about, long_about = None)]
struct Args {
    #[clap(subcommand)]
    task: Option<OsdTask>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    env_logger::init();
    let requested = DesktopLanguageRequester::requested_languages();
    if let Err(error) = i18n_embed::select(&*LANG_LOADER, &Localizations, &requested) {
        log::warn!("cannot load translations: {error}");
    }

    // D-Bus and other I/O run on tokio; the UI runs on GPUI.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let _guard = runtime.enter();

    let action = args.task.map(|task| task.to_string());
    let (session, activations) =
        match runtime.block_on(single_instance(APP_ID, action.as_deref()))? {
            Instance::Forwarded => return Ok(()),
            Instance::Primary(connection, activations) => (connection, activations),
        };

    let (inputs, mut received) = mpsc::unbounded();
    // The request this process was started with.
    if let Some(action) = action {
        inputs.unbounded_send(Input::Activation(Activation::Action {
            action,
            args: Vec::new(),
            token: None,
        }))?;
    }
    watch_system(&runtime, &session, &inputs, activations);

    let handle = runtime.handle().clone();
    gpui_platform::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            CosmicTheme::init(cx);
            CosmicTheme::follow_changes(cx);
            views::bind_keys(cx);
            let daemon = cx.new(|_| Daemon::new(handle, inputs, session));
            follow_comp_config(&daemon, cx);

            cx.on_window_closed({
                let daemon = daemon.downgrade();
                move |cx, id| {
                    daemon
                        .update(cx, |daemon, cx| daemon.window_closed(id, cx))
                        .ok();
                }
            })
            .detach();
            // Renumber the displays when one is unplugged.
            let mut displays = cx.displays().len();
            cx.observe_displays({
                let daemon = daemon.downgrade();
                move |_, cx| {
                    let now = cx.displays().len();
                    if now < displays {
                        daemon
                            .update(cx, |daemon, _| daemon.identify_displays())
                            .ok();
                    }
                    displays = now;
                }
            })
            .detach();

            // This task keeps the daemon alive while nothing is on screen.
            cx.spawn(async move |cx| {
                while let Some(input) = received.next().await {
                    daemon.update(cx, |daemon, cx| daemon.input(input, cx));
                }
            })
            .detach();
        });
    Ok(())
}

/// Sends each item of `stream` to the daemon.
async fn forward<T>(
    stream: impl Stream<Item = T>,
    inputs: mpsc::UnboundedSender<Input>,
    wrap: fn(T) -> Input,
) {
    let mut stream = std::pin::pin!(stream);
    while let Some(item) = stream.next().await {
        if inputs.unbounded_send(wrap(item)).is_err() {
            break;
        }
    }
}

fn watch_system(
    runtime: &tokio::runtime::Runtime,
    session: &zbus::Connection,
    inputs: &mpsc::UnboundedSender<Input>,
    activations: mpsc::UnboundedReceiver<Activation>,
) {
    runtime.spawn(forward(activations, inputs.clone(), Input::Activation));
    runtime.spawn(forward(
        brightness::display_brightness(session.clone()),
        inputs.clone(),
        Input::ScreenBrightness,
    ));
    runtime.spawn(forward(
        brightness::keyboard_brightness(),
        inputs.clone(),
        Input::KeyboardBrightness,
    ));
    runtime.spawn({
        let inputs = inputs.clone();
        async move { forward(airplane_mode(), inputs, Input::AirplaneMode).await }
    });

    let (audio_events, audio_received) = mpsc::unbounded();
    runtime.spawn(audio::watch(audio_events));
    runtime.spawn(forward(audio_received, inputs.clone(), Input::Audio));

    let (groups, groups_received) = mpsc::unbounded();
    keyboard_layout::watch(groups);
    runtime.spawn(forward(groups_received, inputs.clone(), Input::LayoutGroup));

    let (polkit_events, polkit_received) = mpsc::unbounded();
    runtime.spawn(forward(polkit_received, inputs.clone(), Input::Polkit));
    runtime.spawn(async move {
        let registered = async {
            let system = zbus::Connection::system().await?;
            polkit::register(&system, polkit_events).await?;
            zbus::Result::Ok(system)
        };
        match registered.await {
            // The agent is served for as long as its connection lives.
            Ok(_system) => std::future::pending::<()>().await,
            // Normal if another agent is already registered.
            Err(error) => log::warn!("cannot register the polkit agent: {error}"),
        }
    });

    let session = session.clone();
    runtime.spawn(async move {
        if let Err(error) = session.request_name(BUS_NAME).await {
            log::warn!("cannot take the name {BUS_NAME}: {error}");
        }
    });
}

/// Keeps the daemon's copy of the compositor's settings current.
fn follow_comp_config(daemon: &Entity<Daemon>, cx: &mut App) {
    const ID: &str = "com.system76.CosmicComp";

    fn load() -> Option<CosmicCompConfig> {
        let config = Config::new(ID, CosmicCompConfig::VERSION).ok()?;
        Some(
            CosmicCompConfig::get_entry(&config).unwrap_or_else(|(errors, entry)| {
                for error in errors.into_iter().filter(cosmic_config::Error::is_err) {
                    log::error!("cannot load {ID}: {error}");
                }
                entry
            }),
        )
    }

    if let Some(config) = load() {
        daemon.update(cx, |daemon, _| daemon.set_comp_config(config));
    }
    let (changed, mut changes) = mpsc::unbounded();
    let watcher = Config::new(ID, CosmicCompConfig::VERSION).and_then(|config| {
        config.watch(move |_, _| {
            changed.unbounded_send(()).ok();
        })
    });
    let watcher = match watcher {
        Ok(watcher) => watcher,
        Err(error) => {
            log::warn!("not following {ID}: {error}");
            return;
        }
    };
    let daemon = daemon.downgrade();
    cx.spawn(async move |cx| {
        // The files are watched for as long as the watcher lives.
        let _watcher = watcher;
        while changes.next().await.is_some() {
            if let Some(config) = load()
                && daemon
                    .update(cx, |daemon, _| daemon.set_comp_config(config))
                    .is_err()
            {
                break;
            }
        }
    })
    .detach();
}
