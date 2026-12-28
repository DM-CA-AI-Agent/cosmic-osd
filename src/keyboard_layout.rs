// SPDX-License-Identifier: GPL-3.0-only

//! Which keyboard layout is in use, as cosmic-comp reports it.

use cosmic_client_toolkit::cosmic_protocols::keyboard_layout::v1::client::zcosmic_keyboard_layout_v1::ZcosmicKeyboardLayoutV1;
use cosmic_client_toolkit::keyboard_layout::{KeyboardLayoutHandler, KeyboardLayoutState};
use cosmic_client_toolkit::sctk::registry::{ProvidesRegistryState, RegistryState};
use cosmic_client_toolkit::sctk::seat::{Capability, SeatHandler, SeatState};
use cosmic_client_toolkit::wayland_client::globals::registry_queue_init;
use cosmic_client_toolkit::wayland_client::protocol::{wl_keyboard, wl_seat};
use cosmic_client_toolkit::wayland_client::{Connection, QueueHandle, delegate_noop};
use cosmic_client_toolkit::{self as cctk, sctk};
use cosmic_comp_config::XkbConfig;
use futures::channel::mpsc::UnboundedSender;
use xkb_data::KeyboardLayout;

/// The names of the configured layouts, in the order their group numbers follow.
pub fn descriptions(config: &XkbConfig, known: &[KeyboardLayout]) -> Vec<String> {
    let variants = config
        .variant
        .split_terminator(',')
        .chain(std::iter::repeat(""));
    config
        .layout
        .split_terminator(',')
        .zip(variants)
        .filter_map(|(name, variant)| {
            let mut layouts = known.iter().filter(|layout| layout.name() == name);
            if variant.is_empty() {
                return Some(layouts.next()?.description().to_owned());
            }
            layouts
                .filter_map(|layout| layout.variants())
                .flatten()
                .find(|known| known.name() == variant)
                .map(|known| known.description().to_owned())
        })
        .collect()
}

/// Sends the group number in use, now and on each change, from its own thread.
pub fn watch(groups: UnboundedSender<usize>) {
    std::thread::spawn(move || {
        if let Err(error) = run(groups) {
            log::warn!("cannot watch the keyboard layout: {error}");
        }
    });
}

struct Keyboard {
    seat: wl_seat::WlSeat,
    layout: ZcosmicKeyboardLayoutV1,
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        self.layout.destroy();
    }
}

struct State {
    seats: SeatState,
    registry: RegistryState,
    layouts: KeyboardLayoutState,
    keyboard: Option<Keyboard>,
    groups: UnboundedSender<usize>,
}

fn run(groups: UnboundedSender<usize>) -> Result<(), Box<dyn std::error::Error>> {
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
    let handle = queue.handle();
    let registry = RegistryState::new(&globals);
    let mut state = State {
        seats: SeatState::new(&globals, &handle),
        layouts: KeyboardLayoutState::new(&registry, &handle),
        registry,
        keyboard: None,
        groups,
    };
    while !state.groups.is_closed() {
        queue.blocking_dispatch(&mut state)?;
    }
    Ok(())
}

impl KeyboardLayoutHandler for State {
    fn group(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &ZcosmicKeyboardLayoutV1,
        group: u32,
    ) {
        self.groups.unbounded_send(group as usize).ok();
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    sctk::registry_handlers![SeatState];
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        handle: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            // Only the layout is wanted, so the keyboard itself is let go.
            let keyboard = seat.get_keyboard(handle, ());
            let layout = self.layouts.get_keyboard_layout(&keyboard, handle);
            keyboard.release();
            self.keyboard = layout.map(|layout| Keyboard { seat, layout });
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            self.keyboard.take_if(|keyboard| keyboard.seat == seat);
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.keyboard.take_if(|keyboard| keyboard.seat == seat);
    }
}

sctk::delegate_registry!(State);
sctk::delegate_seat!(State);
cctk::delegate_keyboard_layout!(State);
delegate_noop!(State: ignore wl_keyboard::WlKeyboard);
