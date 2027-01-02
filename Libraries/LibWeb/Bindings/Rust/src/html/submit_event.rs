/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SubmitEvent, https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submitevent

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;
use libweb_rust::dom::event::EventRef;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::css::css_rule::wrap_cpp_cell;
use crate::dom::event::inherits_event;
use crate::dom::event::{AnyEvent, Event, EventInit};
use crate::snapshot::fields::SavedElement;

/// The dictionary SubmitEventInit of HTML/SubmitEvent.idl.
pub(crate) struct SubmitEventInit {
    pub(crate) parent: EventInit,
    pub(crate) submitter: Option<CppInterface>,
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submitevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct SubmitEvent {
    #[snapshot("Event")]
    event: Event,
    #[snapshot("submitter", with = Option<SavedElement>)]
    submitter: Option<CppCell>,
}

inherits_event!(SubmitEvent, Event, event);

impl Wrappable for SubmitEvent {}

impl SubmitEvent {
    fn create(
        vm: &Vm,
        event_name: &Utf16String,
        event_init: &EventInit,
        submitter: Option<CppCell>,
    ) -> Ref<SubmitEvent> {
        let event = Event::new::<SubmitEvent>(event_name, event_init);
        allocate(vm, |_| SubmitEvent { event, submitter })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: SubmitEventInit,
    ) -> WebIdlResult<Ref<SubmitEvent>> {
        let submitter = event_init_dict.submitter.map(CppInterface::cell);
        Ok(Self::create(cx.vm(), &r#type, &event_init_dict.parent, submitter))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-submitevent-submitter
    pub(crate) fn submitter(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.submitter.as_ref().map(|submitter| wrap_cpp_cell(cx, submitter)))
    }
}

/// See [`libweb_rust::dom::dispatch::EventHooks`].
pub(crate) fn create_submit_event(submitter: Option<&NodeCell>) -> EventRef {
    let event_init = EventInit {
        bubbles: true,
        cancelable: true,
        composed: false,
    };
    let event = SubmitEvent::create(
        Vm::of_this_thread(),
        &ak::fly_string!("submit").into(),
        &event_init,
        submitter.map(CppCell::of_node),
    );
    AnyEvent::from(event).event_ref()
}
