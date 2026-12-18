/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ServiceWorkerContainer, https://w3c.github.io/ServiceWorker/#serviceworkercontainer-interface

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    Array, CellRoot, EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, IntegrityLevel, MarkedVec,
    Must, Object, Realm, Trace, Value, Vm,
};
use liburl_rust::FfiOrigin;
use liburl_rust::origin::Origin;
use liburl_rust::url::{BasicParseOptions, ExcludeFragment, Url, basic_parse};

use crate::bindings::conversions::UsvString;
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::event_target::{CppEventTarget, GetTheParent, set_event_handler_attribute};
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::{
    Interface, Ref, Wrappable, allocate, implementation_of, with_temporary_execution_context,
    with_temporary_execution_context_and_callbacks, wrap,
};
use crate::bindings::promise::{TaskSource, queue_a_global_task, queue_a_task};
use crate::bindings::realm_data::{RealmData, realm_data};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::event::Event;
use crate::dom::event::EventInterface;
use crate::domurl::url_input;
use crate::html::message_event::{MessageEvent, MessageEventInit, MessageEventSource};
use crate::html::message_port::MessagePort;
use crate::html::structured_serialize::cpp::OwnedSerializedTransferRecord;
use crate::html::structured_serialize::structured_deserialize_with_transfer;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::worker::WorkerType;
use crate::service_worker::service_worker::{ServiceWorker, ServiceWorkerState, get_the_service_worker_object};
use crate::service_worker::service_worker_registration::{
    ServiceWorkerUpdateViaCache, get_the_service_worker_registration_object,
};
use crate::service_worker::{ServiceWorkerDescriptor, ServiceWorkerRegistrationSnapshot};
use crate::trusted_types::trusted_script_url::TrustedScriptURLOrUSVString;
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string,
};

unsafe extern "C" {
    /// Calls the function with the API base URL and the origin of the realm's settings object, which it lends for the
    /// call.
    fn web_service_worker_service_worker_client(
        settings_object: *mut c_void,
        ctx: *mut c_void,
        on_client: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>, *const FfiOrigin),
    );

    /// Calls the function with the active service worker of the realm's settings object, if it has one, which it lends
    /// for the call.
    fn web_service_worker_active_service_worker(
        settings_object: *mut c_void,
        ctx: *mut c_void,
        on_service_worker: unsafe extern "C" fn(*mut c_void, u64, ak::Span<'_, u8>, u8),
    );

    /// Has the Hub schedule a job of the type, with the realm's settings object as its client, which settles as
    /// web_rust_service_worker_job_settled() says.
    fn web_service_worker_schedule_job(
        settings_object: *mut c_void,
        request_id: u64,
        job_type: u8,
        scope_url: ak::Span<'_, u8>,
        script_url: ak::Span<'_, u8>,
        worker_type: u8,
        update_via_cache: u8,
        has_registration_id: bool,
        registration_id: u64,
    );

    /// Has the Hub resolve the ready promise of the realm's settings object, which
    /// web_rust_service_worker_ready() reports.
    fn web_service_worker_request_ready(settings_object: *mut c_void, request_id: u64);

    /// Has the Hub look up the registration that matches the client URL, or every registration if the URL is
    /// empty, for the realm's settings object, which web_rust_service_worker_registration_lookup_finished() reports.
    fn web_service_worker_request_registrations(
        settings_object: *mut c_void,
        request_id: u64,
        client_url: ak::Span<'_, u8>,
    );
}

// https://w3c.github.io/ServiceWorker/#dictdef-registrationoptions
pub(crate) struct RegistrationOptions {
    pub(crate) scope: Option<UsvString>,
    pub(crate) r#type: WorkerType,
    pub(crate) update_via_cache: ServiceWorkerUpdateViaCache,
}

// https://w3c.github.io/ServiceWorker/#serviceworkercontainer-interface
#[derive(Trace)]
pub(crate) struct ServiceWorkerContainer {
    event_target: CppEventTarget,
    realm: Gc<Realm>,

    // https://w3c.github.io/ServiceWorker/#serviceworkercontainer-ready-promise
    // NB: There is a ready promise for each wrapper world that asked for one.
    ready_promises: GcRefCell<Vec<(Gc<Realm>, StoredPromise)>>,
}

impl Wrappable for ServiceWorkerContainer {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for ServiceWorkerContainer {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

/// What the methods of a container read of its service worker client.
pub(crate) struct ServiceWorkerClient {
    pub(crate) api_base_url: Url,
    pub(crate) origin: Origin,
}

// https://w3c.github.io/ServiceWorker/#serviceworkercontainer-service-worker-client
pub(crate) fn service_worker_client(realm: Gc<Realm>) -> ServiceWorkerClient {
    unsafe extern "C" fn on_client(ctx: *mut c_void, api_base_url: ak::Span<'_, u8>, origin: *const FfiOrigin) {
        let api_base_url = core::str::from_utf8(api_base_url.as_slice()).expect("LibWeb lends a serialized URL");
        // SAFETY: ctx is the client below, and LibWeb lends the origin for the call.
        unsafe {
            *ctx.cast::<Option<ServiceWorkerClient>>() = Some(ServiceWorkerClient {
                api_base_url: basic_parse(api_base_url, BasicParseOptions::new())
                    .expect("LibWeb lends a serialized URL"),
                origin: (*origin).to_origin(),
            });
        }
    }

    let mut client: Option<ServiceWorkerClient> = None;
    let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
    // SAFETY: The settings object is live, and the client outlives the call.
    unsafe { web_service_worker_service_worker_client(settings_object.as_ptr(), (&raw mut client).cast(), on_client) };
    client.expect("LibWeb lends the service worker client")
}

// https://url.spec.whatwg.org/#concept-url-parser
pub(crate) fn parse_with_base(input: &UsvString, base: &Url) -> Option<Url> {
    basic_parse(url_input(input.units()), BasicParseOptions::new().base_url(base))
}

fn has_scheme_http_or_https(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

fn path_contains_escaped_slash_or_backslash(url: &Url) -> bool {
    url.path_segments().any(|segment| {
        let segment = segment.to_ascii_lowercase();
        segment.contains("%2f") || segment.contains("%5c")
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServiceWorkerRequestKind {
    Job,
    GetRegistration,
    GetRegistrations,
    Ready,
    NavigationPreloadUpdate,
    NavigationPreloadState,
    ClientsGet,
    ClientsMatchAll,
    ClientsClaim,
    ClientNavigate,
    CacheMatchAll,
    CacheKeys,
    CachePut,
    CacheDelete,
    CacheStorageHas,
    CacheStorageOpen,
    CacheStorageDelete,
    CacheStorageKeys,
    CacheStorageMatch,
}

// SAFETY: A kind of request holds no cells.
unsafe impl Trace for ServiceWorkerRequestKind {
    fn trace<'c>(&'c self, _: &mut libjs_rust::api::Visitor<'c>) {}
}

#[derive(Trace)]
pub(crate) struct PendingRequest {
    pub(crate) promise: StoredPromise,
    kind: ServiceWorkerRequestKind,
}

impl PendingRequest {
    pub(crate) fn kind(&self) -> ServiceWorkerRequestKind {
        self.kind
    }
}

static PENDING_REQUEST_CLASS: EmbedderClass<PendingRequest> = EmbedderClass::new("ServiceWorkerPendingRequest");

impl EmbedderValue for PendingRequest {
    const CLASS: &'static EmbedderClass<Self> = &PENDING_REQUEST_CLASS;
}

pub(crate) type PendingRequestRef = Gc<EmbedderCell<PendingRequest>>;
pub(crate) type PendingRequestRoot = CellRoot<EmbedderCell<PendingRequest>>;
type PendingRequestWeak = GcWeak<EmbedderCell<PendingRequest>>;

thread_local! {
    static NEXT_REQUEST_ID: Cell<u64> = const { Cell::new(0) };
    // Only the realm of a request's promise keeps the request alive, as an answer may never come.
    static PENDING_REQUESTS: RefCell<Vec<(u64, PendingRequestWeak)>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn forget_pending_requests_of_agent() {
    PENDING_REQUESTS.with_borrow_mut(Vec::clear);
}

pub(crate) fn add_pending_request(vm: &Vm, promise: StoredPromise, kind: ServiceWorkerRequestKind) -> u64 {
    let request_id = NEXT_REQUEST_ID.with(|next| {
        next.set(next.get() + 1);
        next.get()
    });
    let request = PENDING_REQUEST_CLASS.allocate(vm, |_| PendingRequest { promise, kind });

    realm_data(vm, promise.realm())
        .service_worker_pending_requests
        .borrow_mut(vm)
        .push(request);

    PENDING_REQUESTS.with_borrow_mut(|requests| {
        requests.retain(|(_, request)| request.get().is_some());
        requests.push((request_id, GcWeak::new(vm.heap(), request)));
    });
    request_id
}

/// Has the realm of an answered request's promise let go of the request. The realm would otherwise keep the promise,
/// and what the promise is settled with, alive.
fn release_request(vm: &Vm, request: PendingRequestRef) {
    let Some(data) = request.promise.realm().embedder_data::<RealmData>() else {
        return;
    };
    data.service_worker_pending_requests
        .borrow_mut(vm)
        .retain(|candidate| candidate.as_ptr() != request.as_ptr());
}

/// The request's promise, and a root that keeps it alive while its caller holds it.
pub(crate) fn take_pending_request(
    vm: &Vm,
    request_id: u64,
    kind: ServiceWorkerRequestKind,
) -> Option<(PendingRequestRef, PendingRequestRoot)> {
    let request = PENDING_REQUESTS.with_borrow_mut(|requests| {
        let index = requests
            .iter()
            .position(|(id, request)| *id == request_id && request.get().is_some_and(|request| request.kind == kind))?;
        requests.remove(index).1.get()
    })?;
    let root = CellRoot::new(request);
    release_request(vm, request);
    Some((request, root))
}

pub(crate) fn take_pending_request_of_kinds(
    vm: &Vm,
    request_id: u64,
    kinds: &[ServiceWorkerRequestKind],
) -> Option<(PendingRequestRef, PendingRequestRoot)> {
    let request = PENDING_REQUESTS.with_borrow_mut(|requests| {
        let index = requests.iter().position(|(id, request)| {
            *id == request_id && request.get().is_some_and(|request| kinds.contains(&request.kind))
        })?;
        requests.remove(index).1.get()
    })?;
    let root = CellRoot::new(request);
    release_request(vm, request);
    Some((request, root))
}

pub(crate) enum ServiceWorkerJobResult {
    Registration(ServiceWorkerRegistrationSnapshot),
    Boolean(bool),
    TypeError,
    SecurityError,
}

#[derive(Trace)]
struct JobSettlement {
    promise: StoredPromise,
    #[gc(untraced)]
    result: ServiceWorkerJobResult,
}

static JOB_SETTLEMENT_CLASS: EmbedderClass<JobSettlement> = EmbedderClass::new("ServiceWorkerJobSettlement");

impl EmbedderValue for JobSettlement {
    const CLASS: &'static EmbedderClass<Self> = &JOB_SETTLEMENT_CLASS;
}

#[derive(Trace)]
struct RegistrationLookup {
    promise: StoredPromise,
    kind: ServiceWorkerRequestKind,
    #[gc(untraced)]
    registrations: Vec<ServiceWorkerRegistrationSnapshot>,
}

static REGISTRATION_LOOKUP_CLASS: EmbedderClass<RegistrationLookup> =
    EmbedderClass::new("ServiceWorkerRegistrationLookup");

impl EmbedderValue for RegistrationLookup {
    const CLASS: &'static EmbedderClass<Self> = &REGISTRATION_LOOKUP_CLASS;
}

impl ServiceWorkerContainer {
    pub(crate) fn of_service_worker_client(vm: &Vm, realm: Gc<Realm>) -> Ref<Self> {
        let data = realm_data(vm, realm);
        if let Some(container) = data.service_worker_container.get() {
            return container;
        }
        let container = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            realm,
            ready_promises: GcRefCell::new(Vec::new()),
        });
        container.event_target.set_owner(container);
        data.service_worker_container.set(Some(container));
        container
    }

    // https://w3c.github.io/ServiceWorker/#navigator-service-worker-controller
    pub(crate) fn controller(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<ServiceWorker>>> {
        unsafe extern "C" fn on_service_worker(ctx: *mut c_void, id: u64, script_url: ak::Span<'_, u8>, state: u8) {
            // SAFETY: ctx is the service worker below, and LibWeb lends the script URL for the call.
            unsafe {
                *ctx.cast::<Option<ServiceWorkerDescriptor>>() = Some(ServiceWorkerDescriptor {
                    id,
                    script_url: String::from_utf8_lossy(script_url.as_slice()).into_owned(),
                    state: ServiceWorkerState::from_u8(state).expect("LibWeb passes a ServiceWorkerState"),
                });
            }
        }

        // 1. Let client be this's service worker client.
        // 2. If client's active service worker is null, then return null.
        let mut active_service_worker: Option<ServiceWorkerDescriptor> = None;
        // SAFETY: The realm is live, and the service worker outlives the call.
        unsafe {
            web_service_worker_active_service_worker(
                settings_object_of_realm(Vm::of_this_thread(), self.realm).as_ptr(),
                (&raw mut active_service_worker).cast(),
                on_service_worker,
            );
        }
        let Some(active_service_worker) = active_service_worker else {
            return Ok(None);
        };

        // 3. Return the result of getting the service worker object that represents client's active service worker in
        //    this's relevant settings object.
        Ok(Some(get_the_service_worker_object(
            cx.vm(),
            self.realm,
            &active_service_worker,
        )))
    }

    // https://w3c.github.io/ServiceWorker/#navigator-service-worker-ready
    pub(crate) fn ready<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        let vm = cx.vm();
        // NB: The ready promise of a wrapper world is of the realm of the call.
        let realm = cx.realm();

        // 1. If this's ready promise is null, then set this's ready promise to a new promise.
        // 2. Let readyPromise be this's ready promise.
        let existing_promise = self
            .ready_promises
            .borrow()
            .iter()
            .find(|(promise_realm, _)| *promise_realm == realm)
            .map(|(_, promise)| *promise);
        if let Some(ready_promise) = existing_promise {
            // 4. Return readyPromise.
            return Ok(ready_promise.load(cx));
        }
        let ready_promise = StoredPromise::create(vm, realm);
        self.ready_promises.borrow_mut(vm).push((realm, ready_promise));

        // 3. If readyPromise is pending, run the following substeps in parallel:
        // NB: The Hub runs the substeps once for each new promise, and answers when it can resolve the promise.
        let request_id = add_pending_request(vm, ready_promise, ServiceWorkerRequestKind::Ready);
        let settings_object = settings_object_of_realm(vm, self.realm);
        // SAFETY: The settings object is live.
        unsafe { web_service_worker_request_ready(settings_object.as_ptr(), request_id) };

        // 4. Return readyPromise.
        // NOTE: The returned ready promise will never reject. If it does not resolve in this algorithm, it will
        //       eventually resolve when a matching service worker registration is registered and its active worker is
        //       set. (See the relevant Activate algorithm step.)
        Ok(ready_promise.load(cx))
    }

    // https://w3c.github.io/ServiceWorker/#navigator-service-worker-register
    pub(crate) fn register(
        &self,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        script_url: TrustedScriptURLOrUSVString,
        options: RegistrationOptions,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();

        // NOTE: The register(scriptURL, options) method creates or updates a service worker registration for the given
        //       scope url. If successful, a service worker registration ties the provided scriptURL to a scope url,
        //       which is subsequently used for navigation matching.

        // 1. Let p be a promise.
        // NB: The bindings create p in the realm of the call.

        // 2. Set scriptURL to the result of invoking Get Trusted Type compliant string with TrustedScriptURL, this's
        //    relevant global object, scriptURL, "ServiceWorkerContainer register", and "script".
        // NB: An exception rejects p.
        let script_url = match get_trusted_type_compliant_string(
            vm,
            TrustedTypeName::TrustedScriptURL,
            self.realm.global_object(),
            &TrustedTypeOrString::from(script_url),
            &Utf16String::from_utf8("ServiceWorkerContainer register"),
            &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
        ) {
            Ok(script_url) => UsvString::from_utf16_string(&script_url),
            Err(exception) => {
                promise.reject_with_exception(vm, exception);
                return Ok(());
            }
        };

        // 3. Let client be this's service worker client.
        let client = service_worker_client(self.realm);

        // 4. Let scriptURL be the result of parsing scriptURL with this's relevant settings object's API base URL.
        let script_url = parse_with_base(&script_url, &client.api_base_url);

        // 5. Let scopeURL be null.
        // 6. If options["scope"] exists, set scopeURL to the result of parsing options["scope"] with this's relevant
        //    settings object's API base URL.
        let scope_url = options.scope.map(|scope| parse_with_base(&scope, &client.api_base_url));

        // 7. Invoke Start Register with scopeURL, scriptURL, p, client, client's creation URL, options["type"], and
        //    options["updateViaCache"].
        start_register(
            vm,
            self.realm,
            scope_url,
            script_url,
            promise,
            options.r#type,
            options.update_via_cache,
        );

        // 8. Return p.
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#navigator-service-worker-getRegistration
    pub(crate) fn get_registration(
        &self,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        client_url: UsvString,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        // NB: Each early return rejects the promise of step 7.
        let reject = |exception| {
            promise.reject_with_exception(vm, exception);
            Ok(())
        };

        // 1. Let client be this's service worker client.
        let client = service_worker_client(self.realm);

        // 2. Let storage key be the result of running obtain a storage key given client.
        // NB: The Hub obtains the storage key, with which it runs step 8.1.

        // 3. Let clientURL be the result of parsing clientURL with this's relevant settings object's API base URL.
        // 4. If clientURL is failure, return a promise rejected with a TypeError.
        let Some(mut client_url) = parse_with_base(&client_url, &client.api_base_url) else {
            return reject(Exception::type_error("clientURL is not a valid URL"));
        };

        // 5. Set clientURL's fragment to null.
        client_url.set_fragment(None);

        // 6. If clientURL's origin is not same origin with client's origin, then return a promise rejected with a
        //    "SecurityError" DOMException.
        if !client_url.origin().is_same_origin(&client.origin) {
            return reject(Exception::Dom(
                "SecurityError",
                Utf16String::from_utf8("clientURL is not the same origin as the client's origin"),
            ));
        }

        // 7. Let promise be a new promise.
        // NB: The bindings create promise in the realm of the call.

        // 8. Run the following substeps in parallel:
        //    1. Let registration be the result of running Match Service Worker Registration given storage key and
        //       clientURL.
        //    2. Queue a task on promise's relevant settings object's responsible event loop, using the DOM manipulation
        //       task source, to run the following steps:
        // NB: The Hub matches the registration, and service_worker_registration_lookup_finished() queues the
        //     task.
        let request_id = add_pending_request(vm, promise, ServiceWorkerRequestKind::GetRegistration);
        let client_url = client_url.serialize(ExcludeFragment::No);
        // SAFETY: The realm is live, and the URL is lent for the call.
        unsafe {
            web_service_worker_request_registrations(
                settings_object_of_realm(Vm::of_this_thread(), self.realm).as_ptr(),
                request_id,
                ak::Span::new(client_url.as_bytes()),
            );
        }

        // 9. Return promise.
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#navigator-service-worker-getRegistrations
    pub(crate) fn get_registrations(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        let vm = cx.vm();

        // 1. Let client be this's service worker client.
        // 2. Let client storage key be the result of running obtain a storage key given client.
        // NB: The Hub obtains the storage key, with which it runs step 4.

        // 3. Let promise be a new promise.
        // NB: The bindings create promise in the realm of the call.

        // 4. Run the following steps in parallel:
        // NB: The Hub lists the registrations, and service_worker_registration_lookup_finished() queues the task
        //     of step 4.3.
        let request_id = add_pending_request(vm, promise, ServiceWorkerRequestKind::GetRegistrations);
        // SAFETY: The realm is live.
        unsafe {
            web_service_worker_request_registrations(
                settings_object_of_realm(Vm::of_this_thread(), self.realm).as_ptr(),
                request_id,
                ak::Span::default(),
            );
        };

        // 5. Return promise.
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#dom-serviceworkercontainer-startmessages
    pub(crate) fn start_messages(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The startMessages() method steps are to enable this's client message queue if it is not enabled.
        enable_client_message_queue(cx.vm(), self.realm);
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#dom-serviceworkercontainer-onmessage
    pub(crate) fn set_onmessage<'w>(this: &Ref<Self>, cx: &mut BrandedCallContext<'w>, value: world::Value<'w>) {
        let container: &Self = this;
        set_event_handler_attribute(cx.vm(), container, "message", value.raw());

        // The first time the onmessage setter steps are performed, enable this's client message queue.
        enable_client_message_queue(cx.vm(), this.realm);
    }
}

// https://w3c.github.io/ServiceWorker/#start-register-algorithm
fn start_register(
    vm: &Vm,
    realm: Gc<Realm>,
    scope_url: Option<Option<Url>>,
    script_url: Option<Url>,
    promise: StoredPromise,
    worker_type: WorkerType,
    update_via_cache: ServiceWorkerUpdateViaCache,
) {
    let reject = |message: &str| promise.reject_with_exception(vm, Exception::type_error(message));

    // 1. If scriptURL is failure, reject promise with a TypeError and abort these steps.
    let Some(mut script_url) = script_url else {
        reject("scriptURL is not a valid URL");
        return;
    };

    // 2. Set scriptURL's fragment to null.
    // NOTE: The user agent does not store the fragment of the script's url. This means that the fragment does not have
    //       an effect on identifying service workers.
    script_url.set_fragment(None);

    // 3. If scriptURL's scheme is not one of "http" and "https", reject promise with a TypeError and abort these steps.
    if !has_scheme_http_or_https(&script_url) {
        reject("scriptURL must have a scheme of 'http' or 'https'");
        return;
    }

    // 4. If any of the strings in scriptURL's path contains either ASCII case-insensitive "%2f" or ASCII
    //    case-insensitive "%5c", reject promise with a TypeError and abort these steps.
    if path_contains_escaped_slash_or_backslash(&script_url) {
        reject("scriptURL path must not contain '%2f' or '%5c'");
        return;
    }

    // 5. If scopeURL is null, set scopeURL to the result of parsing the string "./" with scriptURL.
    // NOTE: The scope url for the registration is set to the location of the service worker script by default.
    let scope_url = scope_url.unwrap_or_else(|| basic_parse("./", BasicParseOptions::new().base_url(&script_url)));

    // 6. If scopeURL is failure, reject promise with a TypeError and abort these steps.
    let Some(mut scope_url) = scope_url else {
        reject("scopeURL is not a valid URL");
        return;
    };

    // 7. Set scopeURL's fragment to null.
    // NOTE: The user agent does not store the fragment of the scope url. This means that the fragment does not have an
    //       effect on identifying service worker registrations.
    scope_url.set_fragment(None);

    // 8. If scopeURL's scheme is not one of "http" and "https", reject promise with a TypeError and abort these steps.
    if !has_scheme_http_or_https(&scope_url) {
        reject("scopeURL must have a scheme of 'http' or 'https'");
        return;
    }

    // 9. If any of the strings in scopeURL's path contains either ASCII case-insensitive "%2f" or ASCII
    //    case-insensitive "%5c", reject promise with a TypeError and abort these steps.
    if path_contains_escaped_slash_or_backslash(&scope_url) {
        reject("scopeURL path must not contain '%2f' or '%5c'");
        return;
    }

    // 10. Let storage key be the result of running obtain a storage key given client.
    // 11. Let job be the result of running Create Job with register, storage key, scopeURL, scriptURL, promise, and
    //     client.
    // 12. Set job's worker type to workerType.
    // 13. Set job's update via cache mode to updateViaCache.
    // 14. Set job's referrer to referrer.
    // 15. Invoke Schedule Job with job.
    // NB: The Hub creates and schedules the job, with the storage key and the referrer it knows the client by.
    schedule_job(
        vm,
        realm,
        promise,
        ServiceWorkerJobType::Register,
        scope_url.serialize(ExcludeFragment::No),
        Some(script_url.serialize(ExcludeFragment::No)),
        worker_type,
        update_via_cache,
        None,
    );
}

// https://w3c.github.io/ServiceWorker/#dfn-job-type
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum ServiceWorkerJobType {
    Register = 0,
    Update = 1,
    Unregister = 2,
}

#[allow(clippy::too_many_arguments, reason = "a job has this many parts")]
pub(crate) fn schedule_job(
    vm: &Vm,
    realm: Gc<Realm>,
    promise: StoredPromise,
    job_type: ServiceWorkerJobType,
    scope_url: &str,
    script_url: Option<&str>,
    worker_type: WorkerType,
    update_via_cache: ServiceWorkerUpdateViaCache,
    registration_id: Option<u64>,
) {
    // AD-HOC: The job of a client whose document is not fully active is rejected with an "InvalidStateError"
    //         DOMException, matching other engines.
    if let Some(window) = window_from_global_object(realm.global_object())
        && !window.associated_document().is_fully_active()
    {
        promise.reject_with_exception(
            vm,
            Exception::Dom(
                "InvalidStateError",
                Utf16String::from_utf8("The service worker client's document is not fully active"),
            ),
        );
        return;
    }

    let request_id = add_pending_request(vm, promise, ServiceWorkerRequestKind::Job);
    // SAFETY: The realm is live, and the URLs are lent for the call.
    unsafe {
        web_service_worker_schedule_job(
            settings_object_of_realm(Vm::of_this_thread(), realm).as_ptr(),
            request_id,
            job_type as u8,
            ak::Span::new(scope_url.as_bytes()),
            ak::Span::new(script_url.unwrap_or_default().as_bytes()),
            worker_type as u8,
            update_via_cache as u8,
            registration_id.is_some(),
            registration_id.unwrap_or_default(),
        );
    }
}

// https://w3c.github.io/ServiceWorker/#resolve-job-promise-algorithm
// https://w3c.github.io/ServiceWorker/#reject-job-promise-algorithm
pub(crate) fn service_worker_job_settled(vm: &Vm, request_id: u64, result: ServiceWorkerJobResult) {
    let Some((request, _root)) = take_pending_request(vm, request_id, ServiceWorkerRequestKind::Job) else {
        return;
    };
    let promise = request.promise;
    let settlement = JOB_SETTLEMENT_CLASS.allocate(vm, |_| JobSettlement { promise, result });

    // 1. If job's client is not null, queue a task, on job's client's responsible event loop using the DOM
    //    manipulation task source, to run the following substeps:
    queue_a_task(vm, TaskSource::DOMManipulation, settlement, |vm, settlement| {
        let realm = settlement.promise.realm();
        with_temporary_execution_context_and_callbacks(realm, || match &settlement.result {
            ServiceWorkerJobResult::Registration(registration) => {
                // 1. Let convertedValue be null.
                // 2. If job's job type is either register or update, set convertedValue to the result of getting
                //    the service worker registration object that represents value in job's client.
                let converted_value = get_the_service_worker_registration_object(vm, realm, registration);

                // 4. Resolve job's job promise with convertedValue.
                with_call_context(vm, realm, |cx| {
                    settlement
                        .promise
                        .resolve(vm, Value::from_object(wrap(cx, converted_value)));
                });
            }
            ServiceWorkerJobResult::Boolean(value) => {
                // 3. Else, set convertedValue to value, in job's client's Realm.
                // 4. Resolve job's job promise with convertedValue.
                settlement.promise.resolve(vm, Value::from_bool(*value));
            }
            // 1. If job's client is not null, queue a task, on job's client's responsible event loop using the DOM
            //    manipulation task source, to reject job's job promise with a new exception with errorData, in job's
            //    client's Realm.
            ServiceWorkerJobResult::TypeError => settlement
                .promise
                .reject_with_exception(vm, Exception::type_error("Service worker registration failed")),
            ServiceWorkerJobResult::SecurityError => settlement.promise.reject_with_exception(
                vm,
                Exception::Dom(
                    "SecurityError",
                    Utf16String::from_utf8("Service worker registration is not allowed"),
                ),
            ),
        });
    });
}

pub(crate) fn service_worker_registration_lookup_finished(
    vm: &Vm,
    request_id: u64,
    registrations: Vec<ServiceWorkerRegistrationSnapshot>,
) {
    let request = take_pending_request(vm, request_id, ServiceWorkerRequestKind::GetRegistration)
        .or_else(|| take_pending_request(vm, request_id, ServiceWorkerRequestKind::GetRegistrations));
    let Some((request, _root)) = request else {
        return;
    };
    let (promise, kind) = (request.promise, request.kind);
    let lookup = REGISTRATION_LOOKUP_CLASS.allocate(vm, |_| RegistrationLookup {
        promise,
        kind,
        registrations,
    });

    queue_a_global_task(
        vm,
        promise.realm().global_object(),
        TaskSource::DOMManipulation,
        lookup,
        |vm, lookup| {
            let realm = lookup.promise.realm();
            with_temporary_execution_context_and_callbacks(realm, || resolve_registration_lookup(vm, realm, &lookup));
        },
    );
}

fn resolve_registration_lookup(vm: &Vm, realm: Gc<Realm>, lookup: &RegistrationLookup) {
    with_call_context(vm, realm, |cx| {
        // https://w3c.github.io/ServiceWorker/#dom-serviceworkercontainer-getregistration
        if lookup.kind == ServiceWorkerRequestKind::GetRegistration {
            // 1. If registration is null, resolve promise with undefined and abort these steps.
            let Some(registration) = lookup.registrations.first() else {
                lookup.promise.resolve(vm, world::Value::UNDEFINED);
                return;
            };

            // 2. Resolve promise with the result of getting the service worker registration object that represents
            //    registration in promise's relevant settings object.
            let registration_object = get_the_service_worker_registration_object(vm, realm, registration);
            lookup
                .promise
                .resolve(vm, Value::from_object(wrap(cx, registration_object)));
            return;
        }

        // https://w3c.github.io/ServiceWorker/#dom-serviceworkercontainer-getregistrations
        // 1. Let registrationObjects be a new list.
        let registration_objects = MarkedVec::new(vm);

        // 2. For each registration of registrations:
        for registration in &lookup.registrations {
            // 1. Let registrationObj be the result of getting the service worker registration object that
            //    represents registration in promise's relevant settings object.
            let registration_object = get_the_service_worker_registration_object(vm, realm, registration);

            // 2. Append registrationObj to registrationObjects.
            registration_objects.push(Value::from_object(wrap(cx, registration_object)));
        }

        // 3. Resolve promise with a new frozen array of registrationObjects in promise's relevant Realm.
        let array = Array::create_from_list(vm, realm, &registration_objects);
        array.set_integrity_level(vm, IntegrityLevel::Frozen).must();
        lookup.promise.resolve(vm, Value::from_object(array.upcast::<Object>()));
    });
}

// https://w3c.github.io/ServiceWorker/#activation-algorithm
pub(crate) fn service_worker_ready(vm: &Vm, request_id: u64, registration: ServiceWorkerRegistrationSnapshot) {
    let Some((request, _root)) = take_pending_request(vm, request_id, ServiceWorkerRequestKind::Ready) else {
        return;
    };
    let promise = request.promise;
    let lookup = REGISTRATION_LOOKUP_CLASS.allocate(vm, |_| RegistrationLookup {
        promise,
        kind: ServiceWorkerRequestKind::Ready,
        registrations: vec![registration],
    });

    // 7. For each client of matchedClients, queue a task on client's responsible event loop, using the DOM manipulation
    //    task source, to run the following substeps:
    queue_a_global_task(
        vm,
        promise.realm().global_object(),
        TaskSource::DOMManipulation,
        lookup,
        |vm, lookup| {
            let realm = lookup.promise.realm();
            with_temporary_execution_context_and_callbacks(realm, || {
                // 1. Let readyPromise be client's global object's ServiceWorkerContainer object's ready promise.
                // 2. If readyPromise is null, then continue.
                // 3. If readyPromise is pending, resolve readyPromise with the result of getting the service worker
                //    registration object that represents registration in readyPromise's relevant settings object.
                with_call_context(vm, realm, |cx| {
                    let registration_object =
                        get_the_service_worker_registration_object(vm, realm, &lookup.registrations[0]);
                    lookup
                        .promise
                        .resolve(vm, Value::from_object(wrap(cx, registration_object)));
                });
            });
        },
    );
}

pub(crate) struct ClientMessage {
    source: ServiceWorkerDescriptor,
    origin: String,
    serialize_with_transfer_result: OwnedSerializedTransferRecord,
}

// https://w3c.github.io/ServiceWorker/#dfn-client-message-queue
// NB: The realm keeps the queue, as a message can reach a client before its container exists.
#[derive(Default)]
pub(crate) struct ClientMessageQueue {
    enabled: Cell<bool>,
    messages: RefCell<std::collections::VecDeque<ClientMessage>>,
}

pub(crate) fn enable_client_message_queue(vm: &Vm, realm: Gc<Realm>) {
    let data = realm_data(vm, realm);
    let queue = &data.service_worker_client_message_queue;
    if queue.enabled.replace(true) {
        return;
    }
    // When a ServiceWorkerContainer object's client message queue is enabled, the event loop must use it as one of
    // its task sources.
    for _ in 0..queue.messages.borrow().len() {
        queue_client_message_task(vm, realm);
    }
}

// https://w3c.github.io/ServiceWorker/#client-postmessage-options
pub(crate) fn add_client_message(
    vm: &Vm,
    realm: Gc<Realm>,
    source: ServiceWorkerDescriptor,
    origin: String,
    serialize_with_transfer_result: OwnedSerializedTransferRecord,
) {
    // 4.5. Add a task that runs the following steps to destination's client message queue:
    let data = realm_data(vm, realm);
    let queue = &data.service_worker_client_message_queue;
    queue.messages.borrow_mut().push_back(ClientMessage {
        source,
        origin,
        serialize_with_transfer_result,
    });
    if queue.enabled.get() {
        queue_client_message_task(vm, realm);
    }
}

fn queue_client_message_task(vm: &Vm, realm: Gc<Realm>) {
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::PostedMessage,
        realm,
        |vm, realm| {
            let message = realm_data(vm, realm)
                .service_worker_client_message_queue
                .messages
                .borrow_mut()
                .pop_front();
            if let Some(message) = message {
                dispatch_client_message(vm, realm, message);
            }
        },
    );
}

// https://w3c.github.io/ServiceWorker/#client-postmessage-options
fn dispatch_client_message(vm: &Vm, realm: Gc<Realm>, message: ClientMessage) {
    // 4.4. Let destination be the ServiceWorkerContainer object whose associated service worker client is
    //      targetClient.
    let destination = ServiceWorkerContainer::of_service_worker_client(vm, realm);

    // 4.5.1. Let origin be sourceSettings's origin.
    // 4.5.2. Let source be the result of getting the service worker object that represents contextObject's relevant
    //        global object's service worker in targetClient.
    let source = get_the_service_worker_object(vm, realm, &message.source);

    // 4.5.3. Let deserializeRecord be StructuredDeserializeWithTransfer(serializeWithTransferResult, destination's
    //        relevant Realm). If this throws an exception, catch it, fire an event named messageerror at destination,
    //        using MessageEvent, with its origin initialized to origin and the source attribute initialized to source,
    //        and then abort these steps.
    with_call_context(vm, realm, |cx| {
        // NB: The execution context must not stay on the stack while the event is dispatched, so that a microtask
        //     checkpoint can be performed after each listener.
        let serialize_with_transfer_result =
            TransferRecord::from_cpp(vm, message.serialize_with_transfer_result.record());
        let deserialize_record = with_temporary_execution_context(realm, || {
            structured_deserialize_with_transfer(cx, serialize_with_transfer_result)
        });
        TransferRecord::discard(serialize_with_transfer_result);
        let mut event_init = MessageEventInit::new(vm);
        event_init.origin = UsvString::from_utf8(&message.origin);
        event_init.source = Some(MessageEventSource::ServiceWorker(source));
        let Ok(deserialize_record) = deserialize_record else {
            let event = MessageEvent::create(vm, realm, &Utf16String::from_utf8("messageerror"), event_init, None);
            event.event().core().set_is_trusted(true);
            destination.event_target.dispatch_event(event);
            return;
        };

        // 4.5.4. Let messageClone be deserializeRecord.[[Deserialized]].
        // 4.5.5. Let newPorts be a new frozen array consisting of all MessagePort objects in
        //        deserializeRecord.[[TransferredValues]], if any.
        let new_ports = MarkedVec::new(vm);
        for value in deserialize_record.transferred_values.values().iter() {
            if libjs_rust::api::is_host_instance_of(value, MessagePort::wrapper_class()) {
                new_ports.push(implementation_of::<MessagePort>(*value));
            }
        }

        // 4.5.6. Dispatch an event named message at destination, using MessageEvent, with its origin initialized to
        //        origin, the source attribute initialized to source, the data attribute initialized to messageClone, and
        //        the ports attribute initialized to newPorts.
        event_init.data = deserialize_record.deserialized.into();
        event_init.ports = new_ports;
        let event = MessageEvent::create(vm, realm, &Utf16String::from_utf8("message"), event_init, None);
        event.event().core().set_is_trusted(true);
        destination.event_target.dispatch_event(event);
    });
}

// https://w3c.github.io/ServiceWorker/#notify-controller-change-algorithm
pub(crate) fn notify_controller_change(vm: &Vm, realm: Gc<Realm>) {
    // 1. Assert: client is not null.
    // 2. If client is an environment settings object, queue a task to fire an event named controllerchange at the
    //    ServiceWorkerContainer object that client is associated with.
    // The task must use client's responsible event loop and the DOM manipulation task source.
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::DOMManipulation,
        realm,
        |vm, realm| {
            let container = ServiceWorkerContainer::of_service_worker_client(vm, realm);
            let event = Event::create(realm, "controllerchange", false, false, false);
            event.core().set_is_trusted(true);
            container.event_target.dispatch_event(event);
        },
    );
}
