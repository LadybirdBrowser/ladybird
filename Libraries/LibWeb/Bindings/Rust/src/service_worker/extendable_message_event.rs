/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ExtendableMessageEvent, https://w3c.github.io/ServiceWorker/#extendablemessageevent-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, MarkedVec, Must, Object, Realm, Trace, Value, Vm};
use liburl_rust::origin::Origin;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{UsvString, frozen_array_to_js, rooted_sequence_to_js};
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, wrap};
use crate::bindings::setlike::WorldEntries;
use crate::bindings::world::{self, BrandedCallContext, StoredValue, ToWorldValue};
use crate::html::message_port::MessagePort;
use crate::service_worker::client::AnyClient;
use crate::service_worker::extendable_event::{ExtendableEvent, ExtendableEventInit};
use crate::service_worker::service_worker::ServiceWorker;

/// The union (Client or ServiceWorker or MessagePort) of ServiceWorker/ExtendableMessageEvent.idl, whose members the
/// bindings convert.
#[derive(Clone, Trace)]
pub(crate) enum ClientOrServiceWorkerOrMessagePort {
    Client(AnyClient),
    ServiceWorker(Ref<ServiceWorker>),
    MessagePort(Ref<MessagePort>),
}

/// The dictionary ExtendableMessageEventInit of ServiceWorker/ExtendableMessageEvent.idl, whose members the bindings
/// convert.
pub(crate) struct ExtendableMessageEventInit<'vm> {
    pub(crate) parent: ExtendableEventInit,
    pub(crate) data: StoredValue,
    pub(crate) origin: UsvString,
    pub(crate) last_event_id: Utf16String,
    pub(crate) source: Option<ClientOrServiceWorkerOrMessagePort>,
    pub(crate) ports: MarkedVec<'vm, Ref<MessagePort>>,
}

// https://w3c.github.io/ServiceWorker/#extendablemessageevent-interface
#[derive(Trace)]
pub(crate) struct ExtendableMessageEvent {
    extendable_event: ExtendableEvent,
    data: StoredValue,

    // Each ExtendableMessageEvent has an origin (an origin, a string, or null), initially null.
    #[gc(untraced)]
    origin: ExtendableMessageEventOrigin,
    #[gc(untraced)]
    last_event_id: Utf16String,
    source: Option<ClientOrServiceWorkerOrMessagePort>,
    ports: Vec<Ref<MessagePort>>,
    ports_arrays: WorldEntries<Object>,
}

impl Wrappable for ExtendableMessageEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.extendable_event.cpp_parent()
    }
}

impl Inherits<ExtendableEvent> for ExtendableMessageEvent {
    fn parent(&self) -> &ExtendableEvent {
        &self.extendable_event
    }
}

// NB: An origin that is null is the empty string here.
pub(crate) enum ExtendableMessageEventOrigin {
    Origin(Origin),
    String(UsvString),
}

pub(crate) struct ExtendableMessageEventFields {
    pub(crate) data: StoredValue,
    pub(crate) origin: ExtendableMessageEventOrigin,
    pub(crate) last_event_id: Utf16String,
    pub(crate) source: Option<ClientOrServiceWorkerOrMessagePort>,
}

impl ExtendableMessageEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_type: &Utf16String,
        event_init: &ExtendableEventInit,
        fields: ExtendableMessageEventFields,
        ports: &MarkedVec<'_, Ref<MessagePort>>,
    ) -> Ref<Self> {
        let event = CppEvent::create_for_owner(
            realm,
            event_type,
            event_init.parent.bubbles,
            event_init.parent.cancelable,
            event_init.parent.composed,
        );
        let object = allocate(vm, |_| Self {
            extendable_event: ExtendableEvent::new(vm, event),
            data: fields.data,
            origin: fields.origin,
            last_event_id: fields.last_event_id,
            source: fields.source,
            ports: ports.to_vec(),
            ports_arrays: WorldEntries::default(),
        });
        object.extendable_event.event().set_owner(object);
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: ExtendableMessageEventInit<'_>,
    ) -> WebIdlResult<Ref<Self>> {
        Ok(Self::create(
            cx.vm(),
            cx.realm(),
            &r#type,
            &event_init_dict.parent,
            ExtendableMessageEventFields {
                data: event_init_dict.data,
                origin: ExtendableMessageEventOrigin::String(event_init_dict.origin),
                last_event_id: event_init_dict.last_event_id,
                source: event_init_dict.source,
            },
            &event_init_dict.ports,
        ))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        self.extendable_event.event()
    }

    // https://w3c.github.io/ServiceWorker/#dom-extendablemessageevent-data
    pub(crate) fn data<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // The data attribute must return the value it was initialized to.
        Ok(self.data.load(cx))
    }

    // https://w3c.github.io/ServiceWorker/#dom-extendablemessageevent-origin
    pub(crate) fn origin(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(match &self.origin {
            // 1. If this's origin is an origin, then return the serialization of this's origin.
            ExtendableMessageEventOrigin::Origin(origin) => UsvString::from_utf8(&origin.serialize()),
            // 2. If this's origin is null, then return the empty string.
            // 3. Return this's origin.
            ExtendableMessageEventOrigin::String(origin) => origin.clone(),
        })
    }

    // https://w3c.github.io/ServiceWorker/#extendablemessage-event-lasteventid
    pub(crate) fn extract_an_origin(&self) -> Option<Origin> {
        // Objects implementing the ExtendableMessageEvent interface's extract an origin steps are to return this's
        // origin if it is an origin; otherwise null.
        match &self.origin {
            ExtendableMessageEventOrigin::Origin(origin) => Some(origin.clone()),
            ExtendableMessageEventOrigin::String(_) => None,
        }
    }

    // https://w3c.github.io/ServiceWorker/#dom-extendablemessageevent-lasteventid
    pub(crate) fn last_event_id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The lastEventId attribute must return the value it was initialized to.
        Ok(self.last_event_id.clone())
    }

    // https://w3c.github.io/ServiceWorker/#dom-extendablemessageevent-source
    pub(crate) fn source(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Option<ClientOrServiceWorkerOrMessagePort>> {
        // The source attribute must return the value it was initialized to.
        Ok(self.source.clone())
    }

    // https://w3c.github.io/ServiceWorker/#dom-extendablemessageevent-ports
    pub(crate) fn ports<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // The ports attribute must return the value it was initialized to.
        let ports = self.ports_arrays.get_or_create(cx, || {
            let ports = MarkedVec::with_capacity(cx.vm(), self.ports.len());
            for port in &self.ports {
                ports.push(*port);
            }
            let array = rooted_sequence_to_js(cx, ports, |port| Ok(Value::from_object(wrap(cx, *port))));
            frozen_array_to_js(cx, array).must().as_object()
        });
        Ok(Value::from_object(ports).to_world_value(cx))
    }
}
