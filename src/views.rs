// SPDX-License-Identifier: GPL-3.0-only

//! What each layer surface draws.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use cosmic_gpui::{
    Button, ButtonKind, CosmicTheme, TextInput, body, heading, icon, lookup_icon, progress_bar,
    rgba, title3,
};
use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, DisplayId, Entity, FocusHandle, Focusable, KeyBinding,
    Pixels, Point, SharedString, Size, Subscription, Window, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions, actions, div, img, px, size,
};

use crate::daemon::Daemon;
use crate::indicator::Indicator;
use crate::task::OsdTask;
use crate::{APP_ID, fl};

const DIALOG_WIDTH: f32 = 480.0;
const BAR_SIZE: (f32, f32) = (392.0, 52.0);
const BIG_ICON: f32 = 112.0;
const NUMBER_TEXT: f32 = 45.0;
const DIALOG: &str = "OsdDialog";
const FOCUS_GRACE: Duration = Duration::from_millis(250);

actions!(osd, [Dismiss, NextControl, PreviousControl]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some(DIALOG)),
        KeyBinding::new("tab", NextControl, Some(DIALOG)),
        KeyBinding::new("shift-tab", PreviousControl, Some(DIALOG)),
    ]);
}

fn surface_options(layer: LayerShellOptions, size: Size<Pixels>) -> WindowOptions {
    let focus = layer.keyboard_interactivity != KeyboardInteractivity::None;
    WindowOptions {
        titlebar: None,
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: Point::default(),
            size,
        })),
        app_id: Some(APP_ID.to_string()),
        window_background: WindowBackgroundAppearance::Transparent,
        focus,
        kind: WindowKind::LayerShell(layer),
        ..Default::default()
    }
}

pub fn indicator_options(size: Size<Pixels>) -> WindowOptions {
    surface_options(
        LayerShellOptions {
            namespace: "osd".to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::BOTTOM,
            // Zero keeps it clear of panels which reserve their space.
            margin: Some((px(0.), px(0.), px(48.), px(0.))),
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        },
        size,
    )
}

pub fn dialog_options(namespace: &str) -> WindowOptions {
    surface_options(
        LayerShellOptions {
            namespace: namespace.to_string(),
            layer: Layer::Overlay,
            // No edges, which centres it.
            anchor: Anchor::empty(),
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            ..Default::default()
        },
        size(px(DIALOG_WIDTH), px(200.)),
    )
}

pub fn number_options(display: DisplayId, cx: &App) -> WindowOptions {
    let padding = f32::from(CosmicTheme::get(cx).space_l());
    let side = px(27.0 + 2.0 * padding);
    let mut options = surface_options(
        LayerShellOptions {
            namespace: "osd".to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP,
            exclusive_zone: Some(px(-1.)),
            margin: Some((px(48.), px(0.), px(0.), px(0.))),
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        },
        size(side, side),
    );
    options.display_id = Some(display);
    options
}

pub fn indicator_size(indicator: &Indicator, cx: &App) -> Size<Pixels> {
    if indicator.percent().is_some() || matches!(indicator, Indicator::KeyboardLayout(_)) {
        return size(px(BAR_SIZE.0), px(BAR_SIZE.1));
    }
    let theme = CosmicTheme::get(cx);
    size(
        px(BIG_ICON + 2.0 * f32::from(theme.space_l())),
        px(BIG_ICON + 2.0 * f32::from(theme.space_s())),
    )
}

/// Another name to try for icons which not every theme has.
fn stand_in(name: &str) -> Option<&'static str> {
    match name {
        "system-restart-symbolic" => Some("system-reboot-symbolic"),
        "touchpad-disabled-symbolic" => Some("input-touchpad-symbolic"),
        "dialog-authentication" => Some("dialog-password"),
        _ => None,
    }
}

fn find_icon(name: &str) -> Option<PathBuf> {
    lookup_icon(name).or_else(|| stand_in(name).and_then(lookup_icon))
}

fn symbolic(name: &str, size: f32, cx: &App) -> AnyElement {
    let color = rgba(CosmicTheme::get(cx).background(false).on);
    match find_icon(name) {
        Some(path) => icon(path, px(size), color),
        // Keep the space, so the layout does not jump.
        None => div().size(px(size)).into_any_element(),
    }
}

/// The card which every surface but the display numbers is drawn on.
fn panel(radius: f32, cx: &App) -> gpui::Div {
    let layer = CosmicTheme::get(cx).background(false);
    div()
        .font_family(CosmicTheme::font_family(cx))
        .text_size(px(14.))
        .bg(rgba(layer.base))
        .text_color(rgba(layer.on))
        .border_1()
        .border_color(rgba(layer.divider))
        .rounded(px(radius))
}

pub struct IndicatorView {
    daemon: Entity<Daemon>,
    _changes: Subscription,
}

impl IndicatorView {
    pub fn new(daemon: Entity<Daemon>, cx: &mut Context<Self>) -> Self {
        let changes = cx.observe(&daemon, |_, _, cx| cx.notify());
        Self {
            daemon,
            _changes: changes,
        }
    }
}

impl Render for IndicatorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Clicks pass through to whatever is underneath.
        window.set_input_region(Some(&[]));
        let Some(indicator) = self.daemon.read(cx).indicator().cloned() else {
            return div().into_any_element();
        };
        let theme = CosmicTheme::get(cx);
        let bar =
            indicator.percent().is_some() || matches!(indicator, Indicator::KeyboardLayout(_));
        let radius = if indicator.percent().is_some() {
            theme.radius_l()[0]
        } else {
            theme.radius_m()[0]
        };
        let card = panel(radius.min(BAR_SIZE.1 / 2.0), cx)
            .size_full()
            .flex()
            .items_center()
            .justify_center();
        if !bar {
            return card
                .child(symbolic(indicator.icon_name(), BIG_ICON, cx))
                .into_any_element();
        }
        let card = card
            .gap_2()
            .px_4()
            .child(symbolic(indicator.icon_name(), 20.0, cx));
        match (&indicator, indicator.percent()) {
            (Indicator::KeyboardLayout(layout), _) => card
                .child(body(SharedString::from(layout.clone())))
                .into_any_element(),
            (_, Some(percent)) => {
                let amplified = match &indicator {
                    Indicator::SinkVolume(_) => crate::config::amplification_sink(),
                    Indicator::SourceVolume(_) => crate::config::amplification_source(),
                    _ => false,
                };
                let max = if amplified { 150.0 } else { 100.0 };
                card.child(div().w(px(40.)).child(body(format!("{percent}%"))))
                    .child(
                        div()
                            .relative()
                            .w(px(266.))
                            .child(progress_bar(percent as f32 / max, cx))
                            .when(amplified, |bar| {
                                // Marks full volume within the amplified range.
                                bar.child(
                                    div()
                                        .absolute()
                                        .left(px(266. / 1.5))
                                        .top(px(-3.))
                                        .w(px(2.))
                                        .h(px(10.))
                                        .bg(rgba(CosmicTheme::get(cx).background(false).on)),
                                )
                            }),
                    )
                    .into_any_element()
            }
            _ => card.into_any_element(),
        }
    }
}

pub struct NumberView {
    number: u32,
}

impl NumberView {
    pub fn new(number: u32) -> Self {
        Self { number }
    }
}

impl Render for NumberView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_input_region(Some(&[]));
        let theme = CosmicTheme::get(cx);
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .font_family(CosmicTheme::font_family(cx))
            .text_size(px(NUMBER_TEXT))
            .line_height(px(NUMBER_TEXT))
            .rounded(px(theme.radius_m()[0]))
            .bg(rgba(theme.accent_color()))
            .text_color(rgba(theme.on_accent_color()))
            .child(SharedString::from(self.number.to_string()))
    }
}

/// Makes the surface as tall as its content.
fn fit_height(children: &[Bounds<Pixels>], window: &mut Window) {
    let Some(height) = children.first().map(|bounds| bounds.size.height) else {
        return;
    };
    let wanted = size(px(DIALOG_WIDTH), height);
    if window.viewport_size() != wanted {
        window.resize(wanted);
    }
}

/// A dialog's frame: an icon beside a title, then whatever follows.
fn dialog(
    focus: &FocusHandle,
    image: Option<AnyElement>,
    title: String,
    content: Vec<AnyElement>,
    buttons: Vec<AnyElement>,
    cx: &App,
) -> impl IntoElement {
    let theme = CosmicTheme::get(cx);
    let card = panel(theme.radius_m()[0], cx)
        .w(px(DIALOG_WIDTH))
        .flex()
        .flex_col()
        .gap_4()
        .p_6()
        .child(
            div().flex().gap_4().children(image).child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(title3(title))
                    .children(content),
            ),
        )
        .child(div().flex().justify_end().gap_2().children(buttons));
    div()
        .key_context(DIALOG)
        .track_focus(focus)
        .on_action(|_: &NextControl, window, cx| window.focus_next(cx))
        .on_action(|_: &PreviousControl, window, cx| window.focus_prev(cx))
        .child(card)
}

pub struct ConfirmView {
    daemon: Entity<Daemon>,
    focus: FocusHandle,
    was_active: bool,
    _changes: [Subscription; 2],
}

impl ConfirmView {
    pub fn new(daemon: Entity<Daemon>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Start on the first button, which cancels.
        cx.on_next_frame(window, |_, window, cx| window.focus_next(cx));
        let changes = cx.observe(&daemon, |_, _, cx| cx.notify());
        // Looking away from the question cancels it.
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.was_active = true;
            } else if this.was_active {
                // A keyboard being plugged in moves focus away and straight
                // back, so only cancel if it stays away.
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(FOCUS_GRACE).await;
                    this.update_in(cx, |this, window, cx| {
                        if !window.is_window_active() {
                            this.daemon
                                .update(cx, |daemon, cx| daemon.cancel_confirmation(cx));
                        }
                    })
                })
                .detach();
            }
        });
        Self {
            daemon,
            focus,
            was_active: false,
            _changes: [changes, activation],
        }
    }
}

impl Render for ConfirmView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(confirmation) = self.daemon.read(cx).confirmation() else {
            return div().into_any_element();
        };
        let action = confirmation.action_name();
        let countdown = confirmation.seconds_left.to_string();
        let title = fl!(
            "confirm-title",
            HashMap::from_iter(vec![("action", action)])
        );
        let daemon = self.daemon.clone();
        let button =
            move |id: &'static str,
                  label: String,
                  order: isize,
                  act: fn(&mut Daemon, &mut Window, &mut Context<Daemon>)| {
                let daemon = daemon.clone();
                Button::new(id, label)
                    .tab_index(order)
                    .on_click(move |_, window, cx| {
                        daemon.update(cx, |daemon, cx| act(daemon, window, cx))
                    })
            };
        let cancel = button("cancel", fl!("cancel"), 1, |d, _, cx| {
            d.cancel_confirmation(cx)
        });
        let confirm = button(
            "confirm",
            fl!(
                "confirm-button",
                HashMap::from_iter(vec![("action", action)])
            ),
            2,
            |d, _, cx| d.confirm_now(cx),
        )
        .kind(ButtonKind::Suggested);

        let mut content = Vec::new();
        let mut buttons = Vec::new();
        let image;
        if let OsdTask::ConfirmHeadphones {
            selected_headset, ..
        } = confirmation.task
        {
            image = None;
            content.push(
                div()
                    .flex()
                    .justify_center()
                    .gap_8()
                    .children(
                        [
                            (
                                "headphones",
                                "audio-headphones-symbolic",
                                fl!("headphones"),
                                false,
                            ),
                            ("headset", "audio-headset-symbolic", fl!("headset"), true),
                        ]
                        .map(|(id, icon_name, label, headset)| {
                            let daemon = self.daemon.clone();
                            let theme = CosmicTheme::get(cx);
                            let selected = headset == selected_headset;
                            div()
                                .id(id)
                                .tab_index(3 + isize::from(headset))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_1()
                                .p_4()
                                .rounded(px(theme.radius_s()[0]))
                                .border_2()
                                .border_color(rgba(if selected {
                                    theme.accent_color()
                                } else {
                                    theme.background(false).divider
                                }))
                                .focus_visible(|style| {
                                    style.bg(rgba(theme.background(false).component.hover))
                                })
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    daemon.update(cx, |d, cx| d.choose_headset(headset, cx))
                                })
                                .child(symbolic(icon_name, 64.0, cx))
                                .child(body(label))
                        }),
                    )
                    .into_any_element(),
            );
            buttons.push(
                button("settings", fl!("sound-settings"), 5, |d, window, cx| {
                    d.open_sound_settings(window, cx)
                })
                .kind(ButtonKind::Text)
                .into_any_element(),
            );
        } else {
            let name = match confirmation.task {
                OsdTask::LogOut => "system-log-out-symbolic",
                OsdTask::Shutdown => "system-shutdown-symbolic",
                _ => "system-restart-symbolic",
            };
            image = Some(symbolic(name, 60.0, cx));
            content.push(
                body(fl!(
                    "confirm-body",
                    HashMap::from_iter(vec![("action", action), ("countdown", countdown.as_str())])
                ))
                .into_any_element(),
            );
            if confirmation.task == OsdTask::Shutdown {
                buttons.push(
                    button("restart", fl!("restart"), 3, |d, _, cx| {
                        d.restart_instead(cx)
                    })
                    .kind(ButtonKind::Text)
                    .into_any_element(),
                );
            }
        }
        buttons.push(cancel.into_any_element());
        buttons.push(confirm.into_any_element());

        let daemon = self.daemon.clone();
        div()
            .on_action(move |_: &Dismiss, _, cx| {
                daemon.update(cx, |daemon, cx| daemon.cancel_confirmation(cx))
            })
            .on_children_prepainted(|children, window, _| fit_height(&children, window))
            .child(dialog(&self.focus, image, title, content, buttons, cx))
            .into_any_element()
    }
}

pub struct PolkitView {
    daemon: Entity<Daemon>,
    input: Entity<TextInput>,
    focus: FocusHandle,
    _changes: Subscription,
}

impl PolkitView {
    pub fn new(
        daemon: Entity<Daemon>,
        input: Entity<TextInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        window.focus(&input.focus_handle(cx), cx);
        let changes = cx.observe(&daemon, |_, _, cx| cx.notify());
        Self {
            daemon,
            input,
            focus: cx.focus_handle(),
            _changes: changes,
        }
    }
}

impl Render for PolkitView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(request) = self.daemon.read(cx).polkit() else {
            return div().into_any_element();
        };
        let prompt = &request.prompt;
        let can_answer = prompt.can_answer();
        let refused = prompt.refused;
        let label = prompt.label.trim_end().trim_end_matches(':').to_string();
        let message = prompt.message.clone();
        let user = request.request.user.clone();
        let what = request.request.message.clone();
        let icon_name = request
            .request
            .icon_name
            .clone()
            .unwrap_or_else(|| "dialog-authentication".to_string());
        let image = find_icon(&icon_name)
            .or_else(|| find_icon("dialog-authentication"))
            .map(|path| img(path).size(px(64.)).flex_shrink_0().into_any_element());

        let theme = CosmicTheme::get(cx);
        let mut content = vec![body(what).into_any_element()];
        content.push(
            heading(if label.is_empty() {
                user
            } else {
                format!("{label} ({user})")
            })
            .into_any_element(),
        );
        content.push(self.input.clone().into_any_element());
        if let Some(message) = message {
            content.push(body(message).into_any_element());
        }
        if refused {
            content.push(
                body(fl!("invalid-password"))
                    .text_color(rgba(theme.destructive_color()))
                    .into_any_element(),
            );
        }

        let revealed = self.input.read(cx).is_revealed();
        let input = self.input.clone();
        let reveal = Button::new(
            "reveal",
            if revealed {
                fl!("hide-password")
            } else {
                fl!("show-password")
            },
        )
        .kind(ButtonKind::Text)
        .tab_index(3)
        .on_click(move |_, _, cx| input.update(cx, |input, cx| input.set_revealed(!revealed, cx)));
        let daemon = self.daemon.clone();
        let cancel = Button::new("cancel", fl!("cancel"))
            .tab_index(1)
            .on_click(move |_, _, cx| daemon.update(cx, |d, cx| d.dismiss_polkit(cx)));
        let daemon = self.daemon.clone();
        let authenticate = Button::new("authenticate", fl!("authenticate"))
            .kind(ButtonKind::Suggested)
            .tab_index(2)
            .when(can_answer, |button| {
                button.on_click(move |_, _, cx| daemon.update(cx, |d, cx| d.submit_password(cx)))
            });

        let daemon = self.daemon.clone();
        div()
            .on_action(move |_: &Dismiss, _, cx| {
                daemon.update(cx, |daemon, cx| daemon.dismiss_polkit(cx))
            })
            .on_children_prepainted(|children, window, _| fit_height(&children, window))
            .child(dialog(
                &self.focus,
                image,
                fl!("authentication-required"),
                content,
                vec![
                    reveal.into_any_element(),
                    cancel.into_any_element(),
                    authenticate.into_any_element(),
                ],
                cx,
            ))
            .into_any_element()
    }
}
