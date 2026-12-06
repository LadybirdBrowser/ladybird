/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ServiceWorkerContainer, https://w3c.github.io/ServiceWorker/#serviceworkercontainer-interface
//!
//! The service worker registrations and the jobs that change them stay in C++, which the steps here hand the origin of
//! a storage key to.

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    Array, Gc, GcWeak, IntegrityLevel, MarkedVec, Must, Object, PromiseCapability, Realm, Trace, Value, Vm,
};
use liburl_rust::{BasicParseOptions, FfiOrigin, RustUrl, Url, basic_parse};

use super::service_worker::ServiceWorker;
use super::service_worker_registration::{ServiceWorkerRegistration, ServiceWorkerUpdateViaCache};
use crate::bindings::conversions::UsvString;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{
    Ref, Wrappable, allocate, cell_from_abi, cell_into_abi, with_temporary_execution_context_and_callbacks, wrap,
};
use crate::bindings::promise::{
    TaskSource, WebIdlPromise, create_promise, deferred_invoke, promise_realm, queue_a_task,
    reject_promise_with_exception, resolve_promise,
};
use crate::bindings::realm_data::{WrapperWorld, wrapper_world_of};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::html::worker::WorkerType;
use crate::storage_api::storage_key::{StorageKey, obtain_a_storage_key};
use crate::trusted_types::trusted_script_url::TrustedScriptURLOrUSVString;
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string,
};

unsafe extern "C" {
    /// The ServiceWorkerRegistration object in the relevant settings object of the promise that represents the result
    /// of Match Service Worker Registration given the storage key and the URL, or null where there is none, or where
    /// it has no active worker and one is required.
    fn web_service_worker_match_registration_object(
        storage_key_origin: &FfiOrigin,
        url: &RustUrl,
        promise: *mut c_void,
        require_active_worker: bool,
    ) -> *mut c_void;
    /// Calls back with the ServiceWorkerRegistration object in the relevant settings object of the promise for each
    /// registration of the registration map whose storage key equals the storage key.
    fn web_service_worker_for_each_registration_object(
        storage_key_origin: &FfiOrigin,
        promise: *mut c_void,
        registration_objects: *mut c_void,
        on_registration_object: unsafe extern "C" fn(*mut c_void, *mut c_void),
    );
    /// Steps 11 to 15 of Start Register.
    fn web_service_worker_schedule_register_job(
        storage_key_origin: &FfiOrigin,
        scope_url: &RustUrl,
        script_url: &RustUrl,
        promise: *mut c_void,
        client: *mut c_void,
        referrer: &RustUrl,
        worker_type: WorkerType,
        update_via_cache: ServiceWorkerUpdateViaCache,
    );
}

/// The ServiceWorkerRegistration object in the promise's relevant settings object that represents the registration
/// that Match Service Worker Registration gives for the storage key and the URL.
fn match_registration_object(
    storage_key: &StorageKey,
    url: &Url,
    promise: WebIdlPromise,
    active_worker: ActiveWorker,
) -> Option<Ref<ServiceWorkerRegistration>> {
    let registration_object = FfiOrigin::with_origin(&storage_key.origin, |origin| {
        // SAFETY: The promise is live, and the origin and the URL are lent for the call.
        unsafe {
            web_service_worker_match_registration_object(
                origin,
                &RustUrl::from_url(url),
                promise.as_ptr().cast(),
                matches!(active_worker, ActiveWorker::Required),
            )
        }
    });
    (!registration_object.is_null())
        // SAFETY: LibWeb returns the live cell of a ServiceWorkerRegistration.
        .then(|| unsafe { cell_from_abi::<ServiceWorkerRegistration>(registration_object) })
}

unsafe extern "C" fn on_registration_object(registration_objects: *mut c_void, registration_object: *mut c_void) {
    // SAFETY: The list is that of the caller, and LibWeb passes the live cell of a ServiceWorkerRegistration.
    unsafe {
        (*registration_objects.cast::<MarkedVec<'_, Ref<ServiceWorkerRegistration>>>()).push(cell_from_abi::<
            ServiceWorkerRegistration,
        >(
            registration_object
        ));
    }
}

/// What the steps that getRegistration() runs in parallel capture.
#[derive(Clone, Trace)]
struct RegistrationLookup {
    promise: WebIdlPromise,
    #[gc(untraced = "a storage key holds no cells")]
    storage_key: StorageKey,
    #[gc(untraced = "a URL holds no cells")]
    client_url: Url,
}

/// What the steps that getRegistrations() runs in parallel capture.
#[derive(Clone, Trace)]
struct RegistrationsLookup {
    promise: WebIdlPromise,
    #[gc(untraced = "a storage key holds no cells")]
    client_storage_key: StorageKey,
}

/// Whether Match Service Worker Registration only counts a registration with an active worker.
#[derive(Clone, Copy)]
enum ActiveWorker {
    Required,
    Optional,
}

/// Resolves the promise with the registration object, in the promise's relevant realm.
fn resolve_with_registration_object(
    vm: &Vm,
    promise: WebIdlPromise,
    registration_object: Ref<ServiceWorkerRegistration>,
) {
    let realm = promise_realm(promise);
    let wrapper = wrap(&CallContext::new(vm, realm), registration_object);
    resolve_promise(vm, promise, Value::from_object(wrapper));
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
    // https://w3c.github.io/ServiceWorker/#serviceworkercontainer-service-worker-client
    service_worker_client: CppEnvironmentSettingsObject,
    // https://w3c.github.io/ServiceWorker/#serviceworkercontainer-ready-promise
    // NB: There is a ready promise for each wrapper world that asked for one, which this does not keep alive.
    #[gc(untraced = "the references are weak")]
    ready_promises: RefCell<Vec<(WrapperWorld, GcWeak<PromiseCapability>)>>,
}

impl Wrappable for ServiceWorkerContainer {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.service_worker_client.realm())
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

fn has_invalid_path_segment(url: &Url) -> bool {
    url.path_segments().any(|segment| {
        let segment = segment.as_bytes();
        segment
            .windows(3)
            .any(|window| window.eq_ignore_ascii_case(b"%2f") || window.eq_ignore_ascii_case(b"%5c"))
    })
}

fn is_http_or_https(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

impl ServiceWorkerContainer {
    pub(crate) fn create(vm: &Vm, service_worker_client: CppEnvironmentSettingsObject) -> Ref<Self> {
        let container = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            service_worker_client,
            ready_promises: RefCell::new(Vec::new()),
        });
        container.event_target.set_owner(container);
        container
    }

    // https://w3c.github.io/ServiceWorker/#navigator-service-worker-controller
    pub(crate) fn controller(&self, _: &mut CallContext) -> WebIdlResult<Option<Ref<ServiceWorker>>> {
        // 1. Let client be this's service worker client.
        // 2. If client's active service worker is null, then return null.
        // FIXME: Track the active service worker of a service worker client, and do the rest of these steps. Until
        //        then, no client has one.
        // 3. Return the result of getting the service worker object that represents client's active service worker
        //    in this's relevant settings object.
        Ok(None)
    }

    // https://w3c.github.io/ServiceWorker/#navigator-service-worker-ready
    pub(crate) fn ready(&self, cx: &mut CallContext) -> WebIdlResult<WebIdlPromise> {
        let vm = cx.vm();
        // NB: The ready promise of a wrapper world is of the realm of the call.
        let realm = cx.realm();
        let wrapper_world = wrapper_world_of(vm, realm);

        // 1. If this’s ready promise is null, then set this’s ready promise to a new promise.
        let cached = self
            .ready_promises
            .borrow()
            .iter()
            .find(|(world, _)| *world == wrapper_world)
            .and_then(|(_, promise)| promise.get());
        if let Some(ready_promise) = cached {
            return Ok(ready_promise);
        }
        let ready_promise = create_promise(vm, realm);
        {
            let mut ready_promises = self.ready_promises.borrow_mut();
            ready_promises.retain(|(world, promise)| *world != wrapper_world && promise.get().is_some());
            ready_promises.push((wrapper_world, GcWeak::new(vm.heap(), ready_promise)));
        }

        // 2. Let readyPromise be this’s ready promise.
        // 3. If readyPromise is pending, run the following substeps in parallel:
        deferred_invoke(
            vm,
            (self.service_worker_client.clone(), ready_promise),
            |vm, (client, ready_promise)| {
                // 1. Let client be this’s service worker client.
                // 2. Let storage key be the result of running obtain a storage key given client.
                let Some(storage_key) = obtain_a_storage_key(&client) else {
                    // AD-HOC: Spec doesn't say what to do here, but we can't continue without a storage key.
                    return;
                };

                // 3. Let registration be the result of running Match Service Worker Registration given storage key
                //    and client’s creation URL.
                // 4. If registration is not null, and registration’s active worker is not null, queue a task on
                //    readyPromise’s relevant settings object’s responsible event loop, using the DOM manipulation task
                //    source, to resolve readyPromise with the result of getting the service worker registration object
                //    that represents registration in readyPromise’s relevant settings object.
                let registration_object = match_registration_object(
                    &storage_key,
                    &client.creation_url(),
                    ready_promise,
                    ActiveWorker::Required,
                );
                if let Some(registration_object) = registration_object {
                    queue_a_task(
                        vm,
                        TaskSource::DOMManipulation,
                        (ready_promise, registration_object),
                        |vm, (ready_promise, registration_object)| {
                            with_temporary_execution_context_and_callbacks(promise_realm(ready_promise), || {
                                resolve_with_registration_object(vm, ready_promise, registration_object);
                            });
                        },
                    );
                }
                // NOTE: The returned ready promise will never reject. If it does not resolve in this algorithm, it
                //       will eventually resolve when a matching service worker registration is registered and its
                //       active worker is set. (See the relevant Activate algorithm step.)
            },
        );

        // 4. Return readyPromise.
        Ok(ready_promise)
    }

    // https://w3c.github.io/ServiceWorker/#navigator-service-worker-register
    pub(crate) fn register(
        &self,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        script_url: TrustedScriptURLOrUSVString,
        options: RegistrationOptions,
    ) -> WebIdlResult<()> {
        // NOTE: The register(scriptURL, options) method creates or updates a service worker registration for the
        //       given scope url. If successful, a service worker registration ties the provided scriptURL to a scope
        //       url, which is subsequently used for navigation matching.

        // 2. Set scriptURL to the result of invoking Get Trusted Type compliant string with TrustedScriptURL, this's
        //    relevant global object, scriptURL, "ServiceWorkerContainer register", and "script".
        // NB: An exception rejects p, which the bindings made in this's relevant realm.
        let compliant_script_url = match get_trusted_type_compliant_string(
            cx.vm(),
            TrustedTypeName::TrustedScriptURL,
            self.service_worker_client.global_object(),
            &TrustedTypeOrString::from(script_url),
            &Utf16String::from_utf8("ServiceWorkerContainer register"),
            &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
        ) {
            Ok(compliant_script_url) => compliant_script_url,
            Err(exception) => {
                reject_promise_with_exception(cx.vm(), promise, exception);
                return Ok(());
            }
        };

        // 3. Let client be this's service worker client.
        let client = &self.service_worker_client;

        // 4. Let scriptURL be the result of parsing scriptURL with this's relevant settings object’s API base URL.
        let script_url = client.parse_url(&compliant_script_url);

        // 5. Let scopeURL be null.
        // 6. If options["scope"] exists, set scopeURL to the result of parsing options["scope"] with this's relevant
        //    settings object’s API base URL.
        let scope_url = options.scope.map(|scope| client.parse_url(&scope.into()));

        // 7. Invoke Start Register with scopeURL, scriptURL, p, client, client’s creation URL, options["type"], and
        //    options["updateViaCache"].
        self.start_register(
            cx.vm(),
            scope_url,
            script_url,
            promise,
            &client.creation_url(),
            options.r#type,
            options.update_via_cache,
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#navigator-service-worker-getRegistration
    pub(crate) fn get_registration(
        &self,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        client_url: UsvString,
    ) -> WebIdlResult<()> {
        // NB: Each early return rejects promise, which the bindings made in this's relevant realm.
        let vm = cx.vm();
        let reject = |exception| {
            reject_promise_with_exception(vm, promise, exception);
            Ok(())
        };

        // 1. Let client be this's service worker client.
        let client = &self.service_worker_client;

        // 2. Let storage key be the result of running obtain a storage key given client.
        // FIXME: Ad-Hoc. Spec should handle this failure.
        let Some(storage_key) = obtain_a_storage_key(client) else {
            return reject(Exception::TypeError(Utf16String::from_utf8(
                "Failed to obtain a storage key",
            )));
        };

        // 3. Let clientURL be the result of parsing clientURL with this's relevant settings object’s API base URL.
        // 4. If clientURL is failure, return a promise rejected with a TypeError.
        let Some(mut client_url) = client.parse_url(&client_url.into()) else {
            return reject(Exception::TypeError(Utf16String::from_utf8(
                "clientURL is not a valid URL",
            )));
        };

        // 5. Set clientURL’s fragment to null.
        client_url.set_fragment(None);

        // 6. If the origin of clientURL is not client’s origin, return a promise rejected with a "SecurityError"
        //    DOMException.
        if !client_url.origin().is_same_origin(&client.origin()) {
            return reject(Exception::Dom(
                "SecurityError",
                Utf16String::from_utf8("clientURL is not the same origin as the client's origin"),
            ));
        }

        // 8. Run the following substeps in parallel:
        let lookup = RegistrationLookup {
            promise,
            storage_key,
            client_url,
        };
        deferred_invoke(vm, lookup, |vm, lookup| {
            let promise = lookup.promise;
            with_temporary_execution_context_and_callbacks(promise_realm(promise), || {
                // 1. Let registration be the result of running Match Service Worker Registration given storage key
                //    and clientURL.
                let registration_object =
                    match_registration_object(&lookup.storage_key, &lookup.client_url, promise, ActiveWorker::Optional);
                match registration_object {
                    // 3. Resolve promise with the result of getting the service worker registration object that
                    //    represents registration in promise’s relevant settings object.
                    Some(registration_object) => resolve_with_registration_object(vm, promise, registration_object),
                    // 2. If registration is null, resolve promise with undefined and abort these steps.
                    None => resolve_promise(vm, promise, Value::UNDEFINED),
                }
            });
        });
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#navigator-service-worker-getRegistrations
    pub(crate) fn get_registrations(&self, cx: &mut CallContext, promise: WebIdlPromise) -> WebIdlResult<()> {
        // 1. Let client be this's service worker client.
        // 2. Let client storage key be the result of running obtain a storage key given client.
        let Some(client_storage_key) = obtain_a_storage_key(&self.service_worker_client) else {
            // NB: This rejects promise, which the bindings made in this's relevant realm.
            reject_promise_with_exception(
                cx.vm(),
                promise,
                Exception::TypeError(Utf16String::from_utf8("Failed to obtain a storage key")),
            );
            return Ok(());
        };

        // 4. Run the following steps in parallel:
        let lookup = RegistrationsLookup {
            promise,
            client_storage_key,
        };
        deferred_invoke(cx.vm(), lookup, |vm, lookup| {
            // 1. Let registrations be a new list.
            // 2. For each (storage key, scope) -> registration of registration map:
            //     1. If storage key equals client storage key, then append registration to registrations.
            let registration_objects: MarkedVec<'_, Ref<ServiceWorkerRegistration>> = MarkedVec::new(vm);
            FfiOrigin::with_origin(&lookup.client_storage_key.origin, |origin| {
                // SAFETY: The promise and the list are live, and the origin is lent for the call.
                unsafe {
                    web_service_worker_for_each_registration_object(
                        origin,
                        lookup.promise.as_ptr().cast(),
                        (&raw const registration_objects).cast_mut().cast(),
                        on_registration_object,
                    );
                }
            });

            // NB: The frozen array of step 3 below is made here, where the registration objects are rooted, rather
            //     than in the task. Nothing can see it before the task resolves promise with it.
            let realm = promise_realm(lookup.promise);
            let cx = CallContext::new(vm, realm);
            let values = MarkedVec::with_capacity(vm, registration_objects.len());
            for registration_object in
                (0..registration_objects.len()).filter_map(|index| registration_objects.get(index))
            {
                values.push(Value::from_object(wrap(&cx, registration_object)));
            }
            let array = Array::create_from_list(vm, realm, &values);
            array.set_integrity_level(vm, IntegrityLevel::Frozen).must();

            // 3. Queue a task on promise's relevant settings object's responsible event loop, using the DOM
            //    manipulation task source, to run the following steps:
            queue_a_task(
                vm,
                TaskSource::DOMManipulation,
                (lookup.promise, array),
                |vm, (promise, array)| {
                    with_temporary_execution_context_and_callbacks(promise_realm(promise), || {
                        // 3. Resolve promise with a new frozen array of registrationObjects in promise's relevant
                        //    Realm.
                        resolve_promise(vm, promise, Value::from_object(array.upcast::<Object>()));
                    });
                },
            );
        });
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#start-register-algorithm
    #[expect(clippy::too_many_arguments, reason = "the algorithm takes these arguments")]
    fn start_register(
        &self,
        vm: &Vm,
        scope_url: Option<Option<Url>>,
        script_url: Option<Url>,
        promise: WebIdlPromise,
        referrer: &Url,
        worker_type: WorkerType,
        update_via_cache: ServiceWorkerUpdateViaCache,
    ) {
        let reject = |message: &str| {
            reject_promise_with_exception(vm, promise, Exception::TypeError(Utf16String::from_utf8(message)));
        };

        // 1. If scriptURL is failure, reject promise with a TypeError and abort these steps.
        let Some(mut script_url) = script_url else {
            return reject("scriptURL is not a valid URL");
        };

        // 2. Set scriptURL’s fragment to null.
        // NOTE: The user agent does not store the fragment of the script’s url. This means that the fragment does not
        //       have an effect on identifying service workers.
        script_url.set_fragment(None);

        // 3. If scriptURL’s scheme is not one of "http" and "https", reject promise with a TypeError and abort these
        //    steps.
        if !is_http_or_https(&script_url) {
            return reject("scriptURL must have a scheme of 'http' or 'https'");
        }

        // 4. If any of the strings in scriptURL’s path contains either ASCII case-insensitive "%2f" or ASCII
        //    case-insensitive "%5c", reject promise with a TypeError and abort these steps.
        if has_invalid_path_segment(&script_url) {
            return reject("scriptURL path must not contain '%2f' or '%5c'");
        }

        // 5. If scopeURL is null, set scopeURL to the result of parsing the string "./" with scriptURL.
        // NOTE: The scope url for the registration is set to the location of the service worker script by default.
        let scope_url = match scope_url {
            Some(scope_url) => scope_url,
            None => basic_parse("./", BasicParseOptions::new().base_url(&script_url)),
        };

        // 6. If scopeURL is failure, reject promise with a TypeError and abort these steps.
        let Some(mut scope_url) = scope_url else {
            return reject("scopeURL is not a valid URL");
        };

        // 7. Set scopeURL’s fragment to null.
        // NOTE: The user agent does not store the fragment of the scope url. This means that the fragment does not
        //       have an effect on identifying service worker registrations.
        scope_url.set_fragment(None);

        // 8. If scopeURL’s scheme is not one of "http" and "https", reject promise with a TypeError and abort these
        //    steps.
        if !is_http_or_https(&scope_url) {
            return reject("scopeURL must have a scheme of 'http' or 'https'");
        }

        // 9. If any of the strings in scopeURL’s path contains either ASCII case-insensitive "%2f" or ASCII
        //    case-insensitive "%5c", reject promise with a TypeError and abort these steps.
        if has_invalid_path_segment(&scope_url) {
            return reject("scopeURL path must not contain '%2f' or '%5c'");
        }

        // 10. Let storage key be the result of running obtain a storage key given client.
        // FIXME: Ad-Hoc. Spec should handle this failure here, or earlier.
        let Some(storage_key) = obtain_a_storage_key(&self.service_worker_client) else {
            return reject("Failed to obtain a storage key");
        };

        // 11. Let job be the result of running Create Job with register, storage key, scopeURL, scriptURL, promise,
        //     and client.
        // 12. Set job’s worker type to workerType.
        // 13. Set job’s update via cache to updateViaCache.
        // 14. Set job’s referrer to referrer.
        // 15. Invoke Schedule Job with job.
        FfiOrigin::with_origin(&storage_key.origin, |origin| {
            // SAFETY: The promise and the settings object are live, and the origin and the URLs are lent for the call.
            unsafe {
                web_service_worker_schedule_register_job(
                    origin,
                    &RustUrl::from_url(&scope_url),
                    &RustUrl::from_url(&script_url),
                    promise.as_ptr().cast(),
                    self.service_worker_client.as_ptr(),
                    &RustUrl::from_url(referrer),
                    worker_type,
                    update_via_cache,
                );
            }
        });
    }
}

/// A new ServiceWorkerContainer whose service worker client is the environment settings object.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_container_create(service_worker_client: *mut c_void) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: LibWeb passes a live environment settings object.
    let service_worker_client = unsafe { CppEnvironmentSettingsObject::from_raw(service_worker_client) };
    cell_into_abi(ServiceWorkerContainer::create(vm, service_worker_client))
}
