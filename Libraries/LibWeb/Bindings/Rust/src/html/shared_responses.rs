/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The responses that the requests of a document share while it loads.
//!
//! AD-HOC: A document that is still loading uses a script, a style sheet or a font that it has fetched, or is fetching,
//!         again for each equal request, whatever the response says about its freshness. Images have the list of
//!         available images for this:
//!         https://html.spec.whatwg.org/multipage/images.html#the-list-of-available-images
//!
//! Each request still runs main fetch with its own checks, which gets the response the way it gets that of a preload.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;

use libhttp_rust::cache::{contains_cache_control_directive, vary_field_names};
use libhttp_rust::header_list::HeaderListView;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Trace, Vm};
use libsnapshot_rust::Writer;
use libweb_rust::dom::bindings::{self as dom_bindings, KeptObject, OnMainThreadByContract};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::dom::document::{CppDocument, document_of};
use crate::fetch::infrastructure::http::requests::{CppRequest, describe};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::{CppResponse, ImmutableBytes};
use crate::fetch::response::is_ok_status;
use crate::html::preload_entry::{OnResponseAvailable, PreloadKey};
use crate::html::request_fields::RequestFields;
use libweb_rust::dom::node::NodeCell;

/// How far the fetch of a shared response has come.
enum State {
    AwaitingHeaders,
    /// The headers have arrived, which vary on the fields with these names.
    AwaitingBody {
        varied_names: Vec<Vec<u8>>,
    },
    Available {
        varied_names: Vec<Vec<u8>>,
        response: CppResponse,
    },
    /// The response is only for the request that it was fetched for.
    NotShareable,
    /// The fetch gave no response of use, and the next one may.
    Failed,
}

/// Another request that waits for the response.
#[derive(Trace)]
struct WaitingRequest {
    #[gc(untraced)]
    fields: RequestFields,
    on_response_available: OnResponseAvailable,
}

/// The response of a fetch of a document that is still loading, for the equal requests of the document.
#[derive(Trace)]
struct SharedResponse {
    /// The fields of the request that the response is fetched for.
    #[gc(untraced)]
    fields: RequestFields,

    #[gc(untraced)]
    state: RefCell<State>,

    waiting_requests: GcRefCell<Vec<WaitingRequest>>,

    /// Whether the load of the document has ended, so that only the requests that already wait get the response.
    #[gc(untraced)]
    load_has_ended: Cell<bool>,
}

type SharedResponseRef = Gc<EmbedderCell<SharedResponse>>;

static SHARED_RESPONSE_CLASS: EmbedderClass<SharedResponse> = EmbedderClass::new("SharedResponse");

impl EmbedderValue for SharedResponse {
    const CLASS: &'static EmbedderClass<Self> = &SHARED_RESPONSE_CLASS;
}

impl SharedResponse {
    /// Takes the first waiting request that `matches` is true of off the list.
    // NB: The requests are taken one by one, as the garbage collector does not see those in a list on the stack.
    fn take_waiting_request(&self, vm: &Vm, matches: impl Fn(&WaitingRequest) -> bool) -> Option<WaitingRequest> {
        let index = self.waiting_requests.borrow().iter().position(matches)?;
        Some(self.waiting_requests.borrow_mut(vm).remove(index))
    }

    /// Lets the requests that wait for the response fetch on their own.
    fn give_up(&self, vm: &Vm, state: State) {
        self.state.replace(state);
        while let Some(request) = self.take_waiting_request(vm, |_| true) {
            request.on_response_available.call(None);
        }
    }

    fn is_pending(&self) -> bool {
        matches!(
            &*self.state.borrow(),
            State::AwaitingHeaders | State::AwaitingBody { .. }
        )
    }

    /// Whether `request` uses the response, which on_response_available is called with once it is there.
    fn use_for(&self, vm: &Vm, request: &CppRequest, on_response_available: OnResponseAvailable) -> bool {
        let fields = RequestFields::of(request);
        let response = match &*self.state.borrow() {
            State::NotShareable | State::Failed => return false,
            State::AwaitingHeaders => None,
            State::AwaitingBody { varied_names } => {
                if !fields.match_for(&self.fields, varied_names) {
                    return false;
                }
                None
            }
            State::Available { varied_names, response } => {
                if !fields.match_for(&self.fields, varied_names) {
                    return false;
                }
                // NB: Main fetch changes the response that it is given.
                Some(response.clone_response())
            }
        };
        match response {
            Some(response) => on_response_available.call(Some(&response)),
            None => self.waiting_requests.borrow_mut(vm).push(WaitingRequest {
                fields,
                on_response_available,
            }),
        }
        true
    }

    fn did_receive_headers(&self, vm: &Vm, response: &CppResponseView) {
        if !self.is_pending() {
            return;
        }
        // NB: A failed response may differ the next time.
        let response = response.describe_without_body();
        if response.is_network_error() || !is_ok_status(response.unsafe_response().status) {
            self.give_up(vm, State::Failed);
            return;
        }

        let header_list = response.unsafe_response().header_list.borrow();
        let is_no_store = header_list
            .get(b"Cache-Control")
            .is_some_and(|cache_control| contains_cache_control_directive(&cache_control, b"no-store"));
        // NB: As for a speculative fetch, a response that varies on cookies has no field names.
        let varied_names = vary_field_names(&*header_list).filter(|_| !is_no_store);
        let Some(mut varied_names) = varied_names else {
            self.give_up(vm, State::NotShareable);
            return;
        };
        // NB: The Content Security Policy checks a response after a redirect less strictly, by the redirect count of its
        //     request, which a request that is given the response does not have.
        if response.unsafe_response().url_list.len() > 1 {
            self.give_up(vm, State::NotShareable);
            return;
        }
        varied_names.retain(|name| name != b"accept-encoding");

        while let Some(request) =
            self.take_waiting_request(vm, |request| !request.fields.match_for(&self.fields, &varied_names))
        {
            request.on_response_available.call(None);
        }
        self.state.replace(State::AwaitingBody { varied_names });
    }

    /// The body is none if there is none, or if reading it failed.
    fn did_receive_body(&self, vm: &Vm, response: &CppResponseView, body_bytes: Option<&ImmutableBytes>) {
        if !self.is_pending() {
            return;
        }
        let Some(body_bytes) = body_bytes else {
            self.give_up(vm, State::Failed);
            return;
        };
        let State::AwaitingBody { varied_names } = self.state.replace(State::NotShareable) else {
            unreachable!("the headers arrive before the body");
        };

        // NB: Keep the filtered response, which main fetch uses as is. Unfiltered, it would be treated as same-origin.
        let response = CppResponse::clone_of(response);
        response.set_unsafe_body(body_bytes);
        while let Some(request) = self.take_waiting_request(vm, |_| true) {
            request.on_response_available.call(Some(&response.clone_response()));
        }
        if !self.load_has_ended.get() {
            self.state.replace(State::Available { varied_names, response });
        }
    }

    fn did_stop_fetch(&self, vm: &Vm) {
        if self.is_pending() {
            self.give_up(vm, State::Failed);
        }
    }

    fn did_end_load(&self) {
        self.load_has_ended.set(true);
        if !self.is_pending() {
            self.state.replace(State::NotShareable);
        }
    }
}

#[derive(Trace)]
struct SharedResponses {
    entries: GcRefCell<HashMap<PreloadKey, SharedResponseRef>>,

    /// Whether the load of the document has ended. NB: That of an aborted document can end without it ever being
    /// completely loaded.
    #[gc(untraced)]
    load_has_ended: Cell<bool>,
}

static SHARED_RESPONSES_CLASS: EmbedderClass<SharedResponses> = EmbedderClass::new("SharedResponses");

impl EmbedderValue for SharedResponses {
    const CLASS: &'static EmbedderClass<Self> = &SHARED_RESPONSES_CLASS;
}

fn shared_responses_if_any(document: &CppDocument) -> Option<Gc<EmbedderCell<SharedResponses>>> {
    // SAFETY: Documents live on the main thread.
    let cx = unsafe { OnMainThreadByContract::new() };
    let responses = dom_bindings::kept_object_if_any(cx, document.cell(), KeptObject::SharedResponses)?;
    // SAFETY: The document keeps a live cell of the class.
    Some(unsafe { Gc::from_non_null(responses.cast()) })
}

/// Refuses a page with a fetch that requests wait for. The responses of a document whose load has ended are of no use
/// to a later request.
pub(crate) fn refuse_responses_that_requests_wait_for(document: &CppDocument, writer: &mut Writer<'_>) {
    let is_in_use = shared_responses_if_any(document).is_some_and(|responses| {
        !responses.load_has_ended.get() || responses.entries.borrow().values().any(|entry| entry.is_pending())
    });
    if is_in_use {
        writer.refuse_for_now("a response that requests of the page share");
    }
}

fn shared_responses(vm: &Vm, document: &CppDocument) -> Gc<EmbedderCell<SharedResponses>> {
    // SAFETY: Documents live on the main thread, and the document keeps a live cell of the class.
    unsafe {
        let responses = dom_bindings::kept_object(
            OnMainThreadByContract::new(),
            document.cell(),
            KeptObject::SharedResponses,
            || {
                SHARED_RESPONSES_CLASS
                    .allocate(vm, |_| SharedResponses {
                        entries: GcRefCell::default(),
                        load_has_ended: Cell::new(false),
                    })
                    .as_non_null()
                    .cast()
            },
        );
        Gc::from_non_null(responses.cast())
    }
}

/// Whether `request`, for a resource that a document may share, uses the response of an equal request of the document,
/// which on_response_available, a GC::Function<void(RefPtr<Fetch::Infrastructure::Response>)>, is called with. It is
/// called with null if the request has to fetch on its own after all.
///
/// # Safety
///
/// `request` must be a request that LibWeb hands over a reference to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_use_shared_response(
    document: &LentCppCell<cpp_class::Document>,
    request: *mut c_void,
    on_response_available: &LentCppCell<cpp_class::Cell>,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let request = unsafe { CppRequest::adopt(request) };
    // SAFETY: The request is live.
    let key = PreloadKey::create(&unsafe { describe(request.as_ptr(), None) });
    let entry = shared_responses_if_any(&CppDocument::from_lent(document))
        .and_then(|responses| responses.entries.borrow().get(&key).copied());
    entry.is_some_and(|entry| {
        entry.use_for(
            document.vm(),
            &request,
            OnResponseAvailable(CppCell::from_lent(on_response_available)),
        )
    })
}

/// The entry that shares the response of the fetch of `request`, which is about to start, with the equal requests that
/// the document makes later. Null if the load of the document has ended, or if there is an entry for them already.
///
/// # Safety
///
/// `request` must be a request that LibWeb hands over a reference to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_share_response(
    document: &LentCppCell<cpp_class::Document>,
    request: *mut c_void,
) -> *mut c_void {
    let vm = document.vm();
    // SAFETY: Guaranteed by the caller.
    let request = unsafe { CppRequest::adopt(request) };
    let document = CppDocument::from_lent(document);
    if document.is_completely_loaded() {
        return core::ptr::null_mut();
    }
    let responses = shared_responses(vm, &document);
    if responses.load_has_ended.get() {
        return core::ptr::null_mut();
    }

    // SAFETY: The request is live.
    let key = PreloadKey::create(&unsafe { describe(request.as_ptr(), None) });
    let entry = responses.entries.borrow().get(&key).copied();
    if entry.is_some_and(|entry| !matches!(&*entry.state.borrow(), State::Failed)) {
        return core::ptr::null_mut();
    }

    let entry = SHARED_RESPONSE_CLASS.allocate(vm, |_| SharedResponse {
        fields: RequestFields::of(&request),
        state: RefCell::new(State::AwaitingHeaders),
        waiting_requests: GcRefCell::default(),
        load_has_ended: Cell::new(false),
    });
    responses.entries.borrow_mut(vm).insert(key, entry);
    entry.as_ptr().cast()
}

/// # Safety
///
/// `entry` must be one that web_html_share_response() returned, and live.
unsafe fn entry_from_abi(entry: NonNull<c_void>) -> SharedResponseRef {
    // SAFETY: Guaranteed by the caller.
    unsafe { Gc::from_non_null(entry.cast()) }
}

/// # Safety
///
/// `entry` must be one that web_html_share_response() returned, and live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_shared_response_did_receive_headers(
    entry: NonNull<c_void>,
    response: &LentCppCell<cpp_class::ResponseView>,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { entry_from_abi(entry) }.did_receive_headers(response.vm(), &CppResponseView::from_lent(response));
}

/// # Safety
///
/// `entry` must be one that web_html_share_response() returned, and live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_shared_response_did_receive_body(
    entry: NonNull<c_void>,
    response: &LentCppCell<cpp_class::ResponseView>,
    body_bytes: Option<&ImmutableBytes>,
) {
    // SAFETY: Guaranteed by the caller.
    let entry = unsafe { entry_from_abi(entry) };
    entry.did_receive_body(response.vm(), &CppResponseView::from_lent(response), body_bytes);
}

/// # Safety
///
/// `entry` must be one that web_html_share_response() returned, and live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_shared_response_did_stop_fetch(entry: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    unsafe { entry_from_abi(entry) }.did_stop_fetch(Vm::of_this_thread());
}

/// Lets go of the shared responses of a document whose load has ended.
pub(crate) fn stop_sharing_responses(document: &NodeCell) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, document);
    let responses = if document.is_completely_loaded() {
        shared_responses_if_any(&document)
    } else {
        Some(shared_responses(vm, &document))
    };
    let Some(responses) = responses else {
        return;
    };
    responses.load_has_ended.set(true);
    responses.entries.borrow_mut(vm).retain(|_, entry| {
        entry.did_end_load();
        false
    });
}
