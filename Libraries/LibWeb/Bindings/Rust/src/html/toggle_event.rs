/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ToggleEvent, https://html.spec.whatwg.org/multipage/interaction.html#toggleevent

use ak::{Utf16FlyString, Utf16String};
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

/// The dictionary ToggleEventInit of HTML/ToggleEvent.idl.
pub(crate) struct ToggleEventInit {
    pub(crate) parent: EventInit,
    pub(crate) old_state: Utf16String,
    pub(crate) new_state: Utf16String,
    pub(crate) source: Option<CppInterface>,
}

// https://html.spec.whatwg.org/multipage/interaction.html#toggleevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct ToggleEvent {
    #[snapshot("Event")]
    event: Event,
    #[snapshot("oldState")]
    old_state: Utf16String,
    #[snapshot("newState")]
    new_state: Utf16String,
    #[snapshot("source", with = Option<SavedElement>)]
    source: Option<CppCell>,
}

inherits_event!(ToggleEvent, Event, event);

impl Wrappable for ToggleEvent {}

impl ToggleEvent {
    fn create(
        vm: &Vm,
        event_name: &Utf16String,
        event_init: &EventInit,
        old_state: Utf16String,
        new_state: Utf16String,
        source: Option<CppCell>,
    ) -> Ref<ToggleEvent> {
        let event = Event::new::<ToggleEvent>(event_name, event_init);
        allocate(vm, |_| ToggleEvent {
            event,
            old_state,
            new_state,
            source,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: ToggleEventInit,
    ) -> WebIdlResult<Ref<ToggleEvent>> {
        let source = event_init_dict.source.map(CppInterface::cell);
        Ok(Self::create(
            cx.vm(),
            &r#type,
            &event_init_dict.parent,
            event_init_dict.old_state,
            event_init_dict.new_state,
            source,
        ))
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#dom-toggleevent-oldstate
    pub(crate) fn old_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.old_state.clone())
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#dom-toggleevent-newstate
    pub(crate) fn new_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.new_state.clone())
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#dom-toggleevent-source
    pub(crate) fn source(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        // The source getter steps are to return the result of retargeting source against this's currentTarget.
        Ok(self.source.as_ref().map(|source| {
            let source = self.event.retarget_against_current_target(source);
            wrap_cpp_cell(cx, &source)
        }))
    }
}

/// See [`libweb_rust::dom::dispatch::EventHooks`].
pub(crate) fn create_toggle_event(
    event_type: Utf16FlyString,
    cancelable: bool,
    old_state_is_open: bool,
    new_state_is_open: bool,
    source: Option<&NodeCell>,
) -> EventRef {
    let state = |is_open| match is_open {
        true => ak::fly_string!("open").into(),
        false => ak::fly_string!("closed").into(),
    };
    let event_init = EventInit {
        cancelable,
        ..EventInit::default()
    };
    let event = ToggleEvent::create(
        Vm::of_this_thread(),
        &event_type.into(),
        &event_init,
        state(old_state_is_open),
        state(new_state_is_open),
        source.map(CppCell::of_node),
    );
    AnyEvent::from(event).event_ref()
}
