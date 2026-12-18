/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PageSwapEvent, https://html.spec.whatwg.org/multipage/browsing-the-web.html#pageswapevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
use crate::html::navigation_activation::NavigationActivation;
use crate::view_transition::view_transition::ViewTransition;

/// The dictionary PageSwapEventInit of HTML/PageSwapEvent.idl.
pub(crate) struct PageSwapEventInit {
    pub(crate) parent: EventInit,
    pub(crate) activation: Option<Ref<NavigationActivation>>,
    pub(crate) view_transition: Option<Ref<ViewTransition>>,
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#pageswapevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct PageSwapEvent {
    event: Event,
    activation: Option<Ref<NavigationActivation>>,
    view_transition: Option<Ref<ViewTransition>>,
}

impl Inherits<Event> for PageSwapEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for PageSwapEvent {}

impl PageSwapEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: PageSwapEventInit,
    ) -> WebIdlResult<Ref<PageSwapEvent>> {
        let event_init = event_init_dict.parent;
        let event = Event::new::<PageSwapEvent>(cx.realm(), &r#type, &event_init);
        let object = allocate(cx.vm(), |_| PageSwapEvent {
            event,
            activation: event_init_dict.activation,
            view_transition: event_init_dict.view_transition,
        });
        Ok(object)
    }

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#dom-pageswapevent-activation
    pub(crate) fn activation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<NavigationActivation>>> {
        Ok(self.activation)
    }

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#dom-pageswapevent-viewtransition
    pub(crate) fn view_transition(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<ViewTransition>>> {
        Ok(self.view_transition)
    }
}
