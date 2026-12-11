/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The message events that a service worker's process dispatches for ServiceWorker.postMessage(), and the service
//! worker's set of extended events, https://w3c.github.io/ServiceWorker/#dfn-set-of-extended-events

use core::cell::{Cell, RefCell};
use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{CellRoot, EmbedderCell, Gc, MarkedVec, Realm, Vm, is_host_instance_of};
use liburl_rust::FfiOrigin;
use liburl_rust::origin::Origin;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::settings_object_argument;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Inherits, Interface, implementation_of, with_temporary_execution_context};
use crate::bindings::world::StoredValue;
use crate::bindings::world::with_call_context;
use crate::dom::event::EventInit;
use crate::html::message_port::MessagePort;
use crate::html::structured_serialize::cpp::OwnedSerializedTransferRecord;
use crate::html::structured_serialize::structured_deserialize_with_transfer;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::service_worker::client::{AnyClient, Client, ServiceWorkerClientSnapshot};
use crate::service_worker::clients::ClientType;
use crate::service_worker::exports::{FfiServiceWorkerClientSnapshot, FfiServiceWorkerDescriptor};
use crate::service_worker::extendable_event::{
    ExtendableEventInit, ExtendableEventLifetime, ExtendableEventLifetimeRef,
};
use crate::service_worker::extendable_message_event::{
    ClientOrServiceWorkerOrMessagePort, ExtendableMessageEvent, ExtendableMessageEventFields,
    ExtendableMessageEventOrigin,
};
use crate::service_worker::fetch_event::time_out_fetch_event;
use crate::service_worker::service_worker::get_the_service_worker_object;
use crate::service_worker::window_client::WindowClient;
use crate::service_worker::{ServiceWorkerDescriptor, exports};

/// Called with the context and whether the worker has pending events, whenever the set of extended events becomes
/// empty or stops being empty.
pub(crate) type OnPendingEventsChanged = unsafe extern "C" fn(*mut c_void, bool);

pub(crate) type OnExtendedEventEnded = unsafe extern "C" fn(*mut c_void);

type OnExtendedEventLeftSet = unsafe extern "C" fn(*mut c_void, u64);

struct ExtendedEvent {
    id: u64,
    lifetime: CellRoot<EmbedderCell<ExtendableEventLifetime>>,
    on_ended: Option<(*mut c_void, OnExtendedEventEnded)>,
}

// https://w3c.github.io/ServiceWorker/#dfn-set-of-extended-events
struct SetOfExtendedEvents {
    // A service worker has an associated set of extended events (a set) whose item is an ExtendableEvent. It is
    // initially a new set.
    items: RefCell<Vec<ExtendedEvent>>,
    next_id: Cell<u64>,
    on_pending_events_changed: Cell<Option<(*mut c_void, OnPendingEventsChanged)>>,
    on_extended_event_left_set: Cell<Option<(*mut c_void, OnExtendedEventLeftSet)>>,
}

thread_local! {
    static SET_OF_EXTENDED_EVENTS: SetOfExtendedEvents = const {
        SetOfExtendedEvents {
            items: RefCell::new(Vec::new()),
            next_id: Cell::new(0),
            on_pending_events_changed: Cell::new(None),
            on_extended_event_left_set: Cell::new(None),
        }
    };
}

pub(crate) fn forget_extended_events_of_agent() {
    SET_OF_EXTENDED_EVENTS.with(|set| {
        set.on_pending_events_changed.set(None);
        set.on_extended_event_left_set.set(None);
        set.items.borrow_mut().clear();
    });
}

pub(crate) fn set_on_pending_events_changed(ctx: *mut c_void, on_pending_events_changed: OnPendingEventsChanged) {
    SET_OF_EXTENDED_EVENTS.with(|set| {
        set.on_pending_events_changed
            .set(Some((ctx, on_pending_events_changed)));
    });
}

fn report_pending_events(has_pending_events: bool) {
    let Some((ctx, on_pending_events_changed)) = SET_OF_EXTENDED_EVENTS.with(|set| set.on_pending_events_changed.get())
    else {
        return;
    };
    // SAFETY: The context and the function are what C++ passed with the event, which it keeps for as long as the
    //         process runs the worker.
    unsafe { on_pending_events_changed(ctx, has_pending_events) };
}

fn extended_event_is_not_active(_: &Vm, lifetime: ExtendableEventLifetimeRef) {
    let (became_empty, ended, ids, on_extended_event_left_set) = SET_OF_EXTENDED_EVENTS.with(|set| {
        let mut items = set.items.borrow_mut();
        let had_items = !items.is_empty();
        let ended: Vec<_> = items
            .iter()
            .filter(|item| item.lifetime.cell() == lifetime)
            .filter_map(|item| item.on_ended)
            .collect();
        let ids: Vec<_> = items
            .iter()
            .filter(|item| item.lifetime.cell() == lifetime)
            .map(|item| item.id)
            .collect();
        items.retain(|item| item.lifetime.cell() != lifetime);
        (
            had_items && items.is_empty(),
            ended,
            ids,
            set.on_extended_event_left_set.get(),
        )
    });
    for (ctx, on_ended) in ended {
        // SAFETY: The context and the function are what C++ passed with the event, which it keeps until the event has
        //         ended or the agent goes away.
        unsafe { on_ended(ctx) };
    }
    if let Some((ctx, on_extended_event_left_set)) = on_extended_event_left_set {
        for id in ids {
            // SAFETY: The context and the function are what C++ set, which it keeps for as long as the process runs
            //         the worker.
            unsafe { on_extended_event_left_set(ctx, id) };
        }
    }
    if became_empty {
        report_pending_events(false);
    }
}

/// Returns the id of the event if the event is in the set afterwards.
pub(crate) fn update_service_worker_extended_events_set(vm: &Vm, lifetime: ExtendableEventLifetimeRef) -> Option<u64> {
    update_service_worker_extended_events_set_with_end_steps(vm, lifetime, None)
}

// https://w3c.github.io/ServiceWorker/#update-service-worker-extended-events-set-algorithm
pub(crate) fn update_service_worker_extended_events_set_with_end_steps(
    vm: &Vm,
    lifetime: ExtendableEventLifetimeRef,
    on_ended: Option<(*mut c_void, OnExtendedEventEnded)>,
) -> Option<u64> {
    // 1. Assert: event's dispatch flag is unset.
    assert!(!lifetime.dispatch_flag());

    // 2. For each item of worker's set of extended events:
    //    1. If item is not active, remove item from worker's set of extended events.
    // NB: An item is removed as soon as it is no longer active.

    // 3. If event is active, append event to worker's set of extended events.
    if !lifetime.is_active() {
        if let Some((ctx, on_ended)) = on_ended {
            // SAFETY: The context and the function are what C++ passed with the event.
            unsafe { on_ended(ctx) };
        }
        return None;
    }
    let (id, became_non_empty) = SET_OF_EXTENDED_EVENTS.with(|set| {
        let id = set.next_id.get() + 1;
        set.next_id.set(id);
        let mut items = set.items.borrow_mut();
        let became_non_empty = items.is_empty();
        items.push(ExtendedEvent {
            id,
            lifetime: CellRoot::new(lifetime),
            on_ended,
        });
        (id, became_non_empty)
    });
    if became_non_empty {
        report_pending_events(true);
    }
    ExtendableEventLifetime::wait_until_not_active(lifetime, vm, extended_event_is_not_active);
    Some(id)
}

enum MessageSource {
    Client(ServiceWorkerClientSnapshot),
    ServiceWorker(ServiceWorkerDescriptor),
}

// https://w3c.github.io/ServiceWorker/#service-worker-postmessage-options
fn dispatch_message_event(
    vm: &Vm,
    realm: Gc<Realm>,
    destination: CppEventTarget,
    message_source: MessageSource,
    origin: Origin,
    serialize_with_transfer_result: OwnedSerializedTransferRecord,
) -> Option<u64> {
    // 6.2.1. Let source be determined by switching on the type of incumbentGlobal:
    //        ServiceWorkerGlobalScope
    //            The result of getting the service worker object that represents incumbentGlobal's service worker in
    //            the relevant settings object of serviceWorker's global object.
    //        Window
    //            a new WindowClient object that represents incumbentGlobal's relevant settings object.
    //        Otherwise
    //            a new Client object that represents incumbentGlobal's associated worker
    let source = match &message_source {
        MessageSource::ServiceWorker(service_worker) => {
            ClientOrServiceWorkerOrMessagePort::ServiceWorker(get_the_service_worker_object(vm, realm, service_worker))
        }
        MessageSource::Client(client) if client.r#type == ClientType::Window => {
            ClientOrServiceWorkerOrMessagePort::Client(AnyClient::WindowClient(WindowClient::create(vm, realm, client)))
        }
        MessageSource::Client(client) => {
            ClientOrServiceWorkerOrMessagePort::Client(AnyClient::Client(Client::create(vm, realm, client)))
        }
    };

    // 6.2.2. Let origin be incumbentSettings's origin.
    // 6.2.3. Let destination be the ServiceWorkerGlobalScope object associated with serviceWorker.
    let event_init = ExtendableEventInit {
        parent: EventInit {
            bubbles: false,
            cancelable: false,
            composed: false,
        },
    };

    // 6.2.4. Let deserializeRecord be StructuredDeserializeWithTransfer(serializeWithTransferResult, destination's
    //        Realm). If this throws an exception, let e be the result of creating an event named messageerror, using
    //        ExtendableMessageEvent, with its origin initialized to origin and the source attribute initialized to
    //        source.
    with_call_context(vm, realm, |cx| {
        // NB: The execution context must not stay on the stack while the event is dispatched, so that a microtask
        //     checkpoint can be performed after each listener.
        let serialize_with_transfer_result = TransferRecord::from_cpp(vm, serialize_with_transfer_result.record());
        let deserialize_record = with_temporary_execution_context(realm, || {
            structured_deserialize_with_transfer(cx, serialize_with_transfer_result)
        });
        TransferRecord::discard(serialize_with_transfer_result);
        let event = match deserialize_record {
            Err(_) => ExtendableMessageEvent::create(
                vm,
                realm,
                &Utf16String::from_ascii(b"messageerror"),
                &event_init,
                ExtendableMessageEventFields {
                    data: StoredValue::NULL,
                    origin: ExtendableMessageEventOrigin::Origin(origin),
                    last_event_id: Utf16String::from_ascii(b""),
                    source: Some(source),
                },
                &MarkedVec::new(vm),
            ),
            // 6.2.5. Else:
            Ok(deserialize_record) => {
                // 1. Let messageClone be deserializeRecord.[[Deserialized]].
                // 2. Let newPorts be a new frozen array consisting of all MessagePort objects in
                //    deserializeRecord.[[TransferredValues]], if any, maintaining their relative order.
                let new_ports = MarkedVec::new(vm);
                for value in deserialize_record.transferred_values.values().iter() {
                    if is_host_instance_of(value, MessagePort::wrapper_class()) {
                        new_ports.push(implementation_of::<MessagePort>(*value));
                    }
                }

                // 3. Let e be the result of creating an event named message, using ExtendableMessageEvent, with its origin
                //    initialized to origin, the source attribute initialized to source, the data attribute initialized to
                //    messageClone, and the ports attribute initialized to newPorts.
                ExtendableMessageEvent::create(
                    vm,
                    realm,
                    &Utf16String::from_ascii(b"message"),
                    &event_init,
                    ExtendableMessageEventFields {
                        data: deserialize_record.deserialized.into(),
                        origin: ExtendableMessageEventOrigin::Origin(origin),
                        last_event_id: Utf16String::from_ascii(b""),
                        source: Some(source),
                    },
                    &new_ports,
                )
            }
        };
        let cpp_event = event.parent().event().clone();
        cpp_event.set_is_trusted(true);

        // 6.2.6. Dispatch e at destination.
        destination.dispatch_event(&cpp_event);

        // 6.2.7. Invoke Update Service Worker Extended Events Set with serviceWorker and e.
        update_service_worker_extended_events_set(vm, event.parent().lifetime())
    })
}

/// Dispatches the message event of a message that the service worker received at the global object. Returns the id
/// that the event is in the set of extended events with, or 0 if the event is not in it.
///
/// # Safety
///
/// The settings object must be live, and the pointer must be the live global EventTarget of its realm. One of
/// `client` and `worker` must be lent for the call, and the other null. LibWeb hands `record` over. `on_pending_events_changed`
/// must be callable with `ctx` for as long as the process runs the worker.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn web_rust_service_worker_dispatch_message_event(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    global: *mut c_void,
    client: *const FfiServiceWorkerClientSnapshot<'_>,
    worker: *const FfiServiceWorkerDescriptor<'_>,
    origin: *const FfiOrigin,
    record: *mut c_void,
    ctx: *mut c_void,
    on_pending_events_changed: OnPendingEventsChanged,
) -> u64 {
    // SAFETY: The caller lends the origin for the call.
    let origin = unsafe { (*origin).to_origin() };
    // SAFETY: The caller passes a live settings object, its global EventTarget, a lent source and the record.
    let (vm, realm, global, source, record) = unsafe {
        let (vm, realm) = settings_object_argument(settings_object);
        let source = if client.is_null() {
            MessageSource::ServiceWorker(exports::descriptor_from_abi(&*worker).expect("C++ passes a service worker"))
        } else {
            MessageSource::Client(exports::client_snapshot_from_abi(&*client))
        };
        (
            vm,
            realm,
            CppEventTarget::from_raw(global),
            source,
            OwnedSerializedTransferRecord::from_raw(record),
        )
    };
    set_on_pending_events_changed(ctx, on_pending_events_changed);
    dispatch_message_event(vm, realm, global, source, origin, record).unwrap_or(0)
}

/// Remembers what to call with the id of each event that leaves the set of extended events.
///
/// # Safety
///
/// `on_extended_event_left_set` must be callable with `ctx` until the agent goes away.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_set_on_extended_event_left_set(
    ctx: *mut c_void,
    on_extended_event_left_set: OnExtendedEventLeftSet,
) {
    SET_OF_EXTENDED_EVENTS.with(|set| {
        set.on_extended_event_left_set
            .set(Some((ctx, on_extended_event_left_set)));
    });
}

/// Sets the timed out flag of the event in the set of extended events with the id, if it is still there.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_time_out_extended_event(id: u64) {
    let vm = Vm::of_this_thread();
    let lifetime = SET_OF_EXTENDED_EVENTS.with(|set| {
        set.items
            .borrow()
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.lifetime.cell())
    });
    if let Some(lifetime) = lifetime {
        ExtendableEventLifetime::time_out(lifetime, vm);
    }
    time_out_fetch_event(vm, id);
}
