// SPDX-License-Identifier: GPL-3.0-only

//! The daemon's model: what is on screen, and what arrives from the system.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use cosmic_comp_config::CosmicCompConfig;
use cosmic_comp_config::input::TouchpadOverride;
use cosmic_config::{ConfigGet, ConfigSet};
use cosmic_gpui::{Activation, TextInput};
use cosmic_services::brightness::Brightness;
use cosmic_settings_audio_client as audio_client;
use futures::StreamExt;
use futures::channel::mpsc::UnboundedSender;
use gpui::prelude::*;
use gpui::{
    AnyWindowHandle, App, Context, DisplayId, Entity, Pixels, Size, Subscription, Task, Window,
    WindowOptions,
};
use uuid::Uuid;
use xkb_data::KeyboardLayout;
use zeroize::Zeroizing;

use crate::audio::{self, Model, Response};
use crate::confirm::Confirmation;
use crate::indicator::{DisplayMode, Indicator};
use crate::polkit::helper::{self, Session};
use crate::polkit::prompt::{Prompt, Step};
use crate::polkit::{self, PolkitError};
use crate::task::{self, OsdTask};
use crate::{display, keyboard_layout, sound, views};

const INDICATOR_TIME: Duration = Duration::from_secs(3);
const NUMBER_TIME: Duration = Duration::from_secs(1);

/// Everything which reaches the daemon from outside the UI.
pub enum Input {
    Activation(Activation),
    /// `None` when the audio service has just been connected.
    Audio(Option<audio_client::Event>),
    AirplaneMode(bool),
    ScreenBrightness(Brightness),
    KeyboardBrightness(Brightness),
    LayoutGroup(usize),
    Polkit(polkit::Event),
    DisplayToggled(Option<DisplayMode>),
    Displays(Vec<(String, u32)>),
}

/// A layer surface which may be open, opening, or closed.
#[derive(Default)]
struct Slot {
    /// Counts openings and closings, so a late opening knows it is unwanted.
    epoch: u64,
    wanted: bool,
    window: Option<AnyWindowHandle>,
}

#[derive(Clone, Copy)]
pub enum Which {
    Indicator,
    Confirm,
    Polkit,
    Number(u64),
}

struct Number {
    key: u64,
    output: String,
    number: u32,
    slot: Slot,
    timer: Task<()>,
}

pub struct PolkitDialog {
    pub request: polkit::Request,
    pub prompt: Prompt,
    pub input: Entity<TextInput>,
    answers: tokio::sync::mpsc::Sender<Zeroizing<String>>,
    _events: Task<()>,
    _submit: Subscription,
}

/// A level which is only worth showing once it changes.
#[derive(Default)]
struct Level {
    now: Option<i32>,
    max: Option<i32>,
}

impl Level {
    /// Takes a reading. Returns the level and maximum if the level has changed.
    fn read(&mut self, reading: Brightness) -> Option<(i32, i32)> {
        match reading {
            Brightness::Max(max) => {
                self.max = Some(max);
                None
            }
            Brightness::Level(level) => {
                let before = self.now.replace(level)?;
                (before != level).then_some((level, self.max?))
            }
        }
    }
}

pub struct Daemon {
    runtime: tokio::runtime::Handle,
    inputs: UnboundedSender<Input>,
    session: zbus::Connection,

    indicator: Option<Indicator>,
    indicator_slot: Slot,
    indicator_timer: Task<()>,

    confirm: Option<Confirmation>,
    confirm_slot: Slot,
    countdown: Task<()>,

    polkit: Option<PolkitDialog>,
    polkit_waiting: VecDeque<polkit::Request>,
    polkit_slot: Slot,

    numbers: Vec<Number>,
    next_number_key: u64,
    numbers_dismissed: bool,

    audio: Model,
    have_sink_volume: bool,
    have_source_volume: bool,
    last_sound: Instant,
    airplane_mode: Option<bool>,
    screen: Level,
    keyboard: Level,
    known_layouts: Vec<KeyboardLayout>,
    layouts: Vec<String>,
    layout_group: Option<usize>,
}

impl Daemon {
    pub fn new(
        runtime: tokio::runtime::Handle,
        inputs: UnboundedSender<Input>,
        session: zbus::Connection,
    ) -> Self {
        let known_layouts = xkb_data::all_keyboard_layouts()
            .map(|layouts| layouts.layout_list.layout)
            .unwrap_or_else(|error| {
                log::error!("cannot read the keyboard layouts: {error}");
                Vec::new()
            });
        Self {
            runtime,
            inputs,
            session,
            indicator: None,
            indicator_slot: Slot::default(),
            indicator_timer: Task::ready(()),
            confirm: None,
            confirm_slot: Slot::default(),
            countdown: Task::ready(()),
            polkit: None,
            polkit_waiting: VecDeque::new(),
            polkit_slot: Slot::default(),
            numbers: Vec::new(),
            next_number_key: 0,
            numbers_dismissed: false,
            audio: Model::default(),
            have_sink_volume: false,
            have_source_volume: false,
            last_sound: Instant::now(),
            airplane_mode: None,
            screen: Level::default(),
            keyboard: Level::default(),
            known_layouts,
            layouts: Vec::new(),
            layout_group: None,
        }
    }

    pub fn indicator(&self) -> Option<&Indicator> {
        self.indicator.as_ref()
    }

    pub fn confirmation(&self) -> Option<Confirmation> {
        self.confirm
    }

    pub fn polkit(&self) -> Option<&PolkitDialog> {
        self.polkit.as_ref()
    }

    pub fn input(&mut self, input: Input, cx: &mut Context<Self>) {
        match input {
            Input::Activation(Activation::Action { action, .. }) => match action.parse() {
                Ok(task) => self.perform(task, cx),
                Err(error) => log::warn!("unknown action: {error}"),
            },
            Input::Activation(Activation::Activate { .. }) => {}
            Input::Audio(None) => self.audio = Model::default(),
            Input::Audio(Some(event)) => self.audio_event(event, cx),
            Input::AirplaneMode(on) => {
                if self.airplane_mode.replace(on).is_some_and(|was| was != on) {
                    self.show(Indicator::AirplaneMode(on), cx);
                }
            }
            Input::ScreenBrightness(reading) => {
                if let Some((level, max)) = self.screen.read(reading) {
                    self.show(Indicator::screen(level, max), cx);
                }
            }
            Input::KeyboardBrightness(reading) => {
                if let Some((level, max)) = self.keyboard.read(reading) {
                    let fraction = f64::from(level) / f64::from(max.max(1));
                    self.show(Indicator::KeyboardBrightness(fraction), cx);
                }
            }
            Input::LayoutGroup(group) => {
                if self.layout_group.replace(group).is_some_and(|g| g != group)
                    && let Some(layout) = self.layouts.get(group).cloned()
                {
                    self.show(Indicator::KeyboardLayout(layout), cx);
                }
            }
            Input::Polkit(polkit::Event::Begin(request)) => {
                self.polkit_waiting.push_back(request);
                self.next_polkit(cx);
            }
            Input::Polkit(polkit::Event::Cancel { cookie }) => self.cancel_cookie(&cookie, cx),
            Input::DisplayToggled(Some(mode)) => self.show(Indicator::DisplayToggle(mode), cx),
            Input::DisplayToggled(None) => {}
            Input::Displays(displays) => self.number_displays(displays, cx),
        }
    }

    pub fn set_comp_config(&mut self, config: CosmicCompConfig) {
        self.layouts = keyboard_layout::descriptions(&config.xkb_config, &self.known_layouts);
    }

    fn perform(&mut self, requested: OsdTask, cx: &mut Context<Self>) {
        match requested {
            OsdTask::Touchpad => match toggle_touchpad() {
                Ok(now) => self.show(Indicator::TouchpadEnabled(now), cx),
                Err(error) => log::error!("cannot toggle the touchpad: {error}"),
            },
            OsdTask::Display => {
                let inputs = self.inputs.clone();
                self.runtime.spawn(async move {
                    let mode = display::toggle_internal().await;
                    inputs.unbounded_send(Input::DisplayToggled(mode)).ok();
                });
            }
            OsdTask::IdentifyDisplays => {
                self.numbers_dismissed = false;
                self.identify_displays();
            }
            OsdTask::DismissDisplayIdentifiers => {
                // Remembered, so that a listing already on its way is ignored.
                self.numbers_dismissed = true;
                for number in std::mem::take(&mut self.numbers) {
                    close_slot(number.slot, cx);
                }
            }
            task => self.ask(task, cx),
        }
    }

    pub fn identify_displays(&self) {
        let inputs = self.inputs.clone();
        self.runtime.spawn(async move {
            let displays = display::numbered().await;
            inputs.unbounded_send(Input::Displays(displays)).ok();
        });
    }

    fn audio_event(&mut self, event: audio_client::Event, cx: &mut Context<Self>) {
        match self.audio.update(event) {
            Some(Response::SinkVolume(volume)) => {
                // The first reading is the state, not a change.
                if std::mem::replace(&mut self.have_sink_volume, true) {
                    if self.last_sound.elapsed() > Duration::from_millis(125) {
                        self.last_sound = Instant::now();
                        sound::play_volume_change(&self.runtime);
                    }
                    self.show(Indicator::SinkVolume(volume), cx);
                }
            }
            Some(Response::SourceVolume(volume))
                if std::mem::replace(&mut self.have_source_volume, true) =>
            {
                self.show(Indicator::SourceVolume(volume), cx);
            }
            Some(Response::SourceVolume(_)) => {}
            None => {}
        }
    }

    /// Shows an indicator for a few seconds, reusing the one already up.
    fn show(&mut self, indicator: Indicator, cx: &mut Context<Self>) {
        let wanted = views::indicator_size(&indicator, cx);
        self.indicator = Some(indicator);
        self.indicator_timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(INDICATOR_TIME).await;
            this.update(cx, |this, cx| {
                this.indicator = None;
                close(&mut this.indicator_slot, cx);
            })
            .ok();
        });
        if self.indicator_slot.wanted {
            resize(&self.indicator_slot, wanted, cx);
            cx.notify();
        } else {
            let daemon = cx.entity();
            self.open(
                Which::Indicator,
                views::indicator_options(wanted),
                move |_, cx| cx.new(|cx| views::IndicatorView::new(daemon, cx)),
                cx,
            );
        }
    }

    /// Asks before ending the session or choosing a device profile.
    fn ask(&mut self, task: OsdTask, cx: &mut Context<Self>) {
        let Some(confirmation) = Confirmation::new(task) else {
            return;
        };
        self.confirm = Some(confirmation);
        self.countdown = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let finished = this.update(cx, |this, cx| {
                    cx.notify();
                    let Some(task) = this.confirm.as_mut().and_then(Confirmation::tick) else {
                        return this.confirm.is_none();
                    };
                    this.confirm = None;
                    close(&mut this.confirm_slot, cx);
                    this.carry_out(task);
                    true
                });
                if finished.unwrap_or(true) {
                    break;
                }
            }
        });
        if self.confirm_slot.wanted {
            cx.notify();
        } else {
            let daemon = cx.entity();
            self.open(
                Which::Confirm,
                views::dialog_options("dialog"),
                move |window, cx| cx.new(|cx| views::ConfirmView::new(daemon, window, cx)),
                cx,
            );
        }
    }

    pub fn confirm_now(&mut self, cx: &mut Context<Self>) {
        if let Some(confirmation) = self.confirm.take() {
            self.countdown = Task::ready(());
            close(&mut self.confirm_slot, cx);
            self.carry_out(confirmation.task);
        }
    }

    pub fn cancel_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.confirm.take().is_some() {
            self.countdown = Task::ready(());
            close(&mut self.confirm_slot, cx);
        }
    }

    pub fn choose_headset(&mut self, headset: bool, cx: &mut Context<Self>) {
        if let Some(confirmation) = &mut self.confirm {
            confirmation.choose_headset(headset);
            cx.notify();
        }
    }

    /// Restarting from the shut down dialog needs no second question.
    pub fn restart_instead(&mut self, cx: &mut Context<Self>) {
        if self.confirm.is_some_and(|c| c.task == OsdTask::Shutdown) {
            self.cancel_confirmation(cx);
            self.carry_out(OsdTask::Restart);
        }
    }

    fn carry_out(&self, confirmed: OsdTask) {
        self.runtime.spawn(async move {
            let result = match confirmed {
                OsdTask::EnterBios => task::restart(true).await,
                OsdTask::Restart => task::restart(false).await,
                OsdTask::Shutdown => task::shut_down().await,
                OsdTask::LogOut => task::log_out().await,
                OsdTask::ConfirmHeadphones {
                    device,
                    selected_headset,
                } => {
                    audio::select_profile(device, selected_headset).await;
                    Ok(())
                }
                _ => Ok(()),
            };
            if let Err(error) = result {
                log::error!("cannot {confirmed:?}: {error}");
            }
        });
    }

    /// Opens sound settings in place of the headphone question.
    pub fn open_sound_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let token = window.request_activation_token();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let token = match token {
                Some(token) => token.await.ok(),
                None => None,
            };
            runtime.spawn(sound::open_settings(session, token));
            this.update(cx, |this, cx| this.cancel_confirmation(cx))
        })
        .detach();
    }

    fn next_polkit(&mut self, cx: &mut Context<Self>) {
        if self.polkit.is_some() {
            return;
        }
        let Some(request) = self.polkit_waiting.pop_front() else {
            return;
        };
        let Session {
            mut events,
            answers,
        } = helper::authenticate(&self.runtime, request.user.clone(), request.cookie.clone());
        let input = cx.new(|cx| TextInput::password("", cx));
        let submit = cx.subscribe(&input, |this, _, event, cx| {
            if *event == cosmic_gpui::TextInputEvent::Submitted {
                this.submit_password(cx);
            }
        });
        let listen = cx.spawn(async move |this, cx| {
            loop {
                // The helper's task always ends with a verdict; if it is
                // somehow lost, that is a failure.
                let event = events.next().await.unwrap_or(helper::Event::Failed);
                let finished = this.update(cx, |this, cx| this.helper_event(event, cx));
                if finished.unwrap_or(true) {
                    break;
                }
            }
        });
        self.polkit = Some(PolkitDialog {
            request,
            prompt: Prompt::default(),
            input: input.clone(),
            answers,
            _events: listen,
            _submit: submit,
        });
        let daemon = cx.entity();
        self.open(
            Which::Polkit,
            views::dialog_options("osd"),
            move |window, cx| cx.new(|cx| views::PolkitView::new(daemon, input, window, cx)),
            cx,
        );
    }

    /// Returns whether the dialog is finished.
    fn helper_event(&mut self, event: helper::Event, cx: &mut Context<Self>) -> bool {
        let Some(dialog) = &mut self.polkit else {
            return true;
        };
        cx.notify();
        // Each new prompt says whether its answer may be shown.
        if let helper::Event::Prompt { echo, .. } = event {
            dialog
                .input
                .update(cx, |input, cx| input.set_revealed(echo, cx));
        }
        match dialog.prompt.event(event) {
            Step::Stay => {}
            Step::Clear => dialog.input.update(cx, |input, cx| input.clear(cx)),
            Step::Finish(proved) => {
                let result = if proved {
                    Ok(())
                } else {
                    Err(PolkitError::Failed)
                };
                self.finish_polkit(result, cx);
                return true;
            }
        }
        false
    }

    pub fn submit_password(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.polkit else {
            return;
        };
        if !dialog.prompt.answer() {
            return;
        }
        let answer = dialog.input.update(cx, |input, cx| {
            let answer = Zeroizing::new(input.text().to_string());
            input.clear(cx);
            answer
        });
        if dialog.answers.try_send(answer).is_err() {
            log::error!("the polkit helper is not listening");
        }
        cx.notify();
    }

    pub fn dismiss_polkit(&mut self, cx: &mut Context<Self>) {
        self.finish_polkit(Err(PolkitError::Cancelled), cx);
    }

    fn finish_polkit(&mut self, result: Result<(), PolkitError>, cx: &mut Context<Self>) {
        let Some(dialog) = self.polkit.take() else {
            return;
        };
        dialog.input.update(cx, |input, cx| input.clear(cx));
        dialog.request.reply.send(result).ok();
        close(&mut self.polkit_slot, cx);
        self.next_polkit(cx);
    }

    fn cancel_cookie(&mut self, cookie: &str, cx: &mut Context<Self>) {
        if self
            .polkit
            .as_ref()
            .is_some_and(|dialog| dialog.request.cookie == cookie)
        {
            self.dismiss_polkit(cx);
            return;
        }
        while let Some(index) = self
            .polkit_waiting
            .iter()
            .position(|request| request.cookie == cookie)
        {
            if let Some(request) = self.polkit_waiting.remove(index) {
                request.reply.send(Err(PolkitError::Cancelled)).ok();
            }
        }
    }

    fn number_displays(&mut self, displays: Vec<(String, u32)>, cx: &mut Context<Self>) {
        if displays.is_empty() || self.numbers_dismissed {
            return;
        }
        let mut kept = Vec::new();
        let mut opening = Vec::new();
        for (output, number) in displays {
            let existing = self
                .numbers
                .iter()
                .position(|n| n.output == output && n.number == number);
            if let Some(index) = existing {
                let mut entry = self.numbers.swap_remove(index);
                entry.timer = expire_number(entry.key, cx);
                kept.push(entry);
                continue;
            }
            let Some(display) = display_named(&output, cx) else {
                log::warn!("no display called {output}");
                continue;
            };
            self.next_number_key += 1;
            let key = self.next_number_key;
            kept.push(Number {
                key,
                output,
                number,
                slot: Slot::default(),
                timer: expire_number(key, cx),
            });
            opening.push((key, number, views::number_options(display, cx)));
        }
        for stale in std::mem::replace(&mut self.numbers, kept) {
            close_slot(stale.slot, cx);
        }
        // Now that the entries are stored, which opening needs.
        for (key, number, options) in opening {
            self.open(
                Which::Number(key),
                options,
                move |_, cx| cx.new(|_| views::NumberView::new(number)),
                cx,
            );
        }
    }

    fn slot(&mut self, which: Which) -> Option<&mut Slot> {
        match which {
            Which::Indicator => Some(&mut self.indicator_slot),
            Which::Confirm => Some(&mut self.confirm_slot),
            Which::Polkit => Some(&mut self.polkit_slot),
            Which::Number(key) => self
                .numbers
                .iter_mut()
                .find(|number| number.key == key)
                .map(|number| &mut number.slot),
        }
    }

    fn open<V: Render + 'static>(
        &mut self,
        which: Which,
        options: WindowOptions,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.slot(which) else {
            return;
        };
        slot.epoch += 1;
        slot.wanted = true;
        let epoch = slot.epoch;
        let this = cx.entity().downgrade();
        // Deferred, so the new view can read the daemon.
        cx.defer(move |cx: &mut App| {
            let opening = cx.open_window(options, build);
            cx.spawn(async move |cx| {
                let window: AnyWindowHandle = match opening.await {
                    Ok(window) => window.into(),
                    Err(error) => {
                        log::error!("cannot open a surface: {error}");
                        return;
                    }
                };
                let adopted = this.update(cx, |this, _| match this.slot(which) {
                    Some(slot) if slot.epoch == epoch => {
                        slot.window = Some(window);
                        true
                    }
                    _ => false,
                });
                if !adopted.unwrap_or(false) {
                    window
                        .update(cx, |_, window, _| window.remove_window())
                        .ok();
                }
            })
            .detach();
        });
        cx.notify();
    }

    /// Reacts to the compositor closing a surface, as when its display goes.
    pub fn window_closed(&mut self, id: gpui::WindowId, cx: &mut Context<Self>) {
        if self
            .confirm_slot
            .window
            .is_some_and(|w| w.window_id() == id)
        {
            self.confirm_slot = Slot::default();
            self.cancel_confirmation(cx);
        }
        if self.polkit_slot.window.is_some_and(|w| w.window_id() == id) {
            self.polkit_slot = Slot::default();
            self.dismiss_polkit(cx);
        }
        if self
            .indicator_slot
            .window
            .is_some_and(|w| w.window_id() == id)
        {
            self.indicator_slot = Slot::default();
        }
    }
}

fn expire_number(key: u64, cx: &mut Context<Daemon>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(NUMBER_TIME).await;
        this.update(cx, |this, cx| {
            if let Some(index) = this.numbers.iter().position(|n| n.key == key) {
                close_slot(this.numbers.remove(index).slot, cx);
            }
        })
        .ok();
    })
}

/// The display on the Wayland output called `name`. GPUI derives a display's
/// identifier from that name.
fn display_named(name: &str, cx: &App) -> Option<DisplayId> {
    let wanted = Uuid::new_v5(&Uuid::NAMESPACE_DNS, name.as_bytes());
    cx.displays()
        .into_iter()
        .find(|display| display.uuid().ok() == Some(wanted))
        .map(|display| display.id())
}

fn close(slot: &mut Slot, cx: &mut Context<Daemon>) {
    let old = Slot {
        epoch: slot.epoch + 1,
        wanted: false,
        window: None,
    };
    close_slot(std::mem::replace(slot, old), cx);
}

fn close_slot(slot: Slot, cx: &mut Context<Daemon>) {
    if let Some(window) = slot.window {
        // Deferred, as this can run while the surface is being updated.
        cx.defer(move |cx| {
            window
                .update(cx, |_, window, _| window.remove_window())
                .ok();
        });
    }
    cx.notify();
}

fn resize(slot: &Slot, wanted: Size<Pixels>, cx: &mut Context<Daemon>) {
    if let Some(window) = slot.window {
        cx.defer(move |cx| {
            window
                .update(cx, |_, window, _| {
                    if window.viewport_size() != wanted {
                        window.resize(wanted);
                    }
                })
                .ok();
        });
    }
}

/// Switches the touchpad between off and the user's usual setting.
fn toggle_touchpad() -> Result<TouchpadOverride, cosmic_config::Error> {
    let config = cosmic_config::Config::new("com.system76.CosmicComp", 1)?;
    let now = config
        .get::<TouchpadOverride>("input_touchpad_override")
        .unwrap_or_default();
    let next = match now {
        TouchpadOverride::None => TouchpadOverride::ForceDisable,
        _ => TouchpadOverride::None,
    };
    config.set("input_touchpad_override", next)?;
    Ok(next)
}
