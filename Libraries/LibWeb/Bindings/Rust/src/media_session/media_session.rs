/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaSession, https://w3c.github.io/mediasession/#mediasession

use core::cell::Cell;
use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Must, PrimitiveString, PropertyKey, Trace, Value, Vm};

use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{
    InterfaceCell, Ref, Wrappable, allocate, cell_into_abi, create_dictionary_object, implementation_of,
    set_dictionary_member,
};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::bindings::{Exception, WebIdlResult};
use crate::html::navigator::Navigator;
use crate::media_session::media_metadata::MediaMetadata;

unsafe extern "C" {
    /// Tells the active media session tracker of the page of the Window that a media session of it changed.
    fn web_media_session_state_changed(window: *mut c_void);

    /// The current monotonic time, in nanoseconds.
    fn web_media_session_monotonic_now() -> i64;
}

// https://w3c.github.io/mediasession/#enumdef-mediasessionplaybackstate
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaSessionPlaybackState {
    None,
    Paused,
    Playing,
}

// https://w3c.github.io/mediasession/#enumdef-mediasessionaction
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaSessionAction {
    Play,
    Pause,
    Seekbackward,
    Seekforward,
    Previoustrack,
    Nexttrack,
    Skipad,
    Stop,
    Seekto,
    Togglemicrophone,
    Togglecamera,
    Togglescreenshare,
    Hangup,
    Previousslide,
    Nextslide,
    Enterpictureinpicture,
    Voiceactivity,
}

impl MediaSessionAction {
    /// The string of the enumeration value.
    fn as_str(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Seekbackward => "seekbackward",
            Self::Seekforward => "seekforward",
            Self::Previoustrack => "previoustrack",
            Self::Nexttrack => "nexttrack",
            Self::Skipad => "skipad",
            Self::Stop => "stop",
            Self::Seekto => "seekto",
            Self::Togglemicrophone => "togglemicrophone",
            Self::Togglecamera => "togglecamera",
            Self::Togglescreenshare => "togglescreenshare",
            Self::Hangup => "hangup",
            Self::Previousslide => "previousslide",
            Self::Nextslide => "nextslide",
            Self::Enterpictureinpicture => "enterpictureinpicture",
            Self::Voiceactivity => "voiceactivity",
        }
    }
}

// https://w3c.github.io/mediasession/#dictdef-mediapositionstate
pub(crate) struct MediaPositionState {
    pub(crate) duration: Option<f64>,
    pub(crate) playback_rate: Option<f64>,
    pub(crate) position: Option<f64>,
}

// https://w3c.github.io/mediasession/#position-state
#[derive(Clone, Copy)]
struct PositionState {
    duration: f64,
    playback_rate: f64,
    position: f64,
    // https://w3c.github.io/mediasession/#last-position-updated-time
    last_position_updated_time: i64,
}

#[derive(Trace)]
struct ActionHandler {
    #[gc(untraced)]
    action: MediaSessionAction,
    handler: CallbackFunction,
}

// https://w3c.github.io/mediasession/#mediasession
#[derive(Trace)]
pub(crate) struct MediaSession {
    window: CppWindow,
    metadata: GcRefCell<Option<Ref<MediaMetadata>>>,
    #[gc(untraced)]
    playback_state: Cell<MediaSessionPlaybackState>,
    // https://w3c.github.io/mediasession/#supported-media-session-actions
    action_handlers: GcRefCell<Vec<ActionHandler>>,
    #[gc(untraced)]
    position_state: Cell<Option<PositionState>>,
}

impl Wrappable for MediaSession {}

impl MediaSession {
    pub(crate) fn create(vm: &Vm, window: CppWindow) -> Ref<Self> {
        allocate(vm, |_| Self {
            window,
            metadata: GcRefCell::new(None),
            playback_state: Cell::new(MediaSessionPlaybackState::None),
            action_handlers: GcRefCell::new(Vec::new()),
            position_state: Cell::new(None),
        })
    }

    pub(crate) fn state_changed(&self) {
        // SAFETY: The cell keeps the Window alive.
        unsafe { web_media_session_state_changed(self.window.as_ptr()) };
    }

    // https://w3c.github.io/mediasession/#dom-mediasession-metadata
    pub(crate) fn metadata(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<MediaMetadata>>> {
        Ok(*self.metadata.borrow())
    }

    pub(crate) fn set_metadata(
        &self,
        cx: &BrandedCallContext<'_>,
        value: Option<Ref<MediaMetadata>>,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();

        // 1. If the MediaSession's metadata is not null, set its media session to null.
        if let Some(metadata) = *self.metadata.borrow() {
            metadata.set_media_session(vm, None);
        }

        // 2. Set the MediaSession's metadata to value.
        *self.metadata.borrow_mut(vm) = value;

        // 3. If the MediaSession's metadata is not null, set its media session to the current MediaSession.
        if let Some(metadata) = value {
            metadata.set_media_session(vm, Some(implementation_of::<MediaSession>(vm.this_value().as_object())));
        }

        // 4. In parallel, run the update metadata algorithm.
        self.state_changed();
        Ok(())
    }

    // https://w3c.github.io/mediasession/#dom-mediasession-playbackstate
    pub(crate) fn playback_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<MediaSessionPlaybackState> {
        Ok(self.playback_state.get())
    }

    pub(crate) fn set_playback_state(
        &self,
        _: &BrandedCallContext<'_>,
        value: MediaSessionPlaybackState,
    ) -> WebIdlResult<()> {
        // On setting, the user agent MUST set the IDL attribute to the new value if it is a valid
        // MediaSessionPlaybackState value.
        self.playback_state.set(value);

        // Setting playbackState may cause the actual playback state to change and run the media session actions
        // update algorithm.
        self.state_changed();
        Ok(())
    }

    // https://w3c.github.io/mediasession/#update-action-handler-algorithm
    pub(crate) fn set_action_handler(
        &self,
        cx: &BrandedCallContext<'_>,
        action: MediaSessionAction,
        handler: Option<CallbackFunction>,
    ) -> WebIdlResult<()> {
        let mut action_handlers = self.action_handlers.borrow_mut(cx.vm());

        // 1. If handler is null, remove action from the supported media session actions for MediaSession
        //    and abort these steps.
        let Some(handler) = handler else {
            action_handlers.retain(|entry| entry.action != action);
            drop(action_handlers);
            self.state_changed();
            return Ok(());
        };

        // 2. Add action to the supported media session actions for MediaSession and associate to it the handler.
        match action_handlers.iter_mut().find(|entry| entry.action == action) {
            Some(entry) => entry.handler = handler,
            None => action_handlers.push(ActionHandler { action, handler }),
        }
        drop(action_handlers);

        self.state_changed();
        Ok(())
    }

    // https://w3c.github.io/mediasession/#dom-mediasession-setpositionstate
    pub(crate) fn set_position_state(&self, _: &BrandedCallContext<'_>, state: MediaPositionState) -> WebIdlResult<()> {
        // 1. If state is an empty dictionary, clear the position state and abort these steps.
        if state.duration.is_none() && state.position.is_none() && state.playback_rate.is_none() {
            self.position_state.set(None);
            self.state_changed();
            return Ok(());
        }

        // 2. If state's duration is not present, throw a TypeError.
        let Some(duration) = state.duration else {
            return Err(Exception::type_error("Position state requires a duration"));
        };

        // 3. If state's duration is negative or NaN, throw a TypeError.
        if duration < 0.0 || duration.is_nan() {
            return Err(Exception::type_error(
                "Position state duration must be non-negative and not NaN",
            ));
        }

        // 4. If state's position is not present, set it to zero.
        let position = state.position.unwrap_or(0.0);

        // 5. If state's position is negative or greater than duration, throw a TypeError.
        if position < 0.0 || position > duration {
            return Err(Exception::type_error("Position must be between zero and duration"));
        }

        // 6. If state's playbackRate is not present, set it to 1.0.
        let playback_rate = state.playback_rate.unwrap_or(1.0);

        // 7. If state's playbackRate is zero, throw a TypeError.
        if playback_rate == 0.0 {
            return Err(Exception::type_error("Position state playback rate must be nonzero"));
        }

        // 8. Update the position state and last position updated time.
        // SAFETY: The function has no preconditions.
        let last_position_updated_time = unsafe { web_media_session_monotonic_now() };
        self.position_state.set(Some(PositionState {
            duration,
            playback_rate,
            position,
            last_position_updated_time,
        }));
        self.state_changed();
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_session_of_window(window: &LentCppCell<cpp_class::Window>) -> *mut c_void {
    let vm = window.vm();
    let navigator = Navigator::of_window(vm, &CppWindow::from_lent(window));
    cell_into_abi(navigator.associated_media_session(vm))
}

/// The metadata of the MediaSession that `session` is, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_session_metadata(session: &InterfaceCell) -> *mut c_void {
    match *session.implementation::<MediaSession>().metadata.borrow() {
        Some(metadata) => cell_into_abi(metadata),
        None => core::ptr::null_mut(),
    }
}

/// The declared playback state of the MediaSession that `session` is.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_session_playback_state(session: &InterfaceCell) -> MediaSessionPlaybackState {
    session.implementation::<MediaSession>().playback_state.get()
}

/// The string of the action, which the caller owns.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_session_action_to_string(action: MediaSessionAction) -> usize {
    Utf16String::from_utf8(action.as_str()).into_raw()
}

/// Whether the MediaSession that `session` is has a position state, which goes to the out-parameters if so.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_session_position_state(
    session: &InterfaceCell,
    duration: &mut f64,
    playback_rate: &mut f64,
    position: &mut f64,
    last_position_updated_time: &mut i64,
) -> bool {
    let Some(state) = session.implementation::<MediaSession>().position_state.get() else {
        return false;
    };
    *duration = state.duration;
    *playback_rate = state.playback_rate;
    *position = state.position;
    *last_position_updated_time = state.last_position_updated_time;
    true
}

/// The WebIDL::CallbackType of the handler of the action in the MediaSession that `session` is, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_session_action_handler(
    session: &InterfaceCell,
    action: MediaSessionAction,
) -> *mut c_void {
    session
        .implementation::<MediaSession>()
        .action_handlers
        .borrow()
        .iter()
        .find(|entry| entry.action == action)
        .map_or(core::ptr::null_mut(), |entry| entry.handler.as_ptr())
}

/// The members of a MediaSessionActionDetails that handling a media session action gives, each with whether it is
/// present. https://w3c.github.io/mediasession/#dictdef-mediasessionactiondetails
#[repr(C)]
pub struct MediaSessionActionDetails {
    action: MediaSessionAction,
    has_seek_offset: bool,
    has_seek_time: bool,
    has_fast_seek: bool,
    fast_seek: bool,
    seek_offset: f64,
    seek_time: f64,
}

/// Runs the handler of the action in the MediaSession that `session` is with the details, step 7 of
/// https://w3c.github.io/mediasession/#handle-media-session-action. The session has a handler for the action.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_session_run_action_handler(
    session: &InterfaceCell,
    details: &MediaSessionActionDetails,
) {
    let handler = session
        .implementation::<MediaSession>()
        .action_handlers
        .borrow()
        .iter()
        .find(|entry| entry.action == details.action)
        .map(|entry| entry.handler.clone())
        .expect("the session has a handler for the action");

    let vm = session.vm();

    // 7. Run handler with the details parameter set to: MediaSessionActionDetails.
    // NB: The details object is created in the realm of the handler, with its members in this order.
    with_call_context(vm, handler.callback_realm(), |cx| {
        let details_object = create_dictionary_object(cx);
        let set = |name: &str, value: Value| {
            set_dictionary_member(cx, details_object, &PropertyKey::from_utf8(name), value).must();
        };
        set(
            "action",
            Value::from_string(PrimitiveString::create_from_ascii(
                vm,
                details.action.as_str().as_bytes(),
            )),
        );
        if details.has_seek_offset {
            set("seekOffset", Value::from_f64(details.seek_offset));
        }
        if details.has_seek_time {
            set("seekTime", Value::from_f64(details.seek_time));
        }
        if details.has_fast_seek {
            set("fastSeek", if details.fast_seek { Value::TRUE } else { Value::FALSE });
        }
        handler.invoke_and_report(vm, (), (Value::from_object(details_object),));
    });
}

/// The supported media session actions of the MediaSession that `session` is, as a mask of the bits that the actions
/// are the indices of.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_session_supported_actions(session: &InterfaceCell) -> u32 {
    session
        .implementation::<MediaSession>()
        .action_handlers
        .borrow()
        .iter()
        .fold(0, |mask, entry| mask | (1 << entry.action as u32))
}
