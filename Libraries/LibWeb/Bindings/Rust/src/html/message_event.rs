/*
 * Copyright (c) 2021, Dex♪ <dexes.ttp@gmail.com>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MessageEvent, https://html.spec.whatwg.org/multipage/comms.html#messageevent

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, MarkedVec, Must, Object, Trace, Value, Vm};
use libsnapshot_rust::{Loader, Refusal, Snapshot, StandsFor, Writer};
use liburl_rust::origin::Origin;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{CppInterface, UsvString, frozen_array_to_js, rooted_sequence_to_js};
use crate::bindings::interface::{Ref, Wrappable, allocate, wrap};
use crate::bindings::setlike::WorldEntries;
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};
use crate::html::message_port::MessagePort;
use crate::service_worker::service_worker::ServiceWorker;
use crate::snapshot::fields::SavedWindowProxy;

/// The union MessageEventSource of HTML/MessageEvent.idl, whose members the bindings convert.
#[derive(Clone, Copy, Snapshot, Trace)]
pub(crate) enum MessageEventSource {
    WindowProxy(#[snapshot(with = SavedWindowProxy)] CppInterface),
    MessagePort(Ref<MessagePort>),
    ServiceWorker(Ref<ServiceWorker>),
}

/// The dictionary MessageEventInit of HTML/MessageEvent.idl, whose members the bindings convert.
pub(crate) struct MessageEventInit<'vm> {
    pub(crate) parent: EventInit,
    pub(crate) data: StoredValue,
    pub(crate) origin: UsvString,
    pub(crate) last_event_id: Utf16String,
    pub(crate) source: Option<MessageEventSource>,
    pub(crate) ports: MarkedVec<'vm, Ref<MessagePort>>,
}

impl<'vm> MessageEventInit<'vm> {
    /// The dictionary with the default value of each member.
    pub(crate) fn new(vm: &'vm Vm) -> Self {
        Self {
            parent: EventInit::default(),
            data: StoredValue::NULL,
            origin: UsvString::from_utf8(""),
            last_event_id: Utf16String::from_utf8(""),
            source: None,
            ports: MarkedVec::new(vm),
        }
    }
}

// https://html.spec.whatwg.org/multipage/comms.html#concept-messageevent-origin
// Each MessageEvent has an origin (an origin, a string, or null), initially null.
#[derive(Snapshot)]
enum MessageEventOrigin {
    Origin(#[snapshot(with = SerializedOrigin)] Origin),
    String(UsvString),
    Null,
}

/// An origin that is a tuple.
#[derive(Snapshot)]
struct SerializedOrigin(#[snapshot("serialization")] String);

impl StandsFor<Origin> for SerializedOrigin {
    fn of(origin: &Origin, writer: &mut Writer<'_>) -> Self {
        if !matches!(origin, Origin::Tuple { domain: None, .. }) {
            writer.refuse("a message from an opaque origin, or from one with a domain");
        }
        Self(origin.serialize())
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<Origin, Refusal> {
        let url = liburl_rust::basic_parse(&self.0, liburl_rust::BasicParseOptions::new());
        let origin = url
            .map(|url| url.origin())
            .filter(|origin| origin.serialize() == self.0);
        origin.ok_or_else(|| Refusal::damaged("an origin is none"))
    }
}

#[derive(Snapshot, Trace)]
struct MessageEventState {
    #[snapshot("data")]
    data: StoredValue,
    #[gc(untraced)]
    #[snapshot("origin")]
    origin: MessageEventOrigin,
    #[gc(untraced)]
    #[snapshot("lastEventId")]
    last_event_id: Utf16String,
    #[snapshot("source")]
    source: Option<MessageEventSource>,
    #[snapshot("ports")]
    ports: Vec<Ref<MessagePort>>,
}

// https://html.spec.whatwg.org/multipage/comms.html#messageevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct MessageEvent {
    #[snapshot("Event")]
    event: Event,
    #[snapshot("MessageEvent")]
    state: GcRefCell<MessageEventState>,
    #[snapshot(refused = "the array that the ports attribute of a MessageEvent has returned")]
    ports_arrays: WorldEntries<Object>,
}

inherits_event!(MessageEvent, Event, event);

impl Wrappable for MessageEvent {}

impl MessageEvent {
    /// A new MessageEvent whose origin is the given origin or the origin member of the dictionary otherwise.
    pub(crate) fn create(
        vm: &Vm,
        event_name: &Utf16String,
        event_init: MessageEventInit<'_>,
        origin: Option<Origin>,
    ) -> Ref<MessageEvent> {
        let origin = match origin {
            Some(origin) => MessageEventOrigin::Origin(origin),
            None => MessageEventOrigin::String(event_init.origin),
        };
        Self::create_with_origin(
            vm,
            event_name,
            event_init.parent,
            event_init.data,
            origin,
            event_init.last_event_id,
            event_init.source,
            &event_init.ports,
        )
    }

    /// A new MessageEvent whose type is the empty string, for createEvent().
    pub(crate) fn create_for_create_event(vm: &Vm) -> Ref<MessageEvent> {
        let event_init = MessageEventInit::new(vm);
        Self::create_with_origin(
            vm,
            &Utf16String::from_utf8(""),
            event_init.parent,
            event_init.data,
            MessageEventOrigin::Null,
            event_init.last_event_id,
            event_init.source,
            &event_init.ports,
        )
    }

    #[allow(clippy::too_many_arguments, reason = "the event has these attributes")]
    fn create_with_origin(
        vm: &Vm,
        event_name: &Utf16String,
        event_init: EventInit,
        data: StoredValue,
        origin: MessageEventOrigin,
        last_event_id: Utf16String,
        source: Option<MessageEventSource>,
        ports: &MarkedVec<'_, Ref<MessagePort>>,
    ) -> Ref<MessageEvent> {
        let event = Event::new::<MessageEvent>(event_name, &event_init);
        allocate(vm, |_| MessageEvent {
            event,
            state: GcRefCell::new(MessageEventState {
                data,
                origin,
                last_event_id,
                source,
                ports: ports.to_vec(),
            }),
            ports_arrays: WorldEntries::default(),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: MessageEventInit<'_>,
    ) -> WebIdlResult<Ref<MessageEvent>> {
        Ok(Self::create(cx.vm(), &r#type, event_init_dict, None))
    }

    /// The data attribute as it was stored, for the implementation.
    pub(crate) fn data_value(&self) -> Value {
        self.state.borrow().data.raw()
    }

    pub(crate) fn data<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        let data = self.state.borrow().data;
        Ok(data.load(cx))
    }

    // https://html.spec.whatwg.org/multipage/comms.html#dom-messageevent-origin
    pub(crate) fn origin(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(match &self.state.borrow().origin {
            // 1. If this's origin is an origin, then return the serialization of this's origin.
            MessageEventOrigin::Origin(origin) => UsvString::from_utf8(&origin.serialize()),
            // 2. If this's origin is null, then return the empty string.
            MessageEventOrigin::Null => UsvString::from_utf8(""),
            // 3. Return this's origin.
            MessageEventOrigin::String(origin) => origin.clone(),
        })
    }

    pub(crate) fn last_event_id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.borrow().last_event_id.clone())
    }

    pub(crate) fn source(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<MessageEventSource>> {
        Ok(self.state.borrow().source)
    }

    pub(crate) fn ports<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        let ports = self.ports_arrays.get_or_create(cx, || {
            let ports = MarkedVec::new(cx.vm());
            for port in &self.state.borrow().ports {
                ports.push(*port);
            }
            let array = rooted_sequence_to_js(cx, ports, |port| Ok(Value::from_object(wrap(cx, *port))));
            frozen_array_to_js(cx, array).must().as_object()
        });
        // NB: The array is of the realm of the call, as each world has its own, so loading it returns it as it is.
        Ok(StoredValue::from(Value::from_object(ports)).load(cx))
    }

    // https://html.spec.whatwg.org/multipage/comms.html#dom-messageevent-initmessageevent
    #[allow(clippy::too_many_arguments, reason = "the operation has these arguments")]
    pub(crate) fn init_message_event<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        r#type: Utf16String,
        bubbles: bool,
        cancelable: bool,
        data: world::Value<'w>,
        origin: UsvString,
        last_event_id: Utf16String,
        source: Option<MessageEventSource>,
        ports: MarkedVec<'_, Ref<MessagePort>>,
    ) -> WebIdlResult<()> {
        // The initMessageEvent(type, bubbles, cancelable, data, origin, lastEventId, source, ports) method must
        // initialize the event in a manner analogous to the similarly-named initEvent() method.

        // https://dom.spec.whatwg.org/#dom-event-initevent
        // 1. If this’s dispatch flag is set, then return.
        if self.event.core().dispatch() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event.initialize(&r#type, bubbles, cancelable);

        *self.state.borrow_mut(cx.vm()) = MessageEventState {
            data: StoredValue::store(data),
            origin: MessageEventOrigin::String(origin),
            last_event_id,
            source,
            ports: ports.to_vec(),
        };

        self.ports_arrays.clear();
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/comms.html#the-messageevent-interface:extract-an-origin
    pub(crate) fn extract_an_origin(&self) -> Option<Origin> {
        // Objects implementing the MessageEvent interface's extract an origin steps are to return this's origin if it
        // is an origin; otherwise null.
        match &self.state.borrow().origin {
            MessageEventOrigin::Origin(origin) => Some(origin.clone()),
            MessageEventOrigin::String(_) | MessageEventOrigin::Null => None,
        }
    }
}
