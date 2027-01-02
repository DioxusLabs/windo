//! An event loop's sink to deliver events from the Wayland event callbacks.

use std::vec::Drain;

use windo_common::text_input::ImeSession;
use windo_core::event::{DeviceEvent, Ime, WindowEvent};
use windo_core::window::WindowId;

use super::Event;

/// An event loop's sink to deliver events from the Wayland event callbacks
/// to the windo's user.
#[derive(Default, Debug)]
pub struct EventSink {
    pub(crate) window_events: Vec<Event>,
}

impl EventSink {
    pub fn new() -> Self {
        Default::default()
    }

    /// Return `true` if there're pending events.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.window_events.is_empty()
    }

    /// Add new device event to a queue.
    #[inline]
    pub fn push_device_event(&mut self, event: DeviceEvent) {
        self.window_events.push(Event::Device { event });
    }

    /// Add new window event to a queue.
    #[inline]
    pub fn push_window_event(&mut self, event: WindowEvent, window_id: WindowId) {
        self.window_events.push(Event::Window { event, window_id });
    }

    /// Add an event of the input method, in the session that it is sent in.
    #[inline]
    pub fn push_ime_event(&mut self, ime: Ime, window_id: WindowId, session: ImeSession) {
        self.window_events.push(Event::Ime { window_id, ime, session });
    }

    #[inline]
    pub fn append(&mut self, other: &mut Self) {
        self.window_events.append(&mut other.window_events);
    }

    #[inline]
    pub(crate) fn drain(&mut self) -> Drain<'_, Event> {
        self.window_events.drain(..)
    }
}
