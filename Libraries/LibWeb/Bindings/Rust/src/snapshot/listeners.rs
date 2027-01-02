/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The event listeners and event handlers of nodes, of the document, of the window and of AbortSignals.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libsnapshot_rust::{Refusal, Snapshot};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::event_handlers::SavedEventHandlerValue;
use libweb_rust::dom::event_target::EventTargetCell;
use libweb_rust::dom::page_snapshot::saved_listeners::{ListenerInList, event_listener_list, restore_event_handler};

use super::callbacks::SavedCallback;
use super::{PageLoader, Stage};
use crate::bindings::callback::{CallbackFunction, CallbackTypeData};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::world::on_main_thread;
use crate::dom::event_target::{FlattenedOptions, add_an_event_listener};

/// The event listener list of an event target, in its order.
#[derive(Snapshot)]
pub(super) struct SavedListeners {
    #[snapshot("event listener list")]
    listeners: Vec<SavedListener>,
}

#[derive(Snapshot)]
enum SavedListener {
    #[snapshot("listener")]
    OfScript {
        event_type: Utf16FlyString,
        callback: SavedCallback,
        capture: bool,
        passive: Option<bool>,
        once: bool,
    },
    /// The listener that calls an event handler. Activating the handler makes it again.
    #[snapshot("event handler")]
    OfEventHandler {
        name: Utf16FlyString,
        value: SavedEventHandler,
    },
}

#[derive(Snapshot)]
enum SavedEventHandler {
    /// This is what remains of a content attribute whose code does not compile.
    #[snapshot("null")]
    Null,
    #[snapshot("internal raw uncompiled handler")]
    Uncompiled(Utf16String),
    #[snapshot("callback")]
    Callback(CallbackFunction),
}

impl SavedListeners {
    /// Those of an event target, which starts at `target`.
    pub(super) fn of(target: NonNull<c_void>) -> Self {
        // SAFETY: The caller has a live event target.
        let (cx, target) = unsafe { (dom_bindings::OnMainThreadByContract::new(), event_target_at(target)) };
        let listeners = event_listener_list(cx, target);
        Self {
            listeners: listeners.into_iter().map(SavedListener::of).collect(),
        }
    }

    /// Gives them back in Stage::Listeners.
    pub(super) fn restore(self, page: &PageLoader<'_>, target: NonNull<c_void>) {
        if !self.listeners.is_empty() {
            page.in_stage(Stage::Listeners, move |page| {
                // SAFETY: Nothing is collected before the page is loaded.
                let target = unsafe { event_target_at(target) };
                self.listeners
                    .into_iter()
                    .try_for_each(|listener| listener.restore(page, target))
            });
        }
    }
}

/// # Safety
///
/// `target` must be the start of an event target that stays live for `'a`.
unsafe fn event_target_at<'a>(target: NonNull<c_void>) -> &'a EventTargetCell {
    // SAFETY: Guaranteed by the caller.
    unsafe { target.cast().as_ref() }
}

impl SavedListener {
    fn of(in_list: ListenerInList) -> Self {
        let ListenerInList {
            listener,
            r#type,
            capture,
            passive,
            once,
            event_handler,
        } = in_list;
        match event_handler {
            Some(value) => Self::OfEventHandler {
                name: r#type,
                value: SavedEventHandler::of(value),
            },
            None => Self::OfScript {
                event_type: r#type,
                callback: SavedCallback::of(CallbackTypeData::of_listener(&listener.callback())),
                capture,
                passive,
                once,
            },
        }
    }

    fn restore(self, page: &PageLoader<'_>, target: &EventTargetCell) -> Result<(), Refusal> {
        let cx = on_main_thread(page.vm);
        let settings = settings_object_of_realm(page.vm, page.realm);
        let is_new = match self {
            Self::OfScript {
                event_type,
                callback,
                capture,
                passive,
                once,
            } => {
                let options = FlattenedOptions {
                    capture,
                    passive,
                    once,
                    signal: None,
                };
                let callback = Some((callback.object(), settings));
                add_an_event_listener(page.vm, target, event_type, callback, None, options).is_some()
            }
            Self::OfEventHandler { name, value } => {
                let can_have_content_attribute =
                    dom_bindings::event_target_is_node(cx, target) || dom_bindings::event_target_is_window(cx, target);
                if !can_have_content_attribute && !matches!(value, SavedEventHandler::Callback(_)) {
                    return Err(Refusal::damaged(
                        "an event handler is from an attribute that nothing has",
                    ));
                }
                let value = match value {
                    SavedEventHandler::Null => SavedEventHandlerValue::Callback(None),
                    SavedEventHandler::Uncompiled(body) => SavedEventHandlerValue::Uncompiled(body),
                    SavedEventHandler::Callback(callback) => {
                        SavedEventHandlerValue::Callback(NonNull::new(callback.as_ptr()))
                    }
                };
                restore_event_handler(cx, target, &name, value)
            }
        };
        match is_new {
            true => Ok(()),
            false => Err(Refusal::damaged("an event target has a listener twice")),
        }
    }
}

impl SavedEventHandler {
    fn of(value: SavedEventHandlerValue) -> Self {
        match value {
            SavedEventHandlerValue::Uncompiled(body) => Self::Uncompiled(body),
            SavedEventHandlerValue::Callback(None) => Self::Null,
            SavedEventHandlerValue::Callback(Some(callback)) => {
                // SAFETY: The event handler keeps its WebIDL::CallbackType.
                Self::Callback(unsafe { CallbackFunction::from_raw(callback.as_ptr()) })
            }
        }
    }
}
