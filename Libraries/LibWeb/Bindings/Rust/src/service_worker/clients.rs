/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Clients, https://w3c.github.io/ServiceWorker/#clients-interface

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{
    Array, EmbedderCell, EmbedderClass, EmbedderValue, Gc, IntegrityLevel, MarkedVec, Must, Object, Realm, Trace,
    Value, Vm,
};

use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{Ref, Wrappable, allocate, with_temporary_execution_context_and_callbacks, wrap};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::service_worker::client::{AnyClient, Client, ServiceWorkerClientSnapshot};
use crate::service_worker::service_worker_container::{
    ServiceWorkerRequestKind, add_pending_request, take_pending_request,
};
use crate::service_worker::window_client::WindowClient;

unsafe extern "C" {
    /// Asks the Hub for the service worker client with the id, or for the clients of the type.
    fn web_service_worker_request_clients(
        settings_object: *mut c_void,
        request_id: u64,
        client_id: ak::Span<'_, u8>,
        is_get: bool,
        include_uncontrolled: bool,
        client_type: u8,
    );

    /// Asks the Hub to claim the service worker clients for the service worker of the realm's global object,
    /// unless the service worker is not an active worker, which this returns false for.
    fn web_service_worker_claim(settings_object: *mut c_void, request_id: u64) -> bool;
}

// https://w3c.github.io/ServiceWorker/#enumdef-clienttype
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum ClientType {
    Window,
    Worker,
    Sharedworker,
    All,
}

impl ClientType {
    pub(crate) fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Window),
            1 => Some(Self::Worker),
            2 => Some(Self::Sharedworker),
            3 => Some(Self::All),
            _ => None,
        }
    }
}

/// The dictionary ClientQueryOptions of ServiceWorker/Clients.idl, whose members the bindings convert.
pub(crate) struct ClientQueryOptions {
    pub(crate) include_uncontrolled: bool,
    pub(crate) r#type: ClientType,
}

// https://w3c.github.io/ServiceWorker/#clients-interface
#[derive(Trace)]
pub(crate) struct Clients {
    realm: Gc<Realm>,
}

impl Wrappable for Clients {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }
}

impl Clients {
    pub(crate) fn create(vm: &Vm, realm: Gc<Realm>) -> Ref<Self> {
        allocate(vm, |_| Self { realm })
    }

    fn request(
        &self,
        vm: &Vm,
        kind: ServiceWorkerRequestKind,
        client_id: &str,
        options: ClientQueryOptions,
    ) -> StoredPromise {
        let promise = StoredPromise::create(vm, self.realm);
        let request_id = add_pending_request(vm, promise, kind);
        // SAFETY: The realm is live, and the id is lent for the call.
        unsafe {
            web_service_worker_request_clients(
                settings_object_of_realm(Vm::of_this_thread(), self.realm).as_ptr(),
                request_id,
                ak::Span::new(client_id.as_bytes()),
                kind == ServiceWorkerRequestKind::ClientsGet,
                options.include_uncontrolled,
                options.r#type as u8,
            );
        }
        promise
    }

    // https://w3c.github.io/ServiceWorker/#clients-get
    pub(crate) fn get<'w>(&self, cx: &mut BrandedCallContext<'w>, id: Utf16String) -> WebIdlResult<world::Promise<'w>> {
        // 1. Let promise be a new promise.
        // 2. Run these substeps in parallel:
        //    1. For each service worker client client where the result of running obtain a storage key given client
        //       equals the associated service worker's containing service worker registration's storage key:
        //       1. If client's id is not id, continue.
        //       2. Wait for either client's execution ready flag to be set or for client's discarded flag to be set.
        //       3. If client's execution ready flag is set, queue a task on promise's relevant settings object's
        //          responsible event loop, using the DOM manipulation task source, to run the following steps:
        //          1. Invoke Resolve Get Client Promise with client and promise.
        //          2. Abort these steps.
        //    2. Queue a task on promise's relevant settings object's responsible event loop, using the DOM
        //       manipulation task source, to resolve promise with undefined.
        // NB: The Hub runs the substeps, and service_worker_clients_matched() resolves the promise.
        let id = String::from_utf16_lossy(&id.to_utf16());
        let options = ClientQueryOptions {
            include_uncontrolled: true,
            r#type: ClientType::All,
        };

        // 3. Return promise.
        Ok(self
            .request(cx.vm(), ServiceWorkerRequestKind::ClientsGet, &id, options)
            .load(cx))
    }

    // https://w3c.github.io/ServiceWorker/#clients-matchall
    pub(crate) fn match_all<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        options: ClientQueryOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        // 1. Let promise be a new promise.
        // 2. Run the following steps in parallel:
        // NB: The Hub finds the clients that match, which service_worker_clients_matched() resolves the promise
        //     with.

        // 3. Return promise.
        Ok(self
            .request(cx.vm(), ServiceWorkerRequestKind::ClientsMatchAll, "", options)
            .load(cx))
    }

    // https://w3c.github.io/ServiceWorker/#clients-claim
    pub(crate) fn claim<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        let vm = cx.vm();

        // 2. Let promise be a new promise.
        let promise = StoredPromise::create(vm, self.realm);
        let request_id = add_pending_request(vm, promise, ServiceWorkerRequestKind::ClientsClaim);

        // 1. If the service worker is not an active worker, return a promise rejected with an "InvalidStateError"
        //    DOMException.
        // 3. Run the following substeps in parallel:
        // NB: The Hub runs the substeps, and service_worker_claim_finished() resolves the promise.
        // SAFETY: The realm is live.
        let is_active_worker = unsafe {
            web_service_worker_claim(
                settings_object_of_realm(Vm::of_this_thread(), self.realm).as_ptr(),
                request_id,
            )
        };
        if !is_active_worker {
            take_pending_request(vm, request_id, ServiceWorkerRequestKind::ClientsClaim);
            return Ok(StoredPromise::create_rejected_with_exception(
                vm,
                self.realm,
                Exception::Dom(
                    "InvalidStateError",
                    Utf16String::from_utf8("The service worker is not an active worker"),
                ),
            )
            .load(cx));
        }

        // 4. Return promise.
        Ok(promise.load(cx))
    }
}

#[derive(Trace)]
struct ClaimAnswer {
    promise: StoredPromise,
    #[gc(untraced)]
    succeeded: bool,
}

static CLAIM_ANSWER_CLASS: EmbedderClass<ClaimAnswer> = EmbedderClass::new("ServiceWorkerClaimAnswer");

impl EmbedderValue for ClaimAnswer {
    const CLASS: &'static EmbedderClass<Self> = &CLAIM_ANSWER_CLASS;
}

pub(crate) fn service_worker_claim_finished(vm: &Vm, request_id: u64, succeeded: bool) {
    let Some((request, _root)) = take_pending_request(vm, request_id, ServiceWorkerRequestKind::ClientsClaim) else {
        return;
    };
    let answer = CLAIM_ANSWER_CLASS.allocate(vm, |_| ClaimAnswer {
        promise: request.promise,
        succeeded,
    });

    // https://w3c.github.io/ServiceWorker/#clients-claim
    // 3.2. Queue a task on promise's relevant settings object's responsible event loop using the DOM manipulation task
    //      source to resolve promise with undefined.
    // AD-HOC: The Hub rejects a claim of a worker that stopped being an active worker before it ran the
    //         substeps.
    queue_a_global_task(
        vm,
        answer.promise.realm().global_object(),
        TaskSource::DOMManipulation,
        answer,
        |vm, answer: Gc<EmbedderCell<ClaimAnswer>>| {
            let realm = answer.promise.realm();
            with_temporary_execution_context_and_callbacks(realm, || {
                if answer.succeeded {
                    answer.promise.resolve(vm, world::Value::UNDEFINED);
                } else {
                    answer.promise.reject_with_exception(
                        vm,
                        Exception::Dom(
                            "InvalidStateError",
                            Utf16String::from_utf8("The service worker is not an active worker"),
                        ),
                    );
                }
            });
        },
    );
}

#[derive(Trace)]
struct MatchedClients {
    promise: StoredPromise,
    #[gc(untraced)]
    is_get: bool,
    #[gc(untraced)]
    clients: Vec<ServiceWorkerClientSnapshot>,
}

static MATCHED_CLIENTS_CLASS: EmbedderClass<MatchedClients> = EmbedderClass::new("ServiceWorkerMatchedClients");

impl EmbedderValue for MatchedClients {
    const CLASS: &'static EmbedderClass<Self> = &MATCHED_CLIENTS_CLASS;
}

fn create_client_object(vm: &Vm, realm: Gc<Realm>, client: &ServiceWorkerClientSnapshot) -> AnyClient {
    if client.r#type == ClientType::Window {
        AnyClient::WindowClient(WindowClient::create(vm, realm, client))
    } else {
        AnyClient::Client(Client::create(vm, realm, client))
    }
}

fn wrap_client(cx: &CallContext, client: AnyClient) -> Gc<Object> {
    match client {
        AnyClient::Client(client) => wrap(cx, client),
        AnyClient::WindowClient(window_client) => wrap(cx, window_client),
    }
}

pub(crate) fn service_worker_clients_matched(vm: &Vm, request_id: u64, clients: Vec<ServiceWorkerClientSnapshot>) {
    let (request, is_get) = match take_pending_request(vm, request_id, ServiceWorkerRequestKind::ClientsGet) {
        Some((request, _)) => (request, true),
        None => match take_pending_request(vm, request_id, ServiceWorkerRequestKind::ClientsMatchAll) {
            Some((request, _)) => (request, false),
            None => return,
        },
    };
    let promise = request.promise;
    let matched = MATCHED_CLIENTS_CLASS.allocate(vm, |_| MatchedClients {
        promise,
        is_get,
        clients,
    });

    queue_a_global_task(
        vm,
        promise.realm().global_object(),
        TaskSource::DOMManipulation,
        matched,
        |vm, matched: Gc<EmbedderCell<MatchedClients>>| {
            let realm = matched.promise.realm();
            with_temporary_execution_context_and_callbacks(realm, || {
                with_call_context(vm, realm, |cx| {
                    if matched.is_get {
                        // https://w3c.github.io/ServiceWorker/#clients-get
                        let Some(client) = matched.clients.first() else {
                            // 2.2. Queue a task on promise's relevant settings object's responsible event loop, using the
                            //      DOM manipulation task source, to resolve promise with undefined.
                            matched.promise.resolve(vm, world::Value::UNDEFINED);
                            return;
                        };
                        let client_object = create_client_object(vm, realm, client);
                        matched
                            .promise
                            .resolve(vm, Value::from_object(wrap_client(cx, client_object)));
                        return;
                    }

                    // https://w3c.github.io/ServiceWorker/#clients-matchall
                    // 2.6.1. Let clientObjects be a new list.
                    // 2.6.2. For each windowData in matchedWindowData:
                    //        1. Let windowClient be the result of running Create Window Client algorithm with
                    //           windowData["client"], windowData["frameType"], windowData["visibilityState"],
                    //           windowData["focusState"], and windowData["ancestorOriginsList"] as the arguments.
                    //        2. Append windowClient to clientObjects.
                    // 2.6.3. For each client in matchedClients:
                    //        1. Let clientObject be the result of running Create Client algorithm with client as the
                    //           argument.
                    //        2. Append clientObject to clientObjects.
                    // 2.6.4. Sort clientObjects such that:
                    // NB: The Hub sorts the clients.
                    let client_objects = MarkedVec::new(vm);
                    for client in &matched.clients {
                        let client_object = create_client_object(vm, realm, client);
                        client_objects.push(Value::from_object(wrap_client(cx, client_object)));
                    }

                    // 2.6.5. Resolve promise with a new frozen array of clientObjects in promise's relevant Realm.
                    let array = Array::create_from_list(vm, realm, &client_objects);
                    array.set_integrity_level(vm, IntegrityLevel::Frozen).must();
                    matched
                        .promise
                        .resolve(vm, Value::from_object(array.upcast::<Object>()));
                });
            });
        },
    );
}
