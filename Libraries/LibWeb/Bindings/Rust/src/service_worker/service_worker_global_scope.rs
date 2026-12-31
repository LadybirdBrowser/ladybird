/*
 * Copyright (c) 2024-2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ServiceWorkerGlobalScope, https://w3c.github.io/ServiceWorker/#serviceworkerglobalscope

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::{HashMap, HashSet};

use libfetch_rust::infrastructure::http::request::ServiceWorkersMode;
use libfetch_rust::infrastructure::http::response::{CacheState, ResponseType};
use libhttp_rust::cache::CacheMode;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Trace, Value, Vm};
use liburl_rust::{RustUrl, Url};
use libweb_rust::dom::event_target::EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE;
use libweb_rust::service_worker::service_worker_global_scope::ServiceWorkerGlobalScopeCore;
use libwebcommon_rust::fetch::mime::extract_mime_type;

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::interface::{with_temporary_execution_context_and_callbacks, wrap};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::cookie_store::cookie_store::CookieStore;
use crate::fetch::fetching::{
    BodyIntent, FetchAlgorithms, ProcessResponseConsumeBody, ProcessResponseConsumeBodySteps, UseParallelQueue, fetch,
};
use crate::fetch::infrastructure::http::requests::CppRequest;
use crate::fetch::infrastructure::http::response_view::{CppResponseView, InfrastructureResponse, ResponseFields};
use crate::fetch::infrastructure::http::responses::{BodyBytes, CppImmutableBytes, ImmutableBytes};
use crate::fetch::response::is_ok_status;
use crate::html::window_or_worker_global_scope::{
    global_scope_cell, relevant_settings_object_of, wrapped_global_scope_object,
};
use crate::html::worker_global_scope::WorkerGlobalScopeRef;
use crate::service_worker::clients::Clients;
use crate::service_worker::exports::{
    FfiServiceWorkerDescriptor, FfiServiceWorkerRegistrationSnapshot, descriptor_from_abi, snapshot_from_abi,
};
use crate::service_worker::service_worker::{ServiceWorkerState, get_the_service_worker_object};
use crate::service_worker::service_worker_container::{
    PendingRequestRef, ServiceWorkerRequestKind, add_pending_request,
};
use crate::service_worker::service_worker_registration::{
    ServiceWorkerRegistrationSlot, ServiceWorkerUpdateViaCache, get_the_service_worker_registration_object,
};
use crate::service_worker::{ServiceWorkerDescriptor, ServiceWorkerRegistrationSnapshot};

unsafe extern "C" {
    /// The HTML::PerformTheFetchHook that runs web_service_worker_global_scope_import_scripts_perform_the_fetch_hook().
    fn web_service_worker_create_import_scripts_perform_the_fetch_hook(global_scope: NonNull<c_void>) -> *mut c_void;

    /// Tells the Hub that skipWaiting() was called.
    fn web_service_worker_skip_waiting(settings_object: *mut c_void, callback: NonNull<c_void>);

    /// Runs an HTML::ProcessCustomFetchResponse with the response, and with the body or null.
    fn web_service_worker_run_process_custom_fetch_response(
        process_custom_fetch_response: *mut c_void,
        response: *mut c_void,
        body: Option<&ImmutableBytes>,
    );
}

// https://w3c.github.io/ServiceWorker/#serviceworkerglobalscope
#[derive(Trace)]
pub(crate) struct ServiceWorkerGlobalScope {
    worker_global_scope: WorkerGlobalScopeRef,

    // https://w3c.github.io/ServiceWorker/#serviceworkerglobalscope-service-worker
    #[gc(untraced)]
    service_worker: RefCell<Option<ServiceWorkerDescriptor>>,
    #[gc(untraced)]
    registration: RefCell<Option<ServiceWorkerRegistrationSnapshot>>,

    // https://w3c.github.io/ServiceWorker/#dfn-script-resource-map
    // NB: The keys are serialized URLs.
    script_resource_map: GcRefCell<HashMap<String, ScriptResource>>,

    // https://w3c.github.io/ServiceWorker/#dfn-script-resource
    module_script_resource: GcRefCell<Option<ScriptResource>>,

    // https://w3c.github.io/ServiceWorker/#dfn-set-of-used-scripts
    #[gc(untraced)]
    set_of_used_scripts: RefCell<HashSet<Url>>,

    // https://w3c.github.io/ServiceWorker/#serviceworkerglobalscope-force-bypass-cache-for-import-scripts-flag
    force_bypass_cache_for_import_scripts: Cell<bool>,

    // https://w3c.github.io/ServiceWorker/#service-worker-registration-stale
    registration_is_stale: Cell<bool>,
}

pub(crate) type ServiceWorkerGlobalScopeRef = Gc<EmbedderCell<ServiceWorkerGlobalScope>>;

static SERVICE_WORKER_GLOBAL_SCOPE_CLASS: EmbedderClass<ServiceWorkerGlobalScope> =
    EmbedderClass::new("ServiceWorkerGlobalScopeState");

impl EmbedderValue for ServiceWorkerGlobalScope {
    const CLASS: &'static EmbedderClass<Self> = &SERVICE_WORKER_GLOBAL_SCOPE_CLASS;
}

#[derive(Clone, Trace)]
struct ScriptResource {
    response: CppResponseView,
    #[gc(untraced)]
    body: CppImmutableBytes,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImportedScriptKind {
    Classic,
    Module,
}

impl ServiceWorkerGlobalScope {
    /// The state of the ServiceWorkerGlobalScope.
    ///
    /// # Safety
    ///
    /// `global_scope` must be the start of the cell of a live ServiceWorkerGlobalScope.
    pub(crate) unsafe fn of(global_scope: *mut c_void) -> ServiceWorkerGlobalScopeRef {
        // SAFETY: Guaranteed by the caller, and a ServiceWorkerGlobalScope keeps its state alive.
        unsafe {
            let core = ServiceWorkerGlobalScopeCore::of(NonNull::new_unchecked(global_scope));
            Gc::from_non_null(core.state().cast())
        }
    }

    pub(crate) fn service_worker(&self) -> ServiceWorkerDescriptor {
        self.service_worker
            .borrow()
            .clone()
            .expect("a service worker is set as its global scope is set up")
    }

    fn registration(&self) -> ServiceWorkerRegistrationSnapshot {
        self.registration
            .borrow()
            .clone()
            .expect("a registration is set as the global scope is set up")
    }

    pub(crate) fn is_active_worker(&self) -> bool {
        self.registration()
            .active_worker
            .is_some_and(|active_worker| active_worker.id == self.service_worker().id)
    }

    fn service_worker_state_changed(&self, id: u64, state: ServiceWorkerState) {
        let mut service_worker = self.service_worker.borrow_mut();
        let mut registration = self.registration.borrow_mut();
        let workers_of_registration = registration.iter_mut().flat_map(|registration| {
            [
                registration.installing_worker.as_mut(),
                registration.waiting_worker.as_mut(),
                registration.active_worker.as_mut(),
            ]
        });
        for descriptor in workers_of_registration.flatten().chain(service_worker.as_mut()) {
            if descriptor.id == id {
                descriptor.state = state;
            }
        }
    }

    fn registration_state_changed(
        &self,
        target: ServiceWorkerRegistrationSlot,
        source: Option<ServiceWorkerDescriptor>,
    ) {
        let mut registration = self.registration.borrow_mut();
        let Some(registration) = registration.as_mut() else {
            return;
        };
        match target {
            ServiceWorkerRegistrationSlot::Installing => registration.installing_worker = source,
            ServiceWorkerRegistrationSlot::Waiting => registration.waiting_worker = source,
            ServiceWorkerRegistrationSlot::Active => registration.active_worker = source,
        }
    }

    // https://w3c.github.io/ServiceWorker/#installation-algorithm
    fn prune_script_resource_map(&self, vm: &Vm) {
        // 13. Let map be registration's installing worker's script resource map.
        let mut map = self.script_resource_map.borrow_mut(vm);

        // 14. Let usedSet be registration's installing worker's set of used scripts.
        let used_set = self.set_of_used_scripts.borrow();

        // 15. For each url of map:
        //     1. If usedSet does not contain url, then remove map[url].
        map.retain(|url, _| used_set.iter().any(|used_url| used_url.as_str() == url));
    }

    // https://w3c.github.io/ServiceWorker/#importscripts
    fn import_scripts_perform_the_fetch_hook(
        this: ServiceWorkerGlobalScopeRef,
        vm: &Vm,
        request: &CppRequest,
        process_custom_fetch_response: CppCell,
    ) {
        // When the importScripts(urls) method is called on a ServiceWorkerGlobalScope object, the user agent must import
        // scripts into worker global scope, given this ServiceWorkerGlobalScope object and urls, and with the following
        // perform the fetch hook steps, given the request request:
        Self::fetch_imported_script(
            this,
            vm,
            request,
            process_custom_fetch_response,
            ImportedScriptKind::Classic,
        );
    }

    // https://w3c.github.io/ServiceWorker/#update-algorithm
    fn module_scripts_perform_the_fetch_hook(
        this: ServiceWorkerGlobalScopeRef,
        vm: &Vm,
        request: &CppRequest,
        is_top_level: bool,
        process_custom_fetch_response: CppCell,
    ) {
        // 7. Switching on job's worker type, run these substeps with the following options:
        //    -> "module"
        //       Fetch a module worker script graph given job's serialized script url, job's client, "serviceworker",
        //       "same-origin", and the to-be-created environment settings object for this service worker.
        //    To perform the fetch hook given request, run the following steps:
        // NB: The Hub fetched the worker's script, with the steps of the hook for it. The module scripts that the
        //     script imports are fetched here.
        // AD-HOC: Their requests have no `Service-Worker` header, matching other engines.
        //         https://github.com/w3c/ServiceWorker/issues/1574
        if is_top_level {
            let resource = this.module_script_resource.borrow().clone();
            let resource = resource.expect("a module worker's script is set before its graph is fetched");
            run_process_custom_fetch_response(&process_custom_fetch_response, &resource.response, Some(&resource.body));
            return;
        }
        Self::fetch_imported_script(
            this,
            vm,
            request,
            process_custom_fetch_response,
            ImportedScriptKind::Module,
        );
    }

    // https://w3c.github.io/ServiceWorker/#importscripts
    // AD-HOC: The module scripts that a module worker's script imports go through these steps too, so that they are in
    //         the worker's script resource map.
    fn fetch_imported_script(
        this: ServiceWorkerGlobalScopeRef,
        vm: &Vm,
        request: &CppRequest,
        process_custom_fetch_response: CppCell,
        kind: ImportedScriptKind,
    ) {
        // 1. Let serviceWorker be request's client's global object's service worker.
        let service_worker = this.service_worker();

        // 2. Let map be serviceWorker's script resource map.
        // 3. Let url be request's url.
        let url = request.parsed_url();
        let resource = this.script_resource_map.borrow().get(url.as_str()).cloned();

        // 4. If serviceWorker's state is not "parsed" or "installing":
        if !matches!(
            service_worker.state,
            ServiceWorkerState::Parsed | ServiceWorkerState::Installing
        ) {
            // 1. Return map[url] if it exists and a network error otherwise.
            if let Some(resource) = resource {
                run_process_custom_fetch_response(
                    &process_custom_fetch_response,
                    &resource.response,
                    Some(&resource.body),
                );
            } else {
                run_process_custom_fetch_response(
                    &process_custom_fetch_response,
                    &network_error("The service worker has no stored script for this URL"),
                    None,
                );
            }
            return;
        }

        // 5. If map[url] exists:
        if let Some(resource) = resource {
            // 1. Append url to serviceWorker's set of used scripts.
            // NB: The Hub prunes the map that it holds by the set, so it is told of each script that is used.
            if this.set_of_used_scripts.borrow_mut().insert(url.clone()) {
                let page_client = this.worker_global_scope.page().client();
                page_client.page_did_use_service_worker_script(&url);
            }

            // 2. Return map[url].
            run_process_custom_fetch_response(&process_custom_fetch_response, &resource.response, Some(&resource.body));
            return;
        }

        // 6. Let registration be serviceWorker's containing service worker registration.
        let registration = this.registration();

        // 7. Set request's service-workers mode to "none".
        request.set_service_workers_mode(ServiceWorkersMode::None);

        // 8. Set request's cache mode to "no-cache" if any of the following are true:
        //    - registration's update via cache mode is "none".
        //    - The current global object's force bypass cache for import scripts flag is set.
        //    - registration is stale.
        // https://w3c.github.io/ServiceWorker/#update-algorithm
        // 7.2. Set request's cache mode to "no-cache" if any of the following are true:
        //      - registration's update via cache mode is not "all".
        //      - job's force bypass cache flag is set.
        //      - newestWorker is not null and registration is stale.
        // NB: The second set of conditions is that of the hook that a module script is fetched with.
        let bypasses_cache_for_update_via_cache_mode = match kind {
            ImportedScriptKind::Classic => registration.update_via_cache == ServiceWorkerUpdateViaCache::None,
            ImportedScriptKind::Module => registration.update_via_cache != ServiceWorkerUpdateViaCache::All,
        };
        if bypasses_cache_for_update_via_cache_mode
            || this.force_bypass_cache_for_import_scripts.get()
            || this.registration_is_stale.get()
        {
            request.set_cache_mode(CacheMode::NoCache);
        }

        // 9. Let response be the result of fetching request.
        // NB: importScripts() pauses the event loop until the response comes.
        let (body_intent, use_parallel_queue) = match kind {
            ImportedScriptKind::Classic => (BodyIntent::SyncAccumulate, UseParallelQueue::Yes),
            ImportedScriptKind::Module => (BodyIntent::ConsumeForCallback, UseParallelQueue::No),
        };
        let algorithms = FetchAlgorithms {
            body_intent,
            process_response: None,
            process_response_consume_body: Some(ProcessResponseConsumeBodySteps::new(
                vm,
                ProcessImportedScriptResponse {
                    global_scope: this,
                    url,
                    process_custom_fetch_response,
                    kind,
                },
            )),
        };
        fetch(
            &this.worker_global_scope.relevant_settings_object(),
            request,
            &algorithms,
            use_parallel_queue,
        );
    }
}

#[derive(Trace)]
struct ProcessImportedScriptResponse {
    global_scope: ServiceWorkerGlobalScopeRef,
    #[gc(untraced)]
    url: Url,
    process_custom_fetch_response: CppCell,
    #[gc(untraced)]
    kind: ImportedScriptKind,
}

impl ProcessResponseConsumeBody for ProcessImportedScriptResponse {
    // https://w3c.github.io/ServiceWorker/#importscripts
    fn process_response(&self, vm: &Vm, response: &CppResponseView, body_bytes: BodyBytes<'_>) {
        let page_client = self.global_scope.worker_global_scope.page().client();
        let fields = response.describe_without_body();

        // 10. If response's cache state is not "local", set registration's last update check time to the current time.
        // NB: The Hub holds the registration. A registration that was checked this moment is not stale.
        if fields.cache_state != Some(CacheState::Local) {
            self.global_scope.registration_is_stale.set(false);
            page_client.page_did_fetch_imported_service_worker_script_from_network();
        }

        // 11. If response's unsafe response is a bad import script response, then return a network error.
        let body = match body_bytes {
            BodyBytes::ByteSequence(body) if !is_a_bad_import_script_response(fields.unsafe_response(), self.kind) => {
                body
            }
            _ => {
                run_process_custom_fetch_response(
                    &self.process_custom_fetch_response,
                    &network_error("The imported script is a bad import script response"),
                    None,
                );
                return;
            }
        };

        // 12. Set map[url] to response.
        // NB: The Hub holds the worker's script resource map, so it is told of the script.
        self.global_scope.script_resource_map.borrow_mut(vm).insert(
            self.url.as_str().to_owned(),
            ScriptResource {
                response: response.clone(),
                body: CppImmutableBytes::from_lent(body),
            },
        );
        page_client.page_did_import_service_worker_script(&self.url, response, body);

        // 13. Append url to serviceWorker's set of used scripts.
        self.global_scope
            .set_of_used_scripts
            .borrow_mut()
            .insert(self.url.clone());

        // 14. Set serviceWorker's classic scripts imported flag.
        // NB: The Hub holds the scripts that the worker imported, so it has no need of the flag.

        // 15. Return response.
        run_process_custom_fetch_response(&self.process_custom_fetch_response, response, Some(body));
    }
}

fn run_process_custom_fetch_response(
    process_custom_fetch_response: &CppCell,
    response: &CppResponseView,
    body: Option<&ImmutableBytes>,
) {
    // SAFETY: The cell is that of a live HTML::ProcessCustomFetchResponse, and the response is live.
    unsafe {
        web_service_worker_run_process_custom_fetch_response(
            process_custom_fetch_response.as_ptr(),
            response.as_ptr(),
            body,
        );
    }
}

fn network_error(message: &str) -> CppResponseView {
    CppResponseView::materialize(&InfrastructureResponse::network_error(message.to_owned()))
}

// https://w3c.github.io/ServiceWorker/#dfn-bad-import-script-response
fn is_a_bad_import_script_response(response: &ResponseFields, kind: ImportedScriptKind) -> bool {
    // A bad import script response is a response for which any of the following conditions are met:
    // - response's type is "error"
    // - response's status is not an ok status
    // - The result of extracting a MIME type from response's header list is not a JavaScript MIME type
    if response.r#type == ResponseType::Error || !is_ok_status(response.status) {
        return true;
    }

    // AD-HOC: A module script can import a module that is not JavaScript. The steps that fetch a module script check
    //         the MIME type against the type of the module.
    if kind == ImportedScriptKind::Module {
        return false;
    }
    extract_mime_type(&*response.header_list.borrow()).is_none_or(|mime_type| !mime_type.essence().is_javascript())
}

/// The ServiceWorkerGlobalScope that the event target is.
pub(crate) fn service_worker_global_scope(this: &DomEventTarget) -> ServiceWorkerGlobalScopeRef {
    assert!(this.has_flag(EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE));
    // SAFETY: The event target is a live ServiceWorkerGlobalScope.
    unsafe { ServiceWorkerGlobalScope::of(global_scope_cell(this)) }
}

pub(crate) fn create_import_scripts_perform_the_fetch_hook(global_scope: ServiceWorkerGlobalScopeRef) -> CppCell {
    // SAFETY: LibWeb returns a live hook.
    unsafe {
        CppCell::from_raw(web_service_worker_create_import_scripts_perform_the_fetch_hook(
            global_scope.as_non_null().cast(),
        ))
    }
}

/// https://cookiestore.spec.whatwg.org/#dom-serviceworkerglobalscope-cookiestore
pub(crate) fn cookie_store(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The cookieStore getter steps are to return this’s associated CookieStore.
    wrapped_global_scope_object(this, cx, |objects| &objects.cookie_store, CookieStore::create)
}

/// https://w3c.github.io/ServiceWorker/#service-worker-global-scope-clients
pub(crate) fn clients(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The clients getter steps are to return the Clients object that is associated with this.
    wrapped_global_scope_object(this, cx, |objects| &objects.service_worker_clients, Clients::create)
}

/// https://w3c.github.io/ServiceWorker/#service-worker-global-scope-registration
pub(crate) fn registration(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The registration getter steps are to return the result of getting the service worker registration object
    // representing this's service worker's containing service worker registration in this's relevant settings object.
    let realm = relevant_settings_object_of(this).realm();
    let registration = service_worker_global_scope(this).registration();
    let object = get_the_service_worker_registration_object(cx.vm(), realm, &registration);
    Ok(Value::from_object(wrap(cx, object)))
}

/// https://w3c.github.io/ServiceWorker/#service-worker-global-scope-serviceworker
pub(crate) fn service_worker(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The serviceWorker getter steps are to return the result of getting the service worker object that represents
    // this's service worker in this's relevant settings object.
    let realm = relevant_settings_object_of(this).realm();
    let service_worker = service_worker_global_scope(this).service_worker();
    let object = get_the_service_worker_object(cx.vm(), realm, &service_worker);
    Ok(Value::from_object(wrap(cx, object)))
}

/// https://w3c.github.io/ServiceWorker/#dom-serviceworkerglobalscope-skipwaiting
pub(crate) fn skip_waiting<'w>(
    this: &DomEventTarget,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Promise<'w>> {
    // NOTE: The skipWaiting() method allows this service worker to progress from the registration's waiting position to
    //       active even while service worker clients are using the registration.

    // 1. Let promise be a new promise.
    let settings_object = relevant_settings_object_of(this);
    let promise = StoredPromise::create(cx.vm(), settings_object.realm());

    // 2. Run the following substeps in parallel:
    //    1. Set service worker's skip waiting flag.
    //    2. Invoke Try Activate with service worker's containing service worker registration.
    // NB: The Hub runs the substeps, and service_worker_skip_waiting_finished() resolves the promise.
    let callback = add_pending_request(cx.vm(), promise, ServiceWorkerRequestKind::SkipWaiting);
    // SAFETY: The settings object and the callback are live.
    unsafe { web_service_worker_skip_waiting(settings_object.as_ptr(), callback.as_non_null().cast()) };

    // 3. Return promise.
    Ok(promise.load(cx))
}

// https://w3c.github.io/ServiceWorker/#dom-serviceworkerglobalscope-skipwaiting
pub(crate) fn service_worker_skip_waiting_finished(vm: &Vm, request: PendingRequestRef) {
    // 2.3. Queue a task on service worker's responsible event loop, to resolve promise with undefined.
    let promise = request.promise;
    queue_a_global_task(
        vm,
        promise.realm().global_object(),
        TaskSource::Unspecified,
        promise,
        |vm, promise| {
            with_temporary_execution_context_and_callbacks(promise.realm(), || {
                promise.resolve(vm, world::Value::UNDEFINED);
            });
        },
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn web_service_worker_global_scope_create(
    global_scope: &LentCppCell<cpp_class::EventTarget>,
    worker_global_scope: WorkerGlobalScopeRef,
) -> ServiceWorkerGlobalScopeRef {
    SERVICE_WORKER_GLOBAL_SCOPE_CLASS.allocate(global_scope.vm(), |_| ServiceWorkerGlobalScope {
        worker_global_scope,
        service_worker: RefCell::new(None),
        registration: RefCell::new(None),
        script_resource_map: GcRefCell::new(HashMap::new()),
        module_script_resource: GcRefCell::new(None),
        set_of_used_scripts: RefCell::new(HashSet::new()),
        force_bypass_cache_for_import_scripts: Cell::new(false),
        registration_is_stale: Cell::new(false),
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_service_worker_global_scope_set_service_worker(
    global_scope: ServiceWorkerGlobalScopeRef,
    service_worker: &FfiServiceWorkerDescriptor<'_>,
) {
    *global_scope.service_worker.borrow_mut() = descriptor_from_abi(service_worker);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_service_worker_global_scope_set_registration(
    global_scope: ServiceWorkerGlobalScopeRef,
    registration: &FfiServiceWorkerRegistrationSnapshot<'_>,
) {
    *global_scope.registration.borrow_mut() = Some(snapshot_from_abi(registration));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_service_worker_global_scope_service_worker_state_changed(
    global_scope: ServiceWorkerGlobalScopeRef,
    id: u64,
    state: u8,
) {
    let state = ServiceWorkerState::from_u8(state).expect("C++ passes a ServiceWorkerState");
    global_scope.service_worker_state_changed(id, state);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_service_worker_global_scope_registration_state_changed(
    global_scope: ServiceWorkerGlobalScopeRef,
    target: u8,
    source: &FfiServiceWorkerDescriptor<'_>,
) {
    let target = ServiceWorkerRegistrationSlot::from_u8(target).expect("C++ passes a ServiceWorkerRegistrationSlot");
    global_scope.registration_state_changed(target, descriptor_from_abi(source));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_service_worker_global_scope_registration_update_via_cache_changed(
    global_scope: ServiceWorkerGlobalScopeRef,
    update_via_cache: u8,
) {
    let update_via_cache =
        ServiceWorkerUpdateViaCache::from_u8(update_via_cache).expect("C++ passes a ServiceWorkerUpdateViaCache");
    if let Some(registration) = global_scope.registration.borrow_mut().as_mut() {
        registration.update_via_cache = update_via_cache;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_service_worker_global_scope_prune_script_resource_map(global_scope: ServiceWorkerGlobalScopeRef) {
    global_scope.prune_script_resource_map(Vm::of_this_thread());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_service_worker_global_scope_set_force_bypass_cache_for_import_scripts(
    global_scope: ServiceWorkerGlobalScopeRef,
    force_bypass_cache_for_import_scripts: bool,
) {
    global_scope
        .force_bypass_cache_for_import_scripts
        .set(force_bypass_cache_for_import_scripts);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_service_worker_global_scope_set_registration_is_stale(
    global_scope: ServiceWorkerGlobalScopeRef,
    registration_is_stale: bool,
) {
    global_scope.registration_is_stale.set(registration_is_stale);
}

/// # Safety
///
/// `url` must be a valid URL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_service_worker_global_scope_set_imported_script_resource(
    global_scope: ServiceWorkerGlobalScopeRef,
    url: &RustUrl,
    response: &LentCppCell<cpp_class::ResponseView>,
    body: &ImmutableBytes,
) {
    // SAFETY: Guaranteed by the caller.
    let url = unsafe { url.to_url() };
    let resource = ScriptResource {
        response: CppResponseView::from_lent(response),
        body: CppImmutableBytes::from_lent(body),
    };
    global_scope
        .script_resource_map
        .borrow_mut(response.vm())
        .insert(url.as_str().to_owned(), resource);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_service_worker_global_scope_set_module_script_resource(
    global_scope: ServiceWorkerGlobalScopeRef,
    response: &LentCppCell<cpp_class::ResponseView>,
    body: &ImmutableBytes,
) {
    let resource = ScriptResource {
        response: CppResponseView::from_lent(response),
        body: CppImmutableBytes::from_lent(body),
    };
    *global_scope.module_script_resource.borrow_mut(response.vm()) = Some(resource);
}

/// # Safety
///
/// `request` must be a request that LibWeb hands over a reference to, and `process_custom_fetch_response` the cell of
/// an HTML::ProcessCustomFetchResponse.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_service_worker_global_scope_import_scripts_perform_the_fetch_hook(
    global_scope: ServiceWorkerGlobalScopeRef,
    request: NonNull<c_void>,
    process_custom_fetch_response: &LentCppCell<cpp_class::Cell>,
) {
    // SAFETY: Guaranteed by the caller.
    let request = unsafe { CppRequest::adopt(request.as_ptr()) };
    ServiceWorkerGlobalScope::import_scripts_perform_the_fetch_hook(
        global_scope,
        process_custom_fetch_response.vm(),
        &request,
        CppCell::from_lent(process_custom_fetch_response),
    );
}

/// # Safety
///
/// `request` must be a request that LibWeb hands over a reference to, and `process_custom_fetch_response` the cell of
/// an HTML::ProcessCustomFetchResponse.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_service_worker_global_scope_module_scripts_perform_the_fetch_hook(
    global_scope: ServiceWorkerGlobalScopeRef,
    request: NonNull<c_void>,
    is_top_level: bool,
    process_custom_fetch_response: &LentCppCell<cpp_class::Cell>,
) {
    // SAFETY: Guaranteed by the caller.
    let request = unsafe { CppRequest::adopt(request.as_ptr()) };
    ServiceWorkerGlobalScope::module_scripts_perform_the_fetch_hook(
        global_scope,
        process_custom_fetch_response.vm(),
        &request,
        is_top_level,
        CppCell::from_lent(process_custom_fetch_response),
    );
}
