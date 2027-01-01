/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of fetch(input, init) after it has created the promise and the Request object,
//! https://fetch.spec.whatwg.org/#dom-global-fetch

use core::cell::{Cell, RefCell};
use core::ffi::c_void;

use ak::Utf16String;
use libfetch_rust::infrastructure::http::request::ServiceWorkersMode;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcWeak, Realm, RecordedCell, RecordedOnceCell, Root, Trace, Value,
    Visitor, Vm,
};
use liburl_rust::FfiOrigin;

use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::global_object::is_service_worker_global_scope;
use crate::bindings::interface::{Ref, Wrapped, with_temporary_execution_context_and_callbacks, wrap};
use crate::bindings::promise::{OnceSteps, WaitingSteps, exception_value};
use crate::bindings::realm_data::wrapper_world_of;
use crate::bindings::world::StoredPromise;
use crate::bindings::world::with_call_context;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::abort_signal::{AbortAlgorithm, AbortSignal};
use crate::fetch::fetching::{
    self, BodyIntent, FetchAlgorithms, ProcessResponse, ProcessResponseSteps, UseParallelQueue,
};
use crate::fetch::headers::Guard;
use crate::fetch::infrastructure::fetch_controller::{CppFetchController, WeakCppFetchController};
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::requests::{CppRequest, materialize};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::request::Request;
use crate::fetch::response::Response;
use crate::html::structured_serialize::exports::structured_deserialize_ipc_record;
use crate::streams::readable_stream::{ReadableStream, is_readable_stream_locked, readable_stream_cancel};

unsafe extern "C" {
    /// Sets the origin of the request to that of its client's wrapper world, if its URL is of that origin.
    fn web_fetch_give_request_origin_of_wrapper_world(request: *mut c_void, world_origin: &FfiOrigin);

    /// The serialized abort reason of the fetch controller, an HTML::IPCSerializationRecord, or null.
    fn web_fetch_controller_serialized_abort_reason(controller: *mut c_void) -> *const c_void;
}

/// Gives the request of script of the realm the origin of its wrapper world, if the world has one of its own.
pub(crate) fn give_request_origin_of_wrapper_world(vm: &Vm, request: &CppRequest, realm: Gc<Realm>) {
    if let Some(world_origin) = wrapper_world_of(vm, realm).origin() {
        // SAFETY: The request is live, and the origin is lent for the call.
        FfiOrigin::with_origin(world_origin, |world_origin| unsafe {
            web_fetch_give_request_origin_of_wrapper_world(request.as_ptr(), world_origin);
        });
    }
}

/// The state of a call of fetch() that its processResponse and its abort steps share.
#[derive(Trace)]
struct FetchCall {
    promise: StoredPromise,
    request_object: Ref<Request>,
    /// The request that LibFetch's C++ fetch engine fetches, which it changes as it fetches it.
    #[gc(untraced)]
    request: CppRequest,
    relevant_realm: Gc<Realm>,
    response_object: RecordedCell<Option<Ref<Response>>>,
    controller: RecordedOnceCell<CppFetchController>,
    #[gc(untraced)]
    locally_aborted: Cell<bool>,
    /// The abort steps among the abort algorithms of the signal of the Request object, while they are there.
    #[gc(untraced)]
    abort_algorithm_id: Cell<Option<u64>>,
    /// Whether the fetch engine is done, with all of the response's body having arrived, so that there is nothing left
    /// for the controller to abort.
    #[gc(untraced)]
    fetch_ended: Cell<bool>,
}

/// The bodies of a fetch() call whose fetch has ended, for its abort steps, which only keep them alive while script can
/// observe that they are aborted.
pub(crate) struct FetchedBodies {
    /// The controller of the fetch, which reaches the Response object, and which that keeps alive.
    controller: WeakCppFetchController,
    /// The stream of the body of the request, if it is not null. The fetch has it locked.
    request_stream: GcWeak<EmbedderCell<Wrapped<ReadableStream>>>,
    /// The stream of the body of the response, if it is not null, which script can hold without the Response object.
    response_stream: RefCell<GcWeak<EmbedderCell<Wrapped<ReadableStream>>>>,
}

// SAFETY: This visits the only cell that the bodies keep alive.
unsafe impl Trace for FetchedBodies {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // NB: Script that has nothing but the closed promise of a reader, or the other end of a pipe, still sees the
        //     stream error. Nothing sees a stream error that is not locked but what holds it.
        if let Some(stream) = Self::readable(&self.response_stream.borrow())
            && is_readable_stream_locked(stream)
        {
            visitor.visit(stream);
        }
    }
}

static FETCHED_BODIES_CLASS: EmbedderClass<FetchedBodies> = EmbedderClass::new("FetchedBodies");

impl EmbedderValue for FetchedBodies {
    const CLASS: &'static EmbedderClass<Self> = &FETCHED_BODIES_CLASS;
}

impl FetchedBodies {
    fn readable(stream: &GcWeak<EmbedderCell<Wrapped<ReadableStream>>>) -> Option<Ref<ReadableStream>> {
        stream.get().filter(|stream| stream.is_readable())
    }

    /// Cloning the Response object gives its body another stream.
    pub(crate) fn set_response_stream(&self, vm: &Vm, stream: Ref<ReadableStream>) {
        *self.response_stream.borrow_mut() = GcWeak::new(vm.heap(), stream);
    }

    /// Whether aborting the fetch() call does nothing anymore.
    pub(crate) fn are_over(&self) -> bool {
        Self::readable(&self.request_stream).is_none() && Self::readable(&self.response_stream.borrow()).is_none()
    }

    /// The abort steps of a fetch() call that still do something once its fetch has ended,
    /// https://fetch.spec.whatwg.org/#dom-global-fetch
    pub(crate) fn abort(&self, vm: &Vm, error: Value) {
        // 3. Abort controller with requestObject’s signal’s abort reason.
        // NB: This stops nothing, but it reports to WebDriver BiDi that a request whose body was not read failed.
        let realm = Self::readable(&self.response_stream.borrow())
            .or_else(|| Self::readable(&self.request_stream))
            .map(|stream| stream.realm());
        if let (Some(controller), Some(realm)) = (self.controller.get(), realm) {
            controller.abort_with_error(vm, realm, Some(error));
        }

        // 4. Abort the fetch() call with p, request, responseObject, and requestObject’s signal’s abort reason:
        //    https://fetch.spec.whatwg.org/#abort-fetch
        // 1. Reject promise with error.
        // NB: The promise is settled already.

        // 2. If request’s body is non-null and is readable, then cancel request’s body with error.
        if let Some(stream) = Self::readable(&self.request_stream) {
            // AD-HOC: An execution context is required for Promise functions.
            with_temporary_execution_context_and_callbacks(stream.realm(), || {
                stream.with_context(vm, |cx| readable_stream_cancel(cx, stream, error));
            });
        }

        // 3. If responseObject is null, then return.
        // 4. Let response be responseObject’s response.
        // 5. If response’s body is non-null and is readable, then error response’s body with error.
        let response_stream = Self::readable(&self.response_stream.borrow());
        if let Some(stream) = response_stream {
            // AD-HOC: An execution context is required for Promise functions.
            with_temporary_execution_context_and_callbacks(stream.realm(), || ReadableStream::error(stream, vm, error));
        }
    }
}

static FETCH_CALL_CLASS: EmbedderClass<FetchCall> = EmbedderClass::new("FetchCall");

impl EmbedderValue for FetchCall {
    const CLASS: &'static EmbedderClass<Self> = &FETCH_CALL_CLASS;
}

impl FetchCall {
    /// https://fetch.spec.whatwg.org/#concept-request-body
    /// NB: The fetch engine sets the body of the request to null when a redirect turns it into a GET.
    fn request_body(&self) -> Option<&CppBody> {
        if !self.request.has_body() {
            return None;
        }
        self.request_object.associated_body()
    }

    fn controller(&self) -> &CppFetchController {
        self.controller
            .get()
            .expect("the controller of the fetch() call is set")
    }

    /// Whether the abort steps still cancel a request body that script made the stream of, which is the only place the
    /// bytes of such a body are. Script can observe that even if it does not hold the stream.
    fn has_request_stream_to_cancel(&self) -> bool {
        self.request_body()
            .is_some_and(|body| !body.has_source() && body.stream().is_readable())
    }

    /// Runs once all of the response's body has arrived, or the fetch engine is done with the fetch for another reason.
    fn did_end_fetch(vm: &Vm, this: Gc<EmbedderCell<Self>>) {
        this.fetch_ended.set(true);
        this.let_go_if_over(vm);
    }

    /// Has the signal of the Request object and the Response object, which can both outlive the fetch() call by far, let
    /// go of this once the abort steps have nothing left to do but to abort the bodies.
    fn let_go_if_over(&self, vm: &Vm) {
        if !self.fetch_ended.get() || self.response_object.get().is_none() || self.has_request_stream_to_cancel() {
            return;
        }
        self.let_go_of_signal(vm);
        // NB: The body of the response keeps the controller alive.
        self.controller().let_go_of_request();
    }

    fn let_go_of_signal(&self, vm: &Vm) {
        if self.has_request_stream_to_cancel() {
            return;
        }
        let request_body = self.request_body();
        let Some(id) = self.abort_algorithm_id.take() else {
            return;
        };
        let weak_stream_of =
            |body: Option<&CppBody>| body.map_or_else(GcWeak::null, |body| GcWeak::new(vm.heap(), body.stream()));
        let response_object = self.response_object.get();
        let request_stream = weak_stream_of(request_body);
        let response_stream = weak_stream_of(
            response_object
                .as_ref()
                .and_then(|response_object| response_object.associated_body()),
        );
        let controller = WeakCppFetchController::new(vm, self.controller());
        let bodies = FETCHED_BODIES_CLASS.allocate(vm, |_| FetchedBodies {
            controller,
            request_stream,
            response_stream: RefCell::new(response_stream),
        });
        let signal = self.request_object.abort_signal();
        if bodies.are_over() {
            AbortSignal::remove_abort_algorithm(signal, vm, id);
            return;
        }
        if let Some(response_object) = response_object {
            response_object.set_fetched_bodies(vm, bodies, self.controller().clone());
        }
        signal.replace_abort_algorithm(vm, id, AbortAlgorithm::AbortFetchedBodies(bodies));
    }
}

/// Steps 3 and onward of fetch(input, init), given this's relevant realm, p and requestObject,
/// https://fetch.spec.whatwg.org/#dom-global-fetch
pub(crate) fn fetch(vm: &Vm, realm: Gc<Realm>, promise: StoredPromise, request_object: Ref<Request>) {
    // 3. Let request be requestObject’s request.
    // NB: LibFetch's C++ fetch engine fetches a request of its own with the fields of request, which is built below.

    // 4. If requestObject’s signal is aborted, then:
    let signal = request_object.abort_signal();
    if signal.aborted() {
        // 1. Abort the fetch() call with p, request, null, and requestObject’s signal’s abort reason.
        abort_the_fetch_call(
            vm,
            promise,
            request_object.associated_body(),
            None,
            signal.reason().raw(),
        );

        // 2. Return p.
        return;
    }

    // 5. Let globalObject be request’s client’s global object.
    // 6. If globalObject is a ServiceWorkerGlobalScope object, then set request’s service-workers mode to "none".
    // NB: The client of the request of a new Request object is the relevant settings object of this.
    let request = materialize(request_object.request());
    if is_service_worker_global_scope(realm.global_object()) {
        request.set_service_workers_mode(ServiceWorkersMode::None);
    }

    // 7. Let responseObject be null.
    // 8. Let relevantRealm be this’s relevant Realm.
    // 9. Let locallyAborted be false.
    // NOTE: This lets us reject promises with predictable timing, when the request to abort comes from the same thread
    //       as the call to fetch.
    // 10. Let controller be null.
    let fetch_call = FETCH_CALL_CLASS.allocate(vm, |_| FetchCall {
        promise,
        request_object,
        request,
        relevant_realm: realm,
        response_object: RecordedCell::new(None),
        controller: RecordedOnceCell::new(),
        locally_aborted: Cell::new(false),
        abort_algorithm_id: Cell::new(None),
        fetch_ended: Cell::new(false),
    });

    // NB: Step 11 is done out of order so that the controller is non-null when the abort steps run. This is not
    //     observable.

    // 12. Set controller to the result of calling fetch given request and processResponse given response being these
    //     steps:
    // NB: The settings object is used for the steps of fetching that are the same in every wrapper world. The body
    //     streams of the response are created in the relevant realm itself.
    let settings_object = settings_object_of_realm(vm, realm);
    give_request_origin_of_wrapper_world(vm, &fetch_call.request, realm);
    let algorithms = FetchAlgorithms {
        process_response: Some(ProcessResponseSteps::new(vm, FetchCallResponse(fetch_call))),
        // NB: The fetch() call lets go of its signal once its fetch has ended. A fetch that takes the response of a
        //     service worker can end before its body does.
        process_response_end_of_body: Some(ProcessResponseSteps::new(vm, FetchCallEndOfBody(fetch_call))),
        request_body: request_object.associated_body().cloned(),
        body_stream_realm: Some(realm),
        ..FetchAlgorithms::new(BodyIntent::DeliverStreamToConsumerAgent)
    };
    let controller = fetching::fetch(&settings_object, &fetch_call.request, &algorithms, UseParallelQueue::No);
    controller.set_fetch_ended_steps(vm, fetch_call, FetchCall::did_end_fetch);
    let _ = fetch_call.controller.set(controller);

    // 11. Add the following abort steps to requestObject’s signal:
    let abort_steps = OnceSteps::new(vm, AbortOfFetchCall { fetch_call });
    fetch_call.abort_algorithm_id.set(AbortSignal::add_abort_algorithm(
        signal,
        vm,
        AbortAlgorithm::Steps(abort_steps),
    ));

    // 13. Return p.
}

/// The processResponse of a fetch() call.
#[derive(Trace)]
struct FetchCallResponse(Gc<EmbedderCell<FetchCall>>);

impl ProcessResponse for FetchCallResponse {
    fn process_response(&self, vm: &Vm, response: &CppResponseView) {
        process_response(vm, self.0, response);
    }
}

/// The processResponseEndOfBody of a fetch() call, which runs once script has read the response's body to its end, or
/// if there is none.
#[derive(Trace)]
struct FetchCallEndOfBody(Gc<EmbedderCell<FetchCall>>);

impl ProcessResponse for FetchCallEndOfBody {
    fn process_response(&self, vm: &Vm, _: &CppResponseView) {
        // NB: Otherwise FetchCall::did_end_fetch() runs later, as an abort still stops the fetch until then.
        if self.0.controller().did_read_body_to_end() {
            FetchCall::did_end_fetch(vm, self.0);
        }
    }
}

/// The processResponse of step 12 of fetch(input, init), given the fetch() call and the response,
/// https://fetch.spec.whatwg.org/#dom-global-fetch
fn process_response(vm: &Vm, fetch_call: Gc<EmbedderCell<FetchCall>>, response: &CppResponseView) {
    // 1. If locallyAborted is true, then abort these steps.
    if fetch_call.locally_aborted.get() {
        return;
    }

    let record = response.describe();
    let relevant_realm = fetch_call.relevant_realm;
    let promise = fetch_call.promise;

    // AD-HOC: Promise reactions need an execution context and incumbent callback settings.
    with_temporary_execution_context_and_callbacks(relevant_realm, || {
        // 2. If response’s aborted flag is set, then:
        if record.aborted {
            // 1. Let deserializedError be the result of deserialize a serialized abort reason given controller’s
            //    serialized abort reason and relevantRealm.
            // SAFETY: The controller is live, and holds the record, which nothing can replace while it is deserialized.
            let deserialized_error = Root::new(vm, unsafe {
                deserialize_a_serialized_abort_reason(
                    vm,
                    relevant_realm,
                    web_fetch_controller_serialized_abort_reason(fetch_call.controller().as_ptr()),
                )
            });

            // 2. Abort the fetch() call with p, request, responseObject, and deserializedError.
            abort_the_fetch_call(
                vm,
                promise,
                fetch_call.request_body(),
                fetch_call.response_object.get(),
                deserialized_error.value(),
            );
            fetch_call.let_go_of_signal(vm);

            // 3. Abort these steps.
            return;
        }

        // 3. If response is a network error, then reject p with a TypeError and abort these steps.
        if record.is_network_error() {
            let message = record.network_error_message.as_deref().map_or_else(
                || Utf16String::from_ascii(b"Response is a network error"),
                Utf16String::from_utf8,
            );
            promise.reject_with_exception(vm, Exception::TypeError(message));
            fetch_call.let_go_of_signal(vm);
            return;
        }

        // 4. Set responseObject to the result of creating a Response object, given response, "immutable", and
        //    relevantRealm.
        let response_object = Response::create_with_record(vm, record, Guard::Immutable);
        fetch_call.response_object.set(Some(response_object));

        // 5. Resolve p with responseObject.
        let response_value = with_call_context(vm, relevant_realm, |cx| wrap(cx, response_object));
        promise.resolve(vm, Value::from_object(response_value));
        fetch_call.let_go_if_over(vm);
    });
}

/// https://fetch.spec.whatwg.org/#deserialize-a-serialized-abort-reason
///
/// # Safety
///
/// `abort_reason` must be null or an HTML::IPCSerializationRecord that stays live and unchanged for the call.
pub(crate) unsafe fn deserialize_a_serialized_abort_reason(
    vm: &Vm,
    realm: Gc<Realm>,
    abort_reason: *const c_void,
) -> Value {
    // 1. Let fallbackError be an "AbortError" DOMException.
    let fallback_error = exception_value(vm, realm, Exception::dom("AbortError", "Fetch was aborted"));

    // NB: The fallback error stays rooted while the abort reason is deserialized, which can allocate.
    let fallback_error = Root::new(vm, fallback_error);

    // 2. Let deserializedError be fallbackError.
    let mut deserialized_error = fallback_error.value();

    // 3. If abortReason is non-null, then set deserializedError to StructuredDeserialize(abortReason, realm).
    //    If that threw an exception or returned undefined, then set deserializedError to fallbackError.
    if !abort_reason.is_null() {
        let result: WebIdlResult<Value> = {
            with_call_context(vm, realm, |cx| {
                // SAFETY: Guaranteed by the caller.
                unsafe { structured_deserialize_ipc_record(cx, abort_reason) }
            })
        };
        if let Ok(value) = result
            && !value.is_undefined()
        {
            deserialized_error = value;
        }
    }

    // 4. Return deserializedError.
    deserialized_error
}

/// https://fetch.spec.whatwg.org/#abort-fetch
/// NB: request is given as its body, with its stream.
fn abort_the_fetch_call(
    vm: &Vm,
    promise: StoredPromise,
    request_body: Option<&CppBody>,
    response_object: Option<Ref<Response>>,
    error: Value,
) {
    // 1. Reject promise with error.
    // NOTE: This is a no-op if promise has already fulfilled.
    promise.reject(vm, error);

    // 2. If request’s body is non-null and is readable, then cancel request’s body with error.
    if let Some(body) = request_body {
        let stream = body.stream();
        if stream.is_readable() {
            // NOTE: Cancel here is different than the cancel method of stream and refers to
            //       https://streams.spec.whatwg.org/#readablestream-cancel
            stream.with_context(vm, |cx| readable_stream_cancel(cx, stream, error));
        }
    }

    // 3. If responseObject is null, then return.
    let Some(response_object) = response_object else {
        return;
    };

    // 4. Let response be responseObject’s response.
    // 5. If response’s body is non-null and is readable, then error response’s body with error.
    if let Some(body) = response_object.associated_body() {
        let stream = body.stream();
        if stream.is_readable() {
            ReadableStream::error(stream, vm, error);
        }
    }
}

/// Abort the fetch() call when the request’s signal aborts, https://fetch.spec.whatwg.org/#dom-global-fetch
#[derive(Clone, Trace)]
struct AbortOfFetchCall {
    fetch_call: Gc<EmbedderCell<FetchCall>>,
}

impl WaitingSteps for AbortOfFetchCall {
    fn run(self, vm: &Vm) {
        let Self { fetch_call } = self;
        // 1. Set locallyAborted to true.
        fetch_call.locally_aborted.set(true);

        // 2. Assert: controller is non-null.
        // 3. Abort controller with requestObject’s signal’s abort reason.
        let reason = fetch_call.request_object.abort_signal().reason().raw();
        fetch_call
            .controller()
            .abort_with_error(vm, fetch_call.relevant_realm, Some(reason));

        // AD-HOC: An execution context is required for Promise functions.
        with_temporary_execution_context_and_callbacks(fetch_call.relevant_realm, || {
            // 4. Abort the fetch() call with p, request, responseObject, and requestObject’s signal’s abort reason.
            abort_the_fetch_call(
                vm,
                fetch_call.promise,
                fetch_call.request_body(),
                fetch_call.response_object.get(),
                reason,
            );
        });
    }
}
