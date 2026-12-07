//! xdg-activation tokens, so the browser a profile opens in takes focus.
//!
//! Wayland compositors only let a window take focus when it presents a token
//! that a focused client asked for with the serial of a recent input event.
//! A launcher passes that token to the program it starts in
//! `XDG_ACTIVATION_TOKEN`. GPUI asks for one only when it opens a URL itself,
//! so the picker asks for its own: it shares GPUI's Wayland connection through
//! the window's raw handles, on a separate event queue, and listens to the
//! keyboard and pointer to learn the serial of the latest press.

use gpui_kit::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};

/// Evdev keycodes of the digit row, `1` to `0`.
const DIGIT_ROW: std::ops::RangeInclusive<u32> = 2..=11;

pub struct Activation {
    queue: EventQueue<State>,
    state: State,
    activation: xdg_activation_v1::XdgActivationV1,
    seat: wl_seat::WlSeat,
    surface: wl_surface::WlSurface,
}

#[derive(Default)]
struct State {
    /// Serial of the latest key or button press.
    serial: Option<u32>,
    /// Evdev keycode of the latest key press.
    last_key: Option<u32>,
    token: Option<String>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
}

impl Activation {
    /// Connects to the window's Wayland connection, or `None` off Wayland or
    /// when the compositor has no xdg-activation.
    pub fn new(window: &Window) -> Option<Self> {
        let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
            return None;
        };
        let RawWindowHandle::Wayland(surface) =
            HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        // SAFETY: GPUI owns the display and keeps it open for the life of the
        // application; a foreign backend never closes it.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        // SAFETY: the pointer is the window's live wl_surface proxy.
        let surface_id = unsafe {
            ObjectId::from_ptr(
                wl_surface::WlSurface::interface(),
                surface.surface.as_ptr().cast(),
            )
        }
        .ok()?;
        let surface = wl_surface::WlSurface::from_id(&connection, surface_id).ok()?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection).ok()?;
        let handle = queue.handle();
        let activation: xdg_activation_v1::XdgActivationV1 =
            globals.bind(&handle, 1..=1, ()).ok()?;
        let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=5, ()).ok()?;
        let mut state = State::default();
        // Learns the seat's capabilities and binds its keyboard and pointer.
        queue.roundtrip(&mut state).ok()?;
        Some(Self {
            queue,
            state,
            activation,
            seat,
            surface,
        })
    }

    fn catch_up(&mut self) {
        let _ = self.queue.dispatch_pending(&mut self.state);
        let _ = self.queue.roundtrip(&mut self.state);
    }

    /// The digit-row key of the latest key press, as `0` for `1` up to `9` for `0`.
    pub fn last_digit(&mut self) -> Option<usize> {
        self.catch_up();
        digit_row_index(self.state.last_key?)
    }

    /// Asks the compositor for a token that lets a launched program take focus.
    pub fn token(&mut self) -> Option<String> {
        self.catch_up();
        self.state.token = None;
        let token = self
            .activation
            .get_activation_token(&self.queue.handle(), ());
        if let Some(serial) = self.state.serial {
            token.set_serial(serial, &self.seat);
        }
        token.set_surface(&self.surface);
        token.commit();
        // The compositor answers within a round trip or two.
        for _ in 0..4 {
            if self.state.token.is_some() || self.queue.roundtrip(&mut self.state).is_err() {
                break;
            }
        }
        token.destroy();
        let _ = self.queue.flush();
        self.state.token.take()
    }
}

fn digit_row_index(keycode: u32) -> Option<usize> {
    DIGIT_ROW
        .contains(&keycode)
        .then(|| (keycode - DIGIT_ROW.start()) as usize)
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
            state.keyboard = Some(seat.get_keyboard(handle, ()));
        }
        if capabilities.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
            state.pointer = Some(seat.get_pointer(handle, ()));
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key {
            serial,
            key,
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
            ..
        } = event
        {
            state.serial = Some(serial);
            state.last_key = Some(key);
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button {
            serial,
            state: WEnum::Value(wl_pointer::ButtonState::Pressed),
            ..
        } = event
        {
            state.serial = Some(serial);
        }
    }
}

impl Dispatch<xdg_activation_v1::XdgActivationV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &xdg_activation_v1::XdgActivationV1,
        _: xdg_activation_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            state.token = Some(token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::digit_row_index;

    #[test]
    fn digit_row_keycodes_map_to_rows() {
        assert_eq!(digit_row_index(2), Some(0));
        assert_eq!(digit_row_index(11), Some(9));
        assert_eq!(digit_row_index(1), None);
        assert_eq!(digit_row_index(12), None);
    }
}
