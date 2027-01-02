/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaSession, https://w3c.github.io/mediasession/#mediasession

use core::cell::Cell;

use ak::Utf16String;
use ak::time::MonotonicTime;
use libipc_rust::wire::{Decode, Encode};
use libjs_rust::api::{GcRefCell, Must, PrimitiveString, PropertyKey, Trace, Value, Vm};
use libsnapshot_rust::SnapshotInParts;
use libsnapshot_rust::field::AtRest;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{
    Ref, Wrappable, allocate, create_dictionary_object, implementation_of, set_dictionary_member,
};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::bindings::{Exception, WebIdlResult};
use crate::media_session::active_media_session::session_state_changed;
use crate::media_session::media_metadata::MediaMetadata;
use crate::page::state::PageState;

// https://w3c.github.io/mediasession/#enumdef-mediasessionplaybackstate
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaSessionPlaybackState {
    None,
    Paused,
    Playing,
}

impl AtRest for MediaSessionPlaybackState {
    fn is_at_rest(&self) -> bool {
        *self == Self::None
    }
}

// https://w3c.github.io/mediasession/#enumdef-mediasessionaction
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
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
    /// The bit of the action in a mask of actions.
    pub(super) fn bit(self) -> u32 {
        1 << self as u32
    }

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
#[derive(Clone, Copy, PartialEq)]
pub(super) struct PositionState {
    pub(super) duration: f64,
    pub(super) playback_rate: f64,
    pub(super) position: f64,
    // https://w3c.github.io/mediasession/#last-position-updated-time
    pub(super) last_position_updated_time: MonotonicTime,
}

impl PositionState {
    /// The state at a later time, where the media played since.
    pub(super) fn advanced_to(self, now: MonotonicTime) -> Self {
        let elapsed = (now - self.last_position_updated_time).to_seconds_f64();
        Self {
            position: (self.position + elapsed * self.playback_rate).clamp(0.0, self.duration),
            last_position_updated_time: now,
            ..self
        }
    }
}

#[derive(Trace)]
struct ActionHandler {
    #[gc(untraced)]
    action: MediaSessionAction,
    handler: CallbackFunction,
}

// https://w3c.github.io/mediasession/#mediasession
#[derive(Trace, SnapshotInParts)]
pub(crate) struct MediaSession {
    #[snapshot(made_again = "with the window")]
    window: CppWindow,
    #[snapshot(refused = "navigator.mediaSession.metadata")]
    metadata: GcRefCell<Option<Ref<MediaMetadata>>>,
    #[gc(untraced)]
    #[snapshot(refused = "navigator.mediaSession.playbackState")]
    playback_state: Cell<MediaSessionPlaybackState>,
    // https://w3c.github.io/mediasession/#supported-media-session-actions
    #[snapshot(refused = "a handler of navigator.mediaSession")]
    action_handlers: GcRefCell<Vec<ActionHandler>>,
    #[gc(untraced)]
    #[snapshot(refused = "a position of navigator.mediaSession")]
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
        let page = PageState::of_document(&self.window.associated_document());
        session_state_changed(page, Vm::of_this_thread());
    }

    pub(super) fn current_metadata(&self) -> Option<Ref<MediaMetadata>> {
        *self.metadata.borrow()
    }

    pub(super) fn declared_playback_state(&self) -> MediaSessionPlaybackState {
        self.playback_state.get()
    }

    pub(super) fn position_state(&self) -> Option<PositionState> {
        self.position_state.get()
    }

    /// The handler of the action in the supported media session actions, if any.
    pub(super) fn action_handler(&self, action: MediaSessionAction) -> Option<CallbackFunction> {
        let action_handlers = self.action_handlers.borrow();
        let entry = action_handlers.iter().find(|entry| entry.action == action);
        entry.map(|entry| entry.handler.clone())
    }

    /// The supported media session actions, as a mask.
    pub(super) fn supported_actions(&self) -> u32 {
        let action_handlers = self.action_handlers.borrow();
        action_handlers.iter().fold(0, |mask, entry| mask | entry.action.bit())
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
        self.position_state.set(Some(PositionState {
            duration,
            playback_rate,
            position,
            last_position_updated_time: MonotonicTime::now(),
        }));
        self.state_changed();
        Ok(())
    }
}

/// The string of the action, which the caller owns.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_session_action_to_string(action: MediaSessionAction) -> usize {
    Utf16String::from_utf8(action.as_str()).into_raw()
}

/// The members of a MediaSessionActionDetails that handling a media session action gives.
/// https://w3c.github.io/mediasession/#dictdef-mediasessionactiondetails
#[derive(Clone, Copy)]
pub(crate) struct MediaSessionActionDetails {
    pub(crate) action: MediaSessionAction,
    pub(crate) seek_offset: Option<f64>,
    pub(crate) seek_time: Option<f64>,
    pub(crate) fast_seek: Option<bool>,
}

impl MediaSessionActionDetails {
    /// Runs the handler with the details, step 7 of
    /// https://w3c.github.io/mediasession/#handle-media-session-action.
    pub(super) fn run_handler(&self, vm: &Vm, handler: &CallbackFunction) {
        // 7. Run handler with the details parameter set to: MediaSessionActionDetails.
        // NB: The details object is created in the realm of the handler, with its members in this order.
        with_call_context(vm, handler.callback_realm(), |cx| {
            let details_object = create_dictionary_object(cx);
            let set = |name: &str, value: Value| {
                set_dictionary_member(cx, details_object, &PropertyKey::from_utf8(name), value).must();
            };
            set(
                "action",
                Value::from_string(PrimitiveString::create_from_ascii(vm, self.action.as_str().as_bytes())),
            );
            if let Some(seek_offset) = self.seek_offset {
                set("seekOffset", Value::from_f64(seek_offset));
            }
            if let Some(seek_time) = self.seek_time {
                set("seekTime", Value::from_f64(seek_time));
            }
            if let Some(fast_seek) = self.fast_seek {
                set("fastSeek", if fast_seek { Value::TRUE } else { Value::FALSE });
            }
            handler.invoke_and_report(vm, (), (Value::from_object(details_object),));
        });
    }
}
