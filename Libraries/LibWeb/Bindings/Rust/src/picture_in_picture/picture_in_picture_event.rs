/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PictureInPictureEvent, https://w3c.github.io/picture-in-picture/#pictureinpictureevent

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings::event_target_of_node;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};
use crate::dom::event_target::dispatch;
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

inherits_event!(PictureInPictureEvent, Event, event);

impl Wrappable for PictureInPictureEvent {}

impl PictureInPictureEvent {
    pub(crate) fn create(
        vm: &Vm,
        event_name: &Utf16String,
        event_init: &EventInit,
        picture_in_picture_window: Ref<PictureInPictureWindow>,
    ) -> Ref<PictureInPictureEvent> {
        let event = Event::new::<PictureInPictureEvent>(event_name, event_init);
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

/// Fires an event with the name at the element, using PictureInPictureEvent, with its bubbles attribute initialized to
/// true and its pictureInPictureWindow attribute initialized to the window.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_picture_in_picture_fire_an_event(
    element: &NodeCell,
    event_name: LentUtf16FlyString<'_>,
    window: &InterfaceCell,
) {
    let vm = window.vm();
    let event_init = EventInit {
        bubbles: true,
        ..EventInit::default()
    };
    let event_name: Utf16String = event_name.to_utf16_fly_string().into();
    let event = PictureInPictureEvent::create(vm, &event_name, &event_init, window.object());
    dispatch(vm, event_target_of_node(element), event.into());
}
