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

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::{CppEvent, current_high_resolution_time};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInit;
use crate::picture_in_picture::picture_in_picture_window::PictureInPictureWindow;

/// The dictionary PictureInPictureEventInit of PictureInPicture/PictureInPictureEvent.idl.
pub(crate) struct PictureInPictureEventInit {
    pub(crate) parent: EventInit,
    pub(crate) picture_in_picture_window: Ref<PictureInPictureWindow>,
}

// https://w3c.github.io/picture-in-picture/#pictureinpictureevent
#[derive(Trace)]
pub(crate) struct PictureInPictureEvent {
    event: CppEvent,
    picture_in_picture_window: Ref<PictureInPictureWindow>,
}

impl Wrappable for PictureInPictureEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl PictureInPictureEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: &EventInit,
        picture_in_picture_window: Ref<PictureInPictureWindow>,
    ) -> Ref<PictureInPictureEvent> {
        let event = CppEvent::create_for_owner_at(
            time_stamp,
            event_name,
            event_init.bubbles,
            event_init.cancelable,
            event_init.composed,
        );
        let object = allocate(vm, |_| PictureInPictureEvent {
            event,
            picture_in_picture_window,
        });
        object.event.set_owner(object);
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: PictureInPictureEventInit,
    ) -> WebIdlResult<Ref<PictureInPictureEvent>> {
        Ok(Self::create(
            cx.vm(),
            current_high_resolution_time(cx.realm()),
            &r#type,
            &event_init_dict.parent,
            event_init_dict.picture_in_picture_window,
        ))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    pub(crate) fn picture_in_picture_window(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Ref<PictureInPictureWindow>> {
        Ok(self.picture_in_picture_window)
    }
}

/// The Event of a new trusted PictureInPictureEvent, for the implementation to fire.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_picture_in_picture_event_create(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    window: &InterfaceCell,
) -> *mut c_void {
    let vm = window.vm();
    let event_init = EventInit {
        bubbles,
        cancelable,
        composed,
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let event = PictureInPictureEvent::create(
        vm,
        time_stamp,
        &r#type,
        &event_init,
        window.object::<PictureInPictureWindow>(),
    );
    event.event().as_ptr()
}
