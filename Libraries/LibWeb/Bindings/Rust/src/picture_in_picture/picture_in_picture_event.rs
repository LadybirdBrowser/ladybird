/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PictureInPictureEvent, https://w3c.github.io/picture-in-picture/#pictureinpictureevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::event_target::{CppEvent, current_high_resolution_time};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::{CallContext, WebIdlResult};
use crate::css::css_rule::wrap_cpp_cell;
use crate::dom::event::EventInit;

/// The dictionary PictureInPictureEventInit of PictureInPicture/PictureInPictureEvent.idl.
pub(crate) struct PictureInPictureEventInit {
    pub(crate) parent: EventInit,
    pub(crate) picture_in_picture_window: CppInterface,
}

// https://w3c.github.io/picture-in-picture/#pictureinpictureevent
#[derive(Trace)]
pub(crate) struct PictureInPictureEvent {
    event: CppEvent,
    picture_in_picture_window: CppCell,
}

impl Wrappable for PictureInPictureEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl PictureInPictureEvent {
    /// # Safety
    ///
    /// `window` must be a live PictureInPictureWindow.
    pub(crate) unsafe fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: &EventInit,
        window: *mut c_void,
    ) -> Ref<PictureInPictureEvent> {
        let event = CppEvent::create_for_owner_at(
            time_stamp,
            event_name,
            event_init.bubbles,
            event_init.cancelable,
            event_init.composed,
        );
        // SAFETY: The caller passes a live PictureInPictureWindow.
        let picture_in_picture_window = unsafe { CppCell::from_raw(window) };
        let object = allocate(vm, |_| PictureInPictureEvent {
            event,
            picture_in_picture_window,
        });
        object.event.set_owner(object);
        object
    }

    pub(crate) fn construct(
        cx: &mut CallContext,
        r#type: Utf16String,
        event_init_dict: PictureInPictureEventInit,
    ) -> WebIdlResult<Ref<PictureInPictureEvent>> {
        let window = event_init_dict.picture_in_picture_window.cell();
        // SAFETY: The window is live.
        Ok(unsafe {
            Self::create(
                cx.vm(),
                current_high_resolution_time(cx.realm()),
                &r#type,
                &event_init_dict.parent,
                window.as_ptr(),
            )
        })
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    pub(crate) fn picture_in_picture_window(&self, cx: &mut CallContext) -> WebIdlResult<CppInterface> {
        Ok(wrap_cpp_cell(cx, &self.picture_in_picture_window))
    }
}

/// The Event of a new trusted PictureInPictureEvent, for the implementation to fire.
///
/// # Safety
///
/// The VM, the realm and the window must be live. The type is lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_picture_in_picture_event_create(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    window: *mut c_void,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event_init = EventInit {
        bubbles,
        cancelable,
        composed,
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    // SAFETY: The caller passes a live PictureInPictureWindow.
    let event = unsafe { PictureInPictureEvent::create(vm, time_stamp, &r#type, &event_init, window) };
    event.event().as_ptr()
}
