//! Text fields in apps (`text_input_v3`): the window manager is told when
//! one has the keyboard, which brings up the on-screen one on a tablet, and
//! what is typed there that no key of the layout has (another alphabet's
//! letters, emoji) goes into it as text.
//!
//! Smithay has this only for an input method that is a program of its own;
//! here it is the window manager's keyboard. X11 apps say nothing of their
//! fields: the keyboard is asked for with its button there.

use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_manager_v3::{
    self, ZwpTextInputManagerV3,
};
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{self, ZwpTextInputV3};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};

use crate::state::State;

/// One of an app's ways to be typed into: most have one.
struct Input {
    object: ZwpTextInputV3,
    /// How many times it has committed, said back to it with text.
    commits: u32,
    /// Whether a field has the keyboard, as asked since the last commit,
    /// and as committed.
    asked: Option<bool>,
    on: bool,
}

#[derive(Default)]
pub struct Typing {
    inputs: Vec<Input>,
    focus: Option<WlSurface>,
    /// The window last said to want text.
    told: Option<u64>,
}

impl Typing {
    pub fn new(dh: &DisplayHandle) -> Typing {
        dh.create_global::<State, ZwpTextInputManagerV3, _>(1, ());
        Typing::default()
    }

    fn of<'a>(&'a mut self, surface: &'a WlSurface) -> impl Iterator<Item = &'a mut Input> {
        self.inputs.iter_mut().filter(|i| i.object.id().same_client_as(&surface.id()))
    }

    /// The keyboard is on `surface` now.
    pub fn focus(&mut self, surface: Option<&WlSurface>) {
        if self.focus.as_ref() == surface {
            return;
        }
        if let Some(before) = self.focus.take().filter(|s| s.is_alive()) {
            for input in self.of(&before) {
                input.object.leave(&before);
                (input.on, input.asked) = (false, None);
            }
        }
        if let Some(surface) = surface {
            for input in self.of(surface) {
                input.object.enter(surface);
            }
            self.focus = Some(surface.clone());
        }
    }

    /// `text` put into the field that has the keyboard; false where none
    /// says it has.
    pub fn put(&mut self, text: &str) -> bool {
        let Some(input) = self.inputs.iter().find(|i| i.on) else {
            return false;
        };
        input.object.commit_string(Some(text.to_string()));
        input.object.done(input.commits);
        true
    }
}

impl State {
    /// The window manager told whether a field has the keyboard, where that
    /// is new.
    pub(crate) fn say_typing(&mut self) {
        let on = self.typing.inputs.iter().any(|i| i.on);
        let at = self.typing.focus.clone().filter(|_| on).and_then(|surface| self.window_of(&surface));
        let now = at.map(|at| self.windows[at].key);
        let before = std::mem::replace(&mut self.typing.told, now);
        if before != now {
            if let Some(key) = before {
                self.display.set_text_input(key, false);
            }
            if let Some(key) = now {
                self.display.set_text_input(key, true);
            }
        }
    }
}

impl GlobalDispatch<ZwpTextInputManagerV3, ()> for State {
    fn bind(_: &mut State, _: &DisplayHandle, _: &Client, manager: New<ZwpTextInputManagerV3>, _: &(), init: &mut DataInit<'_, State>) {
        init.init(manager, ());
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for State {
    fn request(
        state: &mut State,
        _: &Client,
        _: &ZwpTextInputManagerV3,
        request: zwp_text_input_manager_v3::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, State>,
    ) {
        if let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request {
            let object = init.init(id, ());
            if let Some(focus) = state.typing.focus.as_ref().filter(|s| s.id().same_client_as(&object.id())) {
                object.enter(focus);
            }
            state.typing.inputs.push(Input { object, commits: 0, asked: None, on: false });
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for State {
    fn request(
        state: &mut State,
        _: &Client,
        object: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, State>,
    ) {
        let has = state.typing.focus.as_ref().is_some_and(|s| s.id().same_client_as(&object.id()));
        let Some(input) = state.typing.inputs.iter_mut().find(|i| i.object == *object) else {
            return;
        };
        match request {
            zwp_text_input_v3::Request::Enable => input.asked = Some(true),
            zwp_text_input_v3::Request::Disable => input.asked = Some(false),
            zwp_text_input_v3::Request::Commit => {
                input.commits = input.commits.wrapping_add(1);
                if let Some(on) = input.asked.take() {
                    let again = input.on && on && has;
                    input.on = on && has;
                    if again {
                        // A tap in the field that has the keyboard already:
                        // the window manager brings up its own for a tap,
                        // and did not as the app opened.
                        state.typing.told = None;
                    }
                    state.say_typing();
                }
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut State, _: ClientId, object: &ZwpTextInputV3, _: &()) {
        state.typing.inputs.retain(|i| i.object != *object);
        state.say_typing();
    }
}
