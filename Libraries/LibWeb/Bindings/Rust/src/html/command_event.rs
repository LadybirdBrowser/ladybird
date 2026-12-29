/*
 * Copyright (c) 2025, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CommandEvent, https://html.spec.whatwg.org/multipage/interaction.html#commandevent

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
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

/// The dictionary CommandEventInit of HTML/CommandEvent.idl.
pub(crate) struct CommandEventInit {
    pub(crate) parent: EventInit,
    pub(crate) source: Option<CppInterface>,
    pub(crate) command: Utf16String,
}

// https://html.spec.whatwg.org/multipage/interaction.html#commandevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct CommandEvent {
    event: Event,
    source: Option<CppCell>,
    command: Utf16String,
}

inherits_event!(CommandEvent, Event, event);

impl Wrappable for CommandEvent {}

impl CommandEvent {
    fn create(
        vm: &Vm,
        event_name: &Utf16String,
        event_init: &EventInit,
        source: Option<CppCell>,
        command: Utf16String,
    ) -> Ref<CommandEvent> {
        let event = Event::new::<CommandEvent>(event_name, event_init);
        allocate(vm, |_| CommandEvent { event, source, command })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: CommandEventInit,
    ) -> WebIdlResult<Ref<CommandEvent>> {
        let source = event_init_dict.source.map(CppInterface::cell);
        Ok(Self::create(
            cx.vm(),
            &r#type,
            &event_init_dict.parent,
            source,
            event_init_dict.command,
        ))
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#dom-commandevent-source
    pub(crate) fn source(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        // The source getter steps are to return the result of retargeting source against this's currentTarget.
        Ok(self.source.as_ref().map(|source| {
            let source = self.event.retarget_against_current_target(source);
            wrap_cpp_cell(cx, &source)
        }))
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#dom-commandevent-command
    pub(crate) fn command(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.command.clone())
    }
}

/// See [`libweb_rust::dom::dispatch::EventHooks`].
pub(crate) fn create_command_event(source: &NodeCell, command: Utf16String) -> EventRef {
    let event_init = EventInit {
        cancelable: true,
        ..EventInit::default()
    };
    let event = CommandEvent::create(
        Vm::of_this_thread(),
        &ak::fly_string!("command").into(),
        &event_init,
        Some(CppCell::of_node(source)),
        command,
    );
    AnyEvent::from(event).event_ref()
}
