/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PictureInPictureEvent, https://w3c.github.io/picture-in-picture/#pictureinpictureevent

use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Inherits, InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
use crate::picture_in_picture::picture_in_picture_window::PictureInPictureWindow;

/// The dictionary PictureInPictureEventInit of PictureInPicture/PictureInPictureEvent.idl.
pub(crate) struct PictureInPictureEventInit {
    pub(crate) parent: EventInit,
    pub(crate) picture_in_picture_window: Ref<PictureInPictureWindow>,
}

// https://w3c.github.io/picture-in-picture/#pictureinpictureevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct PictureInPictureEvent {
    event: Event,
    picture_in_picture_window: Ref<PictureInPictureWindow>,
}

impl Inherits<Event> for PictureInPictureEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for PictureInPictureEvent {}

impl PictureInPictureEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: &EventInit,
        picture_in_picture_window: Ref<PictureInPictureWindow>,
    ) -> Ref<PictureInPictureEvent> {
        let event = Event::new_at::<PictureInPictureEvent>(time_stamp, event_name, event_init);
        allocate(vm, |_| PictureInPictureEvent {
            event,
            picture_in_picture_window,
        })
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

    pub(crate) fn picture_in_picture_window(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Ref<PictureInPictureWindow>> {
        Ok(self.picture_in_picture_window)
    }
}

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
    cell_into_abi(event)
}
