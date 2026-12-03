/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Cache, https://w3c.github.io/ServiceWorker/#cache-interface

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    Array, EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, JSObject, MarkedVec, Object, PropertyKey,
    RawNativeFunctionResult, Realm, Trace, Value, Vm, object_from_abi,
};

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::interface::{
    Ref, Wrappable, cell_from_abi, cell_into_abi, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::{
    TaskSource, WebIdlPromise, create_promise, create_resolved_promise, deferred_invoke, exception_value,
    get_promise_for_wait_for_all, promise_from_abi, queue_a_task, react_to_promise, reject_promise,
    reject_promise_with_exception, resolve_promise,
};
use crate::bindings::{CallContext, Exception, MustNotThrow, WebIdlResult};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::requests::CppRequest;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::request::RequestInfo;
use crate::streams::readable_stream::{ReadableStream, is_readable_stream_locked};

unsafe extern "C" {
    fn web_service_worker_request_of(request_object: *mut c_void) -> *mut c_void;
    fn web_service_worker_construct_request(
        vm: *mut c_void,
        realm: *mut c_void,
        request_object: *mut c_void,
        string: usize,
        out_request: *mut *mut c_void,
    ) -> RawNativeFunctionResult;
    fn web_service_worker_request_method_is_get(request: *mut c_void) -> bool;
    fn web_service_worker_request_url_is_http_or_https(request: *mut c_void) -> bool;
    fn web_service_worker_request_urls_equal(query: *mut c_void, cached: *mut c_void, ignore_search: bool) -> bool;
    fn web_service_worker_request_header_values_match(
        request: *mut c_void,
        query: *mut c_void,
        name: ak::Span<'_, u8>,
    ) -> bool;
    fn web_service_worker_request_clone(request: *mut c_void) -> *mut c_void;
    fn web_service_worker_request_opt_out_of_service_workers_if_needed(request: *mut c_void);
    fn web_service_worker_create_request_object(realm: *mut c_void, request: *mut c_void) -> *mut JSObject;
    fn web_service_worker_response_of(response_object: *mut c_void) -> *mut c_void;
    fn web_service_worker_response_clone(realm: *mut c_void, response: *mut c_void) -> *mut c_void;
    fn web_service_worker_response_for_each_vary_header(
        response: *mut c_void,
        context: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>) -> bool,
    ) -> bool;
    fn web_service_worker_response_body_stream(response: *mut c_void) -> *mut c_void;
    fn web_service_worker_read_all_bytes(reader: *mut c_void) -> *mut c_void;
    fn web_service_worker_create_response_object(realm: *mut c_void, response: *mut c_void) -> *mut JSObject;
    fn web_service_worker_fetch(realm: *mut c_void, request: *mut c_void, fetch: *mut c_void) -> *mut c_void;
}

// https://w3c.github.io/ServiceWorker/#dictdef-cachequeryoptions
#[derive(Clone, Copy, Default, Trace)]
pub(crate) struct CacheQueryOptions {
    pub(crate) ignore_search: bool,
    pub(crate) ignore_method: bool,
    pub(crate) ignore_vary: bool,
}

/// The request of a Request object.
fn request_of(request_object: CppInterface) -> CppRequest {
    // SAFETY: The cell is a live Request object, and LibWeb hands over a reference to its request.
    unsafe { CppRequest::adopt(web_service_worker_request_of(request_object.cell().as_ptr())) }
}

/// The associated request of the result of invoking the initial value of Request as constructor with the request info
/// as its argument, or what that throws.
fn construct_request(vm: &Vm, realm: Gc<Realm>, request_info: RequestInfo) -> WebIdlResult<CppRequest> {
    let (request_object, string) = match request_info {
        RequestInfo::Request(request_object) => (request_object.cell().as_ptr(), 0),
        RequestInfo::USVString(string) => (core::ptr::null_mut(), Utf16String::from(string).into_raw()),
    };
    let mut request = core::ptr::null_mut();
    // SAFETY: The realm and the Request object are live, LibWeb adopts the string, and the request outlives the call.
    unsafe {
        web_service_worker_construct_request(
            (vm as *const Vm).cast_mut().cast(),
            realm.as_ptr().cast(),
            request_object,
            string,
            &raw mut request,
        )
    }
    .into_completion()?;
    // SAFETY: LibWeb hands over a reference to the request when it does not throw.
    Ok(unsafe { CppRequest::adopt(request) })
}

fn method_is_get(request: &CppRequest) -> bool {
    // SAFETY: The request is live.
    unsafe { web_service_worker_request_method_is_get(request.as_ptr()) }
}

fn url_is_http_or_https(request: &CppRequest) -> bool {
    // SAFETY: The request is live.
    unsafe { web_service_worker_request_url_is_http_or_https(request.as_ptr()) }
}

/// A copy of the request, https://fetch.spec.whatwg.org/#concept-request-clone
fn clone_request(request: &CppRequest) -> CppRequest {
    // SAFETY: The request is live, and LibWeb hands over a reference to its clone.
    unsafe { CppRequest::adopt(web_service_worker_request_clone(request.as_ptr())) }
}

/// A copy of the response, https://fetch.spec.whatwg.org/#concept-response-clone
fn clone_response(realm: Gc<Realm>, response: &CppResponseView) -> CppResponseView {
    // SAFETY: The realm and the response are live, and LibWeb returns a live clone.
    unsafe {
        CppResponseView::from_raw(web_service_worker_response_clone(
            realm.as_ptr().cast(),
            response.as_ptr(),
        ))
    }
}

/// Runs the callback on each field-value of the Vary headers of the response until it returns false, and says whether
/// it never did.
fn for_each_vary_header<F: FnMut(&[u8]) -> bool>(response: &CppResponseView, mut callback: F) -> bool {
    unsafe extern "C" fn call<F: FnMut(&[u8]) -> bool>(context: *mut c_void, field_value: ak::Span<'_, u8>) -> bool {
        // SAFETY: The context is the callback of the caller, and LibWeb lends the field-value for the call.
        unsafe { (*context.cast::<F>())(field_value.as_slice()) }
    }
    // SAFETY: The response is live, and the callback outlives the call.
    unsafe {
        web_service_worker_response_for_each_vary_header(response.as_ptr(), (&raw mut callback).cast(), call::<F>)
    }
}

/// The stream of the body of the response, if it has a body.
fn body_stream(response: &CppResponseView) -> Option<Ref<ReadableStream>> {
    // SAFETY: The response is live, and LibWeb returns null or the live stream of its body.
    let stream = unsafe { web_service_worker_response_body_stream(response.as_ptr()) };
    // SAFETY: A stream that LibWeb returns is a live ReadableStream.
    (!stream.is_null()).then(|| unsafe { cell_from_abi::<ReadableStream>(stream) })
}

/// Resolves the promise with an array of new Response objects for the responses, whose headers are immutable.
fn resolve_cache_response_list(vm: &Vm, realm: Gc<Realm>, promise: WebIdlPromise, responses: &[CppResponseView]) {
    let response_list = MarkedVec::with_capacity(vm, responses.len());
    for response in responses {
        // SAFETY: The realm and the response are live, and LibWeb returns the wrapper of a new Response object.
        let object = unsafe { web_service_worker_create_response_object(realm.as_ptr().cast(), response.as_ptr()) };
        response_list.push(object_value(object));
    }
    let array = Array::create_from_list(vm, realm, &response_list);
    resolve_promise(vm, promise, Value::from_object(array.upcast::<Object>()));
}

/// Resolves the promise with an array of new Request objects for the requests, whose headers are immutable.
fn resolve_cache_request_list(vm: &Vm, realm: Gc<Realm>, promise: WebIdlPromise, requests: &[CppRequest]) {
    let request_list = MarkedVec::with_capacity(vm, requests.len());
    for request in requests {
        let request = core::mem::ManuallyDrop::new(request.clone());
        // SAFETY: The realm is live, LibWeb adopts the reference to the request, and it returns the wrapper of a new
        //         Request object.
        let object = unsafe { web_service_worker_create_request_object(realm.as_ptr().cast(), request.as_ptr()) };
        request_list.push(object_value(object));
    }
    let array = Array::create_from_list(vm, realm, &request_list);
    resolve_promise(vm, promise, Value::from_object(array.upcast::<Object>()));
}

fn object_value(object: *mut JSObject) -> Value {
    // SAFETY: LibWeb returns a live object.
    Value::from_object(unsafe { object_from_abi(object) })
}

fn empty_array(vm: &Vm, realm: Gc<Realm>) -> Value {
    Value::from_object(Array::create_from(vm, realm, &[]).upcast::<Object>())
}

// https://w3c.github.io/ServiceWorker/#dfn-request-response-list
#[derive(Trace)]
pub(crate) struct RequestResponse {
    #[gc(untraced)]
    request: CppRequest,
    response: CppResponseView,
}

static REQUEST_RESPONSE_CLASS: EmbedderClass<RequestResponse> = EmbedderClass::new("RequestResponse");

impl EmbedderValue for RequestResponse {
    const CLASS: &'static EmbedderClass<Self> = &REQUEST_RESPONSE_CLASS;
}

type RequestResponseRef = Gc<EmbedderCell<RequestResponse>>;

fn allocate_request_response(vm: &Vm, request: CppRequest, response: CppResponseView) -> RequestResponseRef {
    REQUEST_RESPONSE_CLASS.allocate(vm, |_| RequestResponse { request, response })
}

// https://w3c.github.io/ServiceWorker/#dfn-request-response-list
#[derive(Trace)]
pub(crate) struct RequestResponseList(GcRefCell<Vec<RequestResponseRef>>);

static REQUEST_RESPONSE_LIST_CLASS: EmbedderClass<RequestResponseList> = EmbedderClass::new("RequestResponseList");

impl EmbedderValue for RequestResponseList {
    const CLASS: &'static EmbedderClass<Self> = &REQUEST_RESPONSE_LIST_CLASS;
}

pub(crate) type RequestResponseListRef = Gc<EmbedderCell<RequestResponseList>>;

/// A new, empty request response list.
pub(crate) fn create_request_response_list(vm: &Vm) -> RequestResponseListRef {
    REQUEST_RESPONSE_LIST_CLASS.allocate(vm, |_| RequestResponseList(GcRefCell::new(Vec::new())))
}

/// Requests that the steps of a method hand to steps that run later.
#[derive(Trace)]
struct Requests {
    #[gc(untraced)]
    requests: Vec<CppRequest>,
}

static REQUESTS_CLASS: EmbedderClass<Requests> = EmbedderClass::new("CacheRequests");

impl EmbedderValue for Requests {
    const CLASS: &'static EmbedderClass<Self> = &REQUESTS_CLASS;
}

type RequestsRef = Gc<EmbedderCell<Requests>>;

fn allocate_requests(vm: &Vm, requests: Vec<CppRequest>) -> RequestsRef {
    REQUESTS_CLASS.allocate(vm, |_| Requests { requests })
}

/// Responses that the steps of a method hand to a task.
#[derive(Trace)]
struct Responses {
    responses: GcRefCell<Vec<CppResponseView>>,
}

static RESPONSES_CLASS: EmbedderClass<Responses> = EmbedderClass::new("CacheResponses");

impl EmbedderValue for Responses {
    const CLASS: &'static EmbedderClass<Self> = &RESPONSES_CLASS;
}

// https://w3c.github.io/ServiceWorker/#dfn-cache-batch-operation
#[derive(Clone, Copy, PartialEq, Eq)]
enum CacheBatchOperationType {
    Delete,
    Put,
}

// https://w3c.github.io/ServiceWorker/#dfn-cache-batch-operation
#[derive(Clone, Trace)]
struct CacheBatchOperation {
    #[gc(untraced)]
    r#type: CacheBatchOperationType,
    #[gc(untraced)]
    request: CppRequest,
    response: Option<CppResponseView>,
    options: CacheQueryOptions,
}

/// A cache job: the operations that the steps of a method run as one batch, and the promise they settle.
#[derive(Trace)]
struct CacheJob {
    request_response_list: RequestResponseListRef,
    realm: Gc<Realm>,
    promise: WebIdlPromise,
    operations: GcRefCell<Vec<CacheBatchOperation>>,
}

static CACHE_JOB_CLASS: EmbedderClass<CacheJob> = EmbedderClass::new("CacheJob");

impl EmbedderValue for CacheJob {
    const CLASS: &'static EmbedderClass<Self> = &CACHE_JOB_CLASS;
}

type CacheJobRef = Gc<EmbedderCell<CacheJob>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CloneCache {
    No,
    Yes,
}

// https://w3c.github.io/ServiceWorker/#cache-interface
#[derive(Trace)]
pub(crate) struct Cache {
    // https://w3c.github.io/ServiceWorker/#dfn-relevant-request-response-list
    request_response_list: RequestResponseListRef,
}

impl Wrappable for Cache {}

impl Cache {
    pub(crate) fn new(request_response_list: RequestResponseListRef) -> Self {
        Self { request_response_list }
    }

    // https://w3c.github.io/ServiceWorker/#cache-match
    pub(crate) fn r#match(
        &self,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        request: RequestInfo,
        options: CacheQueryOptions,
    ) -> WebIdlResult<()> {
        Self::match_steps(
            cx.vm(),
            cx.realm(),
            self.request_response_list,
            promise,
            request,
            options,
        );
        Ok(())
    }

    pub(crate) fn match_steps(
        vm: &Vm,
        realm: Gc<Realm>,
        request_response_list: RequestResponseListRef,
        promise: WebIdlPromise,
        request: RequestInfo,
        options: CacheQueryOptions,
    ) {
        // 2. Run these substeps in parallel:
        deferred_invoke(
            vm,
            (request_response_list, realm, promise, request, options),
            |vm, (request_response_list, realm, promise, request, options)| {
                with_temporary_execution_context_and_callbacks(realm, || {
                    // 1. Let p be the result of running the algorithm specified in matchAll(request, options) method with
                    //    request and options.
                    // 2. Wait until p settles.
                    let match_all_promise = create_promise(vm, realm);
                    Self::match_all_steps(
                        vm,
                        realm,
                        request_response_list,
                        match_all_promise,
                        Some(request),
                        options,
                    );
                    react_to_promise(
                        vm,
                        match_all_promise,
                        promise,
                        // 4. Else if p resolves with an array, responses, then:
                        Some(|cx, promise, value| {
                            let vm = cx.vm();
                            let responses = value.as_object();

                            // 1. If responses is an empty array, then:
                            if responses.indexed_array_like_size() == 0 {
                                // 1. Resolve promise with undefined.
                                resolve_promise(vm, promise, Value::UNDEFINED);
                            }
                            // 2. Else:
                            else {
                                // 1. Resolve promise with the first element of responses.
                                let first_element = responses.get(vm, &PropertyKey::from(0u32))?;
                                resolve_promise(vm, promise, first_element);
                            }

                            Ok(Value::UNDEFINED)
                        }),
                        // 3. If p rejects with an exception, then:
                        Some(|cx, promise, exception| {
                            // 1. Reject promise with that exception.
                            reject_promise(cx.vm(), promise, exception);
                            Ok(Value::UNDEFINED)
                        }),
                    );
                });
            },
        );
    }

    // https://w3c.github.io/ServiceWorker/#cache-matchall
    pub(crate) fn match_all(
        &self,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        request: Option<RequestInfo>,
        options: CacheQueryOptions,
    ) -> WebIdlResult<()> {
        Self::match_all_steps(
            cx.vm(),
            cx.realm(),
            self.request_response_list,
            promise,
            request,
            options,
        );
        Ok(())
    }

    fn match_all_steps(
        vm: &Vm,
        realm: Gc<Realm>,
        request_response_list: RequestResponseListRef,
        promise: WebIdlPromise,
        request: Option<RequestInfo>,
        options: CacheQueryOptions,
    ) {
        // 1. Let r be null.
        // 2. If the optional argument request is not omitted, then:
        let inner_request = match request {
            None => None,
            // 1. If request is a Request object, then:
            Some(RequestInfo::Request(request)) => {
                // 1. Set r to request’s request.
                let inner_request = request_of(request);

                // 2. If r’s method is not `GET` and options.ignoreMethod is false, return a promise resolved with an
                //    empty array.
                if !method_is_get(&inner_request) && !options.ignore_method {
                    resolve_promise(vm, promise, empty_array(vm, realm));
                    return;
                }

                Some(inner_request)
            }
            // 2. Else if request is a string, then:
            Some(request @ RequestInfo::USVString(_)) => {
                // 1. Set r to the associated request of the result of invoking the initial value of Request as
                //    constructor with request as its argument. If this throws an exception, return a promise rejected
                //    with that exception.
                match construct_request(vm, realm, request) {
                    Ok(inner_request) => Some(inner_request),
                    Err(exception) => {
                        reject_promise_with_exception(vm, promise, exception);
                        return;
                    }
                }
            }
        };

        // 5. Run these substeps in parallel:
        let inner_request = inner_request.map(|inner_request| allocate_requests(vm, vec![inner_request]));
        deferred_invoke(
            vm,
            (request_response_list, realm, promise, inner_request, options),
            |vm, (request_response_list, realm, promise, inner_request, options)| {
                // 1. Let responses be an empty list.
                let responses = RESPONSES_CLASS.allocate(vm, |_| Responses {
                    responses: GcRefCell::new(Vec::new()),
                });

                match inner_request
                    .as_ref()
                    .and_then(|inner_request| inner_request.requests.first())
                {
                    // 2. If the optional argument request is omitted, then:
                    None => {
                        // 1. For each requestResponse of the relevant request response list:
                        for request_response in request_response_list.0.borrow().iter() {
                            // 1. Add a copy of requestResponse’s response to responses.
                            let response = clone_response(realm, &request_response.response);
                            responses.responses.borrow_mut(vm).push(response);
                        }
                    }
                    // 3. Else:
                    Some(inner_request) => {
                        // 1. Let requestResponses be the result of running Query Cache with r and options.
                        let request_responses = query_cache(
                            vm,
                            realm,
                            request_response_list,
                            inner_request,
                            options,
                            None,
                            CloneCache::Yes,
                        );

                        // 2. For each requestResponse of requestResponses:
                        for request_response in request_responses.values().iter() {
                            // 1. Add a copy of requestResponse’s response to responses.
                            // NB: No need to copy. Query Cache creates a copy, and the requestResponses list is dropped
                            //     hereafter.
                            responses
                                .responses
                                .borrow_mut(vm)
                                .push(request_response.response.clone());
                        }
                    }
                }

                // 3. For each response of responses:
                //     1. If response’s type is "opaque" and cross-origin resource policy check with promise’s relevant
                //        settings object’s origin, promise’s relevant settings object, "", and response’s internal
                //        response returns blocked, then reject promise with a TypeError and abort these steps.
                // FIXME: Perform the cross-origin resource policy check.

                // 4. Queue a task, on promise’s relevant settings object’s responsible event loop using the DOM
                //    manipulation task source, to perform the following steps:
                queue_a_task(
                    vm,
                    TaskSource::DOMManipulation,
                    (realm, promise, responses),
                    |vm, (realm, promise, responses)| {
                        with_temporary_execution_context_and_callbacks(realm, || {
                            resolve_cache_response_list(vm, realm, promise, &responses.responses.borrow());
                        });
                    },
                );
            },
        );
    }

    // https://w3c.github.io/ServiceWorker/#cache-add
    pub(crate) fn add(&self, cx: &mut CallContext, promise: WebIdlPromise, request: RequestInfo) -> WebIdlResult<()> {
        let vm = cx.vm();

        // 1. Let requests be an array containing only request.
        // 2. Let responseArrayPromise be the result of running the algorithm specified in addAll(requests) passing
        //    requests as the argument.
        let add_all_promise = create_promise(vm, cx.realm());
        let requests = MarkedVec::with_capacity(vm, 1);
        requests.push(request);
        Self::add_all_steps(vm, cx.realm(), self.request_response_list, add_all_promise, &requests);

        // 3. Return the result of reacting to responseArrayPromise with a fulfillment handler that returns undefined.
        react_to_promise(
            vm,
            add_all_promise,
            promise,
            Some(|cx, promise, _| {
                resolve_promise(cx.vm(), promise, Value::UNDEFINED);
                Ok(Value::UNDEFINED)
            }),
            Some(|cx, promise, reason| {
                reject_promise(cx.vm(), promise, reason);
                Ok(Value::UNDEFINED)
            }),
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-addAll
    pub(crate) fn add_all(
        &self,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        requests: MarkedVec<'_, RequestInfo>,
    ) -> WebIdlResult<()> {
        Self::add_all_steps(cx.vm(), cx.realm(), self.request_response_list, promise, &requests);
        Ok(())
    }

    fn add_all_steps(
        vm: &Vm,
        realm: Gc<Realm>,
        request_response_list: RequestResponseListRef,
        promise: WebIdlPromise,
        requests: &MarkedVec<'_, RequestInfo>,
    ) {
        // 1. Let responsePromises be an empty list.
        let response_promises = MarkedVec::new(vm);

        // 2. Let requestList be an empty list.
        // NB: The add-all state holds the list, and the responses that the fetches below report, by index.

        // 3. For each request whose type is Request in requests:
        for request in requests.values().iter() {
            if let RequestInfo::Request(request) = request {
                // 1. Let r be request’s request.
                let inner_request = request_of(*request);

                // 2. If r’s url’s scheme is not one of "http" and "https", or r’s method is not `GET`, return a
                //    promise rejected with a TypeError.
                if !url_is_http_or_https(&inner_request) || !method_is_get(&inner_request) {
                    reject_promise_with_exception(
                        vm,
                        promise,
                        Exception::type_error("Request must be a GET request with an HTTP(S) URL"),
                    );
                    return;
                }
            }
        }

        // 4. Let fetchControllers be a list of fetch controllers.
        let add_all = ADD_ALL_CLASS.allocate(vm, |_| AddAll {
            request_response_list,
            realm,
            promise,
            fetch_controllers: GcRefCell::new(Vec::new()),
            request_list: RefCell::new(Vec::with_capacity(requests.len())),
            responses: GcRefCell::new(Vec::with_capacity(requests.len())),
        });

        // 5. For each request in requests:
        for request in (0..requests.len()).filter_map(|index| requests.get(index)) {
            // 1. Let r be the associated request of the result of invoking the initial value of Request as constructor
            //    with request as its argument. If this throws an exception, return a promise rejected with that
            //    exception.
            let inner_request = match construct_request(vm, realm, request) {
                Ok(inner_request) => inner_request,
                Err(exception) => {
                    reject_promise_with_exception(vm, promise, exception);
                    return;
                }
            };

            // 2. If r’s url’s scheme is not one of "http" and "https", then:
            if !url_is_http_or_https(&inner_request) {
                // 1. For each fetchController of fetchControllers, abort fetchController.
                add_all.abort_fetches(realm);

                // 2. Return a promise rejected with a TypeError.
                reject_promise_with_exception(vm, promise, Exception::type_error("Request must have an HTTP(S) URL"));
                return;
            }

            // 3. If r’s client’s global object is a ServiceWorkerGlobalScope object, set request’s service-workers
            //    mode to "none".
            // SAFETY: The request is live.
            unsafe { web_service_worker_request_opt_out_of_service_workers_if_needed(inner_request.as_ptr()) };

            // 4. Add r to requestList.
            let index = {
                let mut request_list = add_all.request_list.borrow_mut();
                request_list.push(inner_request.clone());
                add_all.responses.borrow_mut(vm).push(None);
                request_list.len() - 1
            };

            // 5. Let responsePromise be a new promise.
            let response_promise = create_promise(vm, realm);

            // 6. Run the following substeps in parallel:
            let fetch = ADD_ALL_FETCH_CLASS.allocate(vm, |_| AddAllFetch {
                add_all,
                request: inner_request,
                index,
                response_promise,
            });
            deferred_invoke(vm, fetch, |vm, fetch| {
                // * Append the result of fetching r.
                // SAFETY: The realm, the request and the cell are live, and LibWeb returns a live fetch controller.
                let fetch_controller = unsafe {
                    CppFetchController::from_raw(web_service_worker_fetch(
                        fetch.add_all.realm.as_ptr().cast(),
                        fetch.request.as_ptr(),
                        fetch.as_ptr().cast(),
                    ))
                };
                fetch.add_all.fetch_controllers.borrow_mut(vm).push(fetch_controller);

                // Note: The cache commit is allowed when the response’s body is fully received.
            });

            // 7. Add responsePromise to responsePromises.
            response_promises.push(response_promise);
        }

        // 6. Let p be the result of getting a promise to wait for all of responsePromises.
        let wait_for_responses_promise = get_promise_for_wait_for_all(vm, realm, &response_promises.values());

        // 7. Return the result of reacting to p with a fulfillment handler that, when called with argument responses,
        //    performs the following substeps:
        react_to_promise(
            vm,
            wait_for_responses_promise,
            add_all,
            Some(|cx, add_all, _| {
                let vm = cx.vm();
                let realm = add_all.realm;

                // 1. Let operations be an empty list.
                let job = CACHE_JOB_CLASS.allocate(vm, |_| CacheJob {
                    request_response_list: add_all.request_response_list,
                    realm,
                    promise: add_all.promise,
                    operations: GcRefCell::new(Vec::new()),
                });
                {
                    let request_list = add_all.request_list.borrow();
                    let responses = add_all.responses.borrow();
                    let mut operations = job.operations.borrow_mut(vm);

                    // 2. Let index be zero.
                    // 3. For each response in responses:
                    for (request, response) in request_list.iter().zip(responses.iter()) {
                        let Some(response) = response else {
                            continue;
                        };

                        // 1. Let operation be a cache batch operation.
                        operations.push(CacheBatchOperation {
                            // 2. Set operation’s type to "put".
                            r#type: CacheBatchOperationType::Put,
                            // 3. Set operation’s request to requestList[index].
                            request: request.clone(),
                            // 4. Set operation’s response to response.
                            response: Some(response.clone()),
                            options: CacheQueryOptions::default(),
                        });

                        // 5. Append operation to operations.
                        // 6. Increment index by one.
                    }
                }

                // 5. Let cacheJobPromise be a new promise.
                // 6. Run the following substeps in parallel:
                run_cache_job(vm, job, CacheJobResult::Undefined);

                Ok(Value::UNDEFINED)
            }),
            Some(|cx, add_all, reason| {
                reject_promise(cx.vm(), add_all.promise, reason);
                Ok(Value::UNDEFINED)
            }),
        );
    }

    // https://w3c.github.io/ServiceWorker/#cache-put
    pub(crate) fn put(
        &self,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        request: RequestInfo,
        response: CppInterface,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let realm = cx.realm();

        // 1. Let innerRequest be null.
        let inner_request = match request {
            // 2. If request is a Request object, then set innerRequest to request’s request.
            RequestInfo::Request(request) => request_of(request),
            // 3. Else:
            request @ RequestInfo::USVString(_) => {
                // 1. Let requestObj be the result of invoking Request’s constructor with request as its argument. If
                //    this throws an exception, return a promise rejected with exception.
                match construct_request(vm, realm, request) {
                    Ok(inner_request) => inner_request,
                    Err(exception) => {
                        reject_promise_with_exception(vm, promise, exception);
                        return Ok(());
                    }
                }
            }
        };

        // 4. If innerRequest’s url’s scheme is not one of "http" and "https", or innerRequest’s method is not `GET`,
        //    return a promise rejected with a TypeError.
        if !url_is_http_or_https(&inner_request) || !method_is_get(&inner_request) {
            reject_promise_with_exception(
                vm,
                promise,
                Exception::type_error("Request must be a GET request with an HTTP(S) URL"),
            );
            return Ok(());
        }

        // 5. Let innerResponse be response’s response.
        // SAFETY: The cell is a live Response object, and LibWeb returns its live response.
        let inner_response =
            unsafe { CppResponseView::from_raw(web_service_worker_response_of(response.cell().as_ptr())) };

        // 6. If innerResponse’s status is 206, return a promise rejected with a TypeError.
        if inner_response.status() == 206 {
            reject_promise_with_exception(
                vm,
                promise,
                Exception::type_error("Partial responses are not supported"),
            );
            return Ok(());
        }

        // 7. If innerResponse’s header list contains a header named `Vary`, then:
        //     1. Let fieldValues be the list containing the items corresponding to the Vary header’s field-values.
        //     2. For each fieldValue in fieldValues:
        //         1. If fieldValue matches "*", return a promise rejected with a TypeError.
        if !for_each_vary_header(&inner_response, |field_value| field_value != b"*") {
            reject_promise_with_exception(vm, promise, Exception::type_error("Vary '*' is not supported"));
            return Ok(());
        }

        // 8. If innerResponse’s body is disturbed or locked, return a promise rejected with a TypeError.
        if let Some(stream) = body_stream(&inner_response)
            && (stream.disturbed() || is_readable_stream_locked(stream))
        {
            reject_promise_with_exception(
                vm,
                promise,
                Exception::type_error("Response's body stream is disturbed or locked"),
            );
            return Ok(());
        }

        // 9. Let clonedResponse be a clone of innerResponse.
        let cloned_response = clone_response(realm, &inner_response);

        // 10. Let bodyReadPromise be a promise resolved with undefined.
        // 11. If innerResponse’s body is non-null, run these substeps:
        // NB: Cloning tees the body, so this is the stream of innerResponse’s body after the clone.
        let body_read_promise = match body_stream(&inner_response) {
            None => create_resolved_promise(vm, realm, Value::UNDEFINED),
            // 1. Let stream be innerResponse’s body’s stream.
            Some(stream) => {
                // 2. Let reader be the result of getting a reader for stream.
                let reader = ReadableStream::get_a_reader(stream, vm).must();

                // 3. Set bodyReadPromise to the result of reading all bytes from reader.
                // SAFETY: The reader is live, and LibWeb returns a live promise.
                unsafe { promise_from_abi(web_service_worker_read_all_bytes(cell_into_abi(reader))) }
            }
        };

        // Note: This ensures that innerResponse’s body is locked, and we have a full buffered copy of the body in
        //       clonedResponse. An implementation could optimize by streaming directly to disk rather than memory.

        // 12. Let operations be an empty list.
        // 13. Let operation be a cache batch operation.
        let operation = CacheBatchOperation {
            // 14. Set operation’s type to "put".
            r#type: CacheBatchOperationType::Put,
            // 15. Set operation’s request to innerRequest.
            request: inner_request,
            // 16. Set operation’s response to clonedResponse.
            response: Some(cloned_response),
            options: CacheQueryOptions::default(),
        };

        // 17. Append operation to operations.
        let job = CACHE_JOB_CLASS.allocate(vm, |_| CacheJob {
            request_response_list: self.request_response_list,
            realm,
            promise,
            operations: GcRefCell::new(vec![operation]),
        });

        // 19. Return the result of the fulfillment of bodyReadPromise:
        react_to_promise(
            vm,
            body_read_promise,
            job,
            Some(|cx, job, _| {
                // 2. Return cacheJobPromise and run these steps in parallel:
                run_cache_job(cx.vm(), job, CacheJobResult::Undefined);
                Ok(Value::UNDEFINED)
            }),
            Some(|cx, job, reason| {
                reject_promise(cx.vm(), job.promise, reason);
                Ok(Value::UNDEFINED)
            }),
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-delete
    pub(crate) fn delete(
        &self,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        request: RequestInfo,
        options: CacheQueryOptions,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let realm = cx.realm();

        // 1. Let r be null.
        let inner_request = match request {
            // 2. If request is a Request object, then:
            RequestInfo::Request(request) => {
                // 1. Set r to request’s request.
                let inner_request = request_of(request);

                // 2. If r’s method is not `GET` and options.ignoreMethod is false, return a promise resolved with
                //    false.
                if !method_is_get(&inner_request) && !options.ignore_method {
                    resolve_promise(vm, promise, Value::from_bool(false));
                    return Ok(());
                }

                inner_request
            }
            // 3. Else if request is a string, then:
            request @ RequestInfo::USVString(_) => {
                // 1. Set r to the associated request of the result of invoking the initial value of Request as
                //    constructor with request as its argument. If this throws an exception, return a promise rejected
                //    with that exception.
                match construct_request(vm, realm, request) {
                    Ok(inner_request) => inner_request,
                    Err(exception) => {
                        reject_promise_with_exception(vm, promise, exception);
                        return Ok(());
                    }
                }
            }
        };

        // 4. Let operations be an empty list.
        // 5. Let operation be a cache batch operation.
        let operation = CacheBatchOperation {
            // 6. Set operation’s type to "delete".
            r#type: CacheBatchOperationType::Delete,
            // 7. Set operation’s request to r.
            request: inner_request,
            response: None,
            // 8. Set operation’s options to options.
            options,
        };

        // 9. Append operation to operations.
        let job = CACHE_JOB_CLASS.allocate(vm, |_| CacheJob {
            request_response_list: self.request_response_list,
            realm,
            promise,
            operations: GcRefCell::new(vec![operation]),
        });

        // 12. Run the following substeps in parallel:
        run_cache_job(vm, job, CacheJobResult::RemovedAnyItems);
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-keys
    pub(crate) fn keys(
        &self,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        request: Option<RequestInfo>,
        options: CacheQueryOptions,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let realm = cx.realm();

        // 1. Let r be null.
        // 2. If the optional argument request is not omitted, then:
        let inner_request = match request {
            None => None,
            // 1. If request is a Request object, then:
            Some(RequestInfo::Request(request)) => {
                // 1. Set r to request’s request.
                let inner_request = request_of(request);

                // 2. If r’s method is not `GET` and options.ignoreMethod is false, return a promise resolved with an
                //    empty array.
                if !method_is_get(&inner_request) && !options.ignore_method {
                    resolve_promise(vm, promise, empty_array(vm, realm));
                    return Ok(());
                }

                Some(inner_request)
            }
            // 2. Else if request is a string, then:
            Some(request @ RequestInfo::USVString(_)) => {
                // 1. Set r to the associated request of the result of invoking the initial value of Request as
                //    constructor with request as its argument. If this throws an exception, return a promise rejected
                //    with that exception.
                match construct_request(vm, realm, request) {
                    Ok(inner_request) => Some(inner_request),
                    Err(exception) => {
                        reject_promise_with_exception(vm, promise, exception);
                        return Ok(());
                    }
                }
            }
        };

        // 5. Run these substeps in parallel:
        let inner_request = inner_request.map(|inner_request| allocate_requests(vm, vec![inner_request]));
        deferred_invoke(
            vm,
            (self.request_response_list, realm, promise, inner_request, options),
            |vm, (request_response_list, realm, promise, inner_request, options)| {
                // 1. Let requests be an empty list.
                let requests: Vec<CppRequest> = match inner_request
                    .as_ref()
                    .and_then(|inner_request| inner_request.requests.first())
                {
                    // 2. If the optional argument request is omitted, then:
                    None => {
                        // 1. For each requestResponse of the relevant request response list:
                        //     1. Add requestResponse’s request to requests.
                        request_response_list
                            .0
                            .borrow()
                            .iter()
                            .map(|request_response| request_response.request.clone())
                            .collect()
                    }
                    // 3. Else:
                    Some(inner_request) => {
                        // 1. Let requestResponses be the result of running Query Cache with r and options.
                        // NB: Only the requests are used, so we copy them below. Copying the responses would tee their
                        //     bodies.
                        let request_responses = query_cache(
                            vm,
                            realm,
                            request_response_list,
                            inner_request,
                            options,
                            None,
                            CloneCache::No,
                        );

                        // 2. For each requestResponse of requestResponses:
                        //     1. Add requestResponse’s request to requests.
                        request_responses
                            .values()
                            .iter()
                            .map(|request_response| clone_request(&request_response.request))
                            .collect()
                    }
                };

                // 4. Queue a task, on promise’s relevant settings object’s responsible event loop using the DOM
                //    manipulation task source, to perform the following steps:
                queue_a_task(
                    vm,
                    TaskSource::DOMManipulation,
                    (realm, promise, allocate_requests(vm, requests)),
                    |vm, (realm, promise, requests)| {
                        with_temporary_execution_context_and_callbacks(realm, || {
                            resolve_cache_request_list(vm, realm, promise, &requests.requests);
                        });
                    },
                );
            },
        );
        Ok(())
    }
}

/// What a cache job resolves its promise with when Batch Cache Operations does not throw.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CacheJobResult {
    Undefined,
    RemovedAnyItems,
}

/// Runs the operations of the cache job in parallel, and settles its promise with the result in a task.
fn run_cache_job(vm: &Vm, job: CacheJobRef, result: CacheJobResult) {
    let resolve_with_removed_any_items = result == CacheJobResult::RemovedAnyItems;
    deferred_invoke(
        vm,
        (job, resolve_with_removed_any_items),
        |vm, (job, resolve_with_removed_any_items)| {
            // 1. Let errorData be null.
            // 2. Invoke Batch Cache Operations with operations. If this throws an exception, set errorData to the
            //    exception.
            let error_data = batch_cache_operations(vm, job.realm, job.request_response_list, &job.operations.borrow());

            // 3. Queue a task, on cacheJobPromise’s relevant settings object’s responsible event loop using the DOM
            //    manipulation task source, to perform the following substeps:
            // NB: The exception becomes a value of the realm here, since an Exception is not kept until the task runs.
            let error_data = error_data.map_err(|exception| exception_value(vm, job.realm, exception));
            queue_a_task(
                vm,
                TaskSource::DOMManipulation,
                (job, resolve_with_removed_any_items, error_data),
                |vm, (job, resolve_with_removed_any_items, error_data)| {
                    with_temporary_execution_context_and_callbacks(job.realm, || match error_data {
                        // 1. If errorData is null, resolve cacheJobPromise with undefined.
                        // NB: For delete(), if requestResponses is not empty, resolve cacheJobPromise with true, and with
                        //     false otherwise.
                        Ok(removed_any_items) => {
                            let value = if resolve_with_removed_any_items {
                                Value::from_bool(removed_any_items)
                            } else {
                                Value::UNDEFINED
                            };
                            resolve_promise(vm, job.promise, value);
                        }
                        // 2. Else, reject cacheJobPromise with a new exception with errorData, in realm.
                        Err(exception) => reject_promise(vm, job.promise, exception),
                    });
                },
            );
        },
    );
}

/// The state of an addAll() call.
#[derive(Trace)]
struct AddAll {
    request_response_list: RequestResponseListRef,
    realm: Gc<Realm>,
    promise: WebIdlPromise,
    fetch_controllers: GcRefCell<Vec<CppFetchController>>,
    #[gc(untraced)]
    request_list: RefCell<Vec<CppRequest>>,
    /// The response that each fetch of requestList hands to processResponse, by index.
    responses: GcRefCell<Vec<Option<CppResponseView>>>,
}

static ADD_ALL_CLASS: EmbedderClass<AddAll> = EmbedderClass::new("CacheAddAll");

impl EmbedderValue for AddAll {
    const CLASS: &'static EmbedderClass<Self> = &ADD_ALL_CLASS;
}

impl AddAll {
    fn abort_fetches(&self, realm: Gc<Realm>) {
        for index in 0.. {
            let fetch_controller = self.fetch_controllers.borrow().get(index).cloned();
            let Some(fetch_controller) = fetch_controller else {
                break;
            };
            fetch_controller.abort(realm);
        }
    }
}

/// One fetch of an addAll() call.
#[derive(Trace)]
struct AddAllFetch {
    add_all: Gc<EmbedderCell<AddAll>>,
    #[gc(untraced)]
    request: CppRequest,
    #[gc(untraced)]
    index: usize,
    response_promise: WebIdlPromise,
}

static ADD_ALL_FETCH_CLASS: EmbedderClass<AddAllFetch> = EmbedderClass::new("CacheAddAllFetch");

impl EmbedderValue for AddAllFetch {
    const CLASS: &'static EmbedderClass<Self> = &ADD_ALL_FETCH_CLASS;
}

/// processResponse of a fetch of addAll(), https://w3c.github.io/ServiceWorker/#cache-addAll
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_cache_process_response(
    vm: &Vm,
    fetch: *mut c_void,
    response: &LentCppCell<cpp_class::ResponseView>,
) {
    let Some(fetch) = NonNull::new(fetch) else {
        return;
    };
    // SAFETY: LibWeb passes the live cell that web_service_worker_fetch() was given.
    let Some(fetch) = (unsafe { ADD_ALL_FETCH_CLASS.downcast(fetch) }) else {
        return;
    };
    let response = CppResponseView::from_lent(response);
    let add_all = fetch.add_all;
    let realm = add_all.realm;
    let response_promise = fetch.response_promise;

    // * To processResponse for response, run these substeps:
    with_temporary_execution_context_and_callbacks(realm, || {
        // 1. If response’s type is "error", or response’s status is not an ok status or is 206, reject responsePromise
        //    with a TypeError.
        let status = response.status();
        if response.is_network_error() || !(200..=299).contains(&status) || status == 206 {
            reject_promise_with_exception(vm, response_promise, Exception::type_error("Fetch request failed"));
            return;
        }

        // 2. Else if response’s header list contains a header named `Vary`, then:
        //     1. Let fieldValues be the list containing the elements corresponding to the field-values of the Vary
        //        header.
        //     2. For each fieldValue of fieldValues:
        //         1. If fieldValue matches "*", then:
        if !for_each_vary_header(&response, |field_value| field_value != b"*") {
            // 1. Reject responsePromise with a TypeError.
            reject_promise_with_exception(vm, response_promise, Exception::type_error("Vary '*' is not supported"));

            // 2. For each fetchController of fetchControllers, abort fetchController.
            add_all.abort_fetches(realm);

            // 3. Abort these steps.
            return;
        }

        // * To processResponseEndOfBody for response, run these substeps:
        // FIXME: Spec issue? processResponseEndOfBody is not invoked until the response's body is read, but doing so
        //        here locks the body's stream, thus cloning the response during batch operations fails. So we resolve
        //        the pending promise here, which seems to work fine.

        // 1. If response’s aborted flag is set, reject responsePromise with an "AbortError" DOMException and abort
        //    these steps.
        if response.aborted() {
            reject_promise_with_exception(
                vm,
                response_promise,
                Exception::Dom("AbortError", Utf16String::from_utf8("Fetch request was aborted")),
            );
            return;
        }

        // 2. Resolve responsePromise with response.
        // NB: The response goes to the addAll() state, by the index of its request, and the promise is resolved
        //     with undefined.
        if let Some(slot) = add_all.responses.borrow_mut(vm).get_mut(fetch.index) {
            *slot = Some(response);
        }
        resolve_promise(vm, response_promise, Value::UNDEFINED);
    });
}

// https://w3c.github.io/ServiceWorker/#request-matches-cached-item-algorithm
fn request_matches_cached_item(
    request_query: &CppRequest,
    request: &CppRequest,
    response: Option<&CppResponseView>,
    options: CacheQueryOptions,
) -> bool {
    // 1. If options["ignoreMethod"] is false and request’s method is not `GET`, return false.
    if !options.ignore_method && !method_is_get(request) {
        return false;
    }

    // 2. Let queryURL be requestQuery’s url.
    // 3. Let cachedURL be request’s url.
    // 4. If options["ignoreSearch"] is true, then:
    //     1. Set cachedURL’s query to the empty string.
    //     2. Set queryURL’s query to the empty string.
    // 5. If queryURL does not equal cachedURL with the exclude fragment flag set, then return false.
    // SAFETY: The requests are live.
    if !unsafe {
        web_service_worker_request_urls_equal(request_query.as_ptr(), request.as_ptr(), options.ignore_search)
    } {
        return false;
    }

    // 6. If response is null, options["ignoreVary"] is true, or response’s header list does not contain `Vary`, then
    //    return true.
    let Some(response) = response else {
        return true;
    };
    if options.ignore_vary {
        return true;
    }

    // 7. Let fieldValues be the list containing the elements corresponding to the field-values of the Vary header for
    //    the value of the header with name `Vary`.
    // 8. For each fieldValue in fieldValues:
    let mut matches = true;
    for_each_vary_header(response, |field_value| {
        // 1. If fieldValue matches "*", or the combined value given fieldValue and request’s header list does not
        //    match the combined value given fieldValue and requestQuery’s header list, then return false.
        // SAFETY: The requests are live, and the field-value is lent for the call.
        matches = field_value == b"*"
            || unsafe {
                web_service_worker_request_header_values_match(
                    request.as_ptr(),
                    request_query.as_ptr(),
                    ak::Span::new(field_value),
                )
            };
        // NB: This stops at the first fieldValue for which the check above holds, and returns whether one did.
        !matches
    });

    // 9. Return true.
    matches
}

// https://w3c.github.io/ServiceWorker/#query-cache-algorithm
fn query_cache<'vm>(
    vm: &'vm Vm,
    realm: Gc<Realm>,
    request_response_list: RequestResponseListRef,
    request_query: &CppRequest,
    options: CacheQueryOptions,
    target_storage: Option<&[RequestResponseRef]>,
    clone_cache: CloneCache,
) -> MarkedVec<'vm, RequestResponseRef> {
    // 1. Let resultList be an empty list.
    let result_list = MarkedVec::new(vm);

    // 2. Let storage be null.
    // 3. If the optional argument targetStorage is omitted, set storage to the relevant request response list.
    // 4. Else, set storage to targetStorage.
    let relevant_request_response_list;
    let storage = match target_storage {
        Some(target_storage) => target_storage,
        None => {
            relevant_request_response_list = request_response_list.0.borrow();
            relevant_request_response_list.as_slice()
        }
    };

    // 5. For each requestResponse of storage:
    for request_response in storage {
        // 1. Let cachedRequest be requestResponse’s request.
        let cached_request = &request_response.request;

        // 2. Let cachedResponse be requestResponse’s response.
        let cached_response = &request_response.response;

        // 3. If Request Matches Cached Item with requestQuery, cachedRequest, cachedResponse, and options returns
        //    true, then:
        if request_matches_cached_item(request_query, cached_request, Some(cached_response), options) {
            // AD-HOC: Not all callers actually need a copy. In Batch Cache Operations, it becomes much easier to
            //         remove matching items from the cache if we can do a pointer comparison.
            if clone_cache == CloneCache::No {
                result_list.push(*request_response);
                continue;
            }

            // 1. Let requestCopy be a copy of cachedRequest.
            let request_copy = clone_request(cached_request);

            // 2. Let responseCopy be a copy of cachedResponse.
            let response_copy = clone_response(realm, cached_response);

            // 3. Add requestCopy/responseCopy to resultList.
            result_list.push(allocate_request_response(vm, request_copy, response_copy));
        }
    }

    // 6. Return resultList.
    result_list
}

// https://w3c.github.io/ServiceWorker/#batch-cache-operations-algorithm
fn batch_cache_operations(
    vm: &Vm,
    realm: Gc<Realm>,
    request_response_list: RequestResponseListRef,
    operations: &[CacheBatchOperation],
) -> WebIdlResult<bool> {
    // 1. Let cache be the relevant request response list.
    let cache = request_response_list;

    // 2. Let backupCache be a new request response list that is a copy of cache.
    // NB: This copies the list, not its items. The operations below only add and remove items, so restoring the list
    //     undoes them, and cloning the responses would tee the body of every cached response on every operation.
    let backup_cache = MarkedVec::new(vm);
    backup_cache.extend_from_slice(&cache.0.borrow());

    // 3. Let addedItems be an empty list.
    let added_items = MarkedVec::new(vm);

    // 4. Try running the following substeps atomically:
    let result = (|| -> WebIdlResult<bool> {
        // 1. Let resultList be an empty list.
        // NB: This result list is unused, only Cache.delete needs to know if there were any results.
        let mut removed_any_items = false;

        let mut remove_items_from_cache = |request_responses: &MarkedVec<'_, RequestResponseRef>| {
            let request_responses = request_responses.values();
            let mut cache = cache.0.borrow_mut(vm);
            let length = cache.len();
            cache.retain(|request_response| !request_responses.contains(request_response));
            removed_any_items |= cache.len() != length;
        };

        // 2. For each operation in operations:
        for operation in operations {
            // 1. If operation’s type matches neither "delete" nor "put", throw a TypeError.
            // NB: An operation's type is always one of them.

            // 2. If operation’s type matches "delete" and operation’s response is not null, throw a TypeError.
            if operation.r#type == CacheBatchOperationType::Delete && operation.response.is_some() {
                return Err(Exception::type_error(
                    "Batch operations of type 'delete' must not have a response",
                ));
            }

            // 3. If the result of running Query Cache with operation’s request, operation’s options, and addedItems
            //    is not empty, throw an "InvalidStateError" DOMException.
            if !query_cache(
                vm,
                realm,
                cache,
                &operation.request,
                operation.options,
                Some(&added_items.values()),
                CloneCache::No,
            )
            .is_empty()
            {
                return Err(Exception::Dom(
                    "InvalidStateError",
                    Utf16String::from_utf8("Batch operation requests must be unique"),
                ));
            }

            // 4. Let requestResponses be an empty list.
            match operation.r#type {
                // 5. If operation’s type matches "delete", then:
                CacheBatchOperationType::Delete => {
                    // 1. Set requestResponses to the result of running Query Cache with operation’s request and
                    //    operation’s options.
                    let request_responses = query_cache(
                        vm,
                        realm,
                        cache,
                        &operation.request,
                        operation.options,
                        None,
                        CloneCache::No,
                    );

                    // 2. For each requestResponse in requestResponses:
                    //     1. Remove the item whose value matches requestResponse from cache.
                    remove_items_from_cache(&request_responses);
                }
                // 6. Else if operation’s type matches "put", then:
                CacheBatchOperationType::Put => {
                    // 1. If operation’s response is null, throw a TypeError.
                    let Some(response) = &operation.response else {
                        return Err(Exception::type_error(
                            "Batch operations of type 'put' must have a response",
                        ));
                    };

                    // 2. Let r be operation’s request’s associated request.
                    let request = &operation.request;

                    // 3. If r’s url’s scheme is not one of "http" and "https", throw a TypeError.
                    // 4. If r’s method is not `GET`, throw a TypeError.
                    if !url_is_http_or_https(request) || !method_is_get(request) {
                        return Err(Exception::type_error(
                            "Request must be a GET request with an HTTP(S) URL",
                        ));
                    }

                    // 5. If operation’s options is not null, throw a TypeError.
                    // FIXME: Spec issue: No other part of the spec indicates that options may be created as null.

                    // 6. Set requestResponses to the result of running Query Cache with operation’s request.
                    let request_responses = query_cache(
                        vm,
                        realm,
                        cache,
                        &operation.request,
                        CacheQueryOptions::default(),
                        None,
                        CloneCache::No,
                    );

                    // 7. For each requestResponse of requestResponses:
                    //     1. Remove the item whose value matches requestResponse from cache.
                    remove_items_from_cache(&request_responses);

                    // 8. Append operation’s request/operation’s response to cache.
                    let request_response = allocate_request_response(vm, operation.request.clone(), response.clone());
                    cache.0.borrow_mut(vm).push(request_response);

                    // FIXME: 9. If the cache write operation in the previous two steps failed due to exceeding the
                    //           granted quota limit, throw a QuotaExceededError.

                    // 10. Append operation’s request/operation’s response to addedItems.
                    added_items.push(request_response);
                }
            }

            // 7. Append operation’s request/operation’s response to resultList.
        }

        // 3. Return resultList.
        Ok(removed_any_items)
    })();

    // 5. And then, if an exception was thrown, then:
    if let Err(exception) = result {
        // 1. Remove all the items from the relevant request response list.
        // 2. For each requestResponse of backupCache:
        //     1. Append requestResponse to the relevant request response list.
        // NB: The list is shared with every other Cache object for this cache, so restore it in place.
        *cache.0.borrow_mut(vm) = backup_cache.to_vec();

        // 3. Throw the exception.
        return Err(exception);

        // Note: When an exception is thrown, the implementation does undo (roll back) any changes made to the cache
        //       storage during the batch operation job.
    }

    result
}
