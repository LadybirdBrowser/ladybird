/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Preloaded resources, https://html.spec.whatwg.org/multipage/links.html#map-of-preloaded-resources

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::collections::HashMap;

use ak::Utf16String;
use libfetch_rust::infrastructure::http::request::{CredentialsMode, Destination as RecordDestination, Mode};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Trace, Vm};
use liburl_rust::Url;
use libweb_rust::dom::bindings::{self as dom_bindings, KeptObject, OnMainThreadByContract};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::dom::document::CppDocument;
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::requests::{CppRequest, Destination, InfrastructureRequest, describe};
use crate::fetch::infrastructure::http::responses::CppResponse;

unsafe extern "C" {
    /// Calls a GC::Function<void(RefPtr<Fetch::Infrastructure::Response>)> with the response, or null.
    fn web_fetch_call_on_preloaded_response_available(on_response_available: *mut c_void, response: *mut c_void);
}

/// https://html.spec.whatwg.org/multipage/links.html#preload-key
#[derive(Clone, PartialEq, Eq, Hash, Trace)]
pub(crate) struct PreloadKey {
    /// URL
    ///     A URL
    #[gc(untraced)]
    url: Url,

    /// destination
    ///     A preload destination
    #[gc(untraced)]
    destination: Option<RecordDestination>,

    /// mode
    ///     A request mode, either "same-origin", "cors", or "no-cors"
    #[gc(untraced)]
    mode: Mode,

    /// credentials mode
    ///     A credentials mode
    #[gc(untraced)]
    credentials_mode: CredentialsMode,
}

impl PreloadKey {
    /// https://html.spec.whatwg.org/multipage/links.html#create-a-preload-key
    pub(crate) fn create(request: &InfrastructureRequest) -> Self {
        // To create a preload key for a request request, return a new preload key whose URL is request's URL,
        // destination is request's destination, mode is request's mode, and credentials mode is request's credentials
        // mode.
        Self {
            url: request.url().clone(),
            destination: request.destination,
            mode: request.mode,
            credentials_mode: request.credentials_mode,
        }
    }
}

/// An algorithm accepting a response or null, a GC::Function of LibWeb.
#[derive(Trace)]
pub(crate) struct OnResponseAvailable(CppCell);

impl OnResponseAvailable {
    pub(crate) fn call(&self, response: Option<&CppResponse>) {
        let response = response.map_or(core::ptr::null_mut(), CppResponse::as_ptr);
        // SAFETY: The function is live, and the response is lent for the call.
        unsafe { web_fetch_call_on_preloaded_response_available(self.0.as_ptr(), response) };
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#preload-entry
#[derive(Trace)]
pub(crate) struct PreloadEntry {
    /// integrity metadata
    ///     A string
    #[gc(untraced)]
    #[allow(dead_code, reason = "FIXME: Consuming a preloaded resource does not match it yet")]
    integrity_metadata: Utf16String,

    /// response
    ///     Null or a response
    #[gc(untraced)]
    response: RefCell<Option<CppResponse>>,

    /// on response available
    ///     Null, or an algorithm accepting a response or null
    /// AD-HOC: It is called with null only for a cancelled entry.
    on_response_available: GcRefCell<Option<OnResponseAvailable>>,

    /// AD-HOC: Whether the preload's fetch was stopped before the entry had a response, or got one that no consumer may
    ///         use. A cancelled entry takes no response, and a consumer fetches on its own instead.
    cancelled: Cell<bool>,

    /// AD-HOC: The controller of the fetch loading this entry. A sync XHR consumer, whose event loop is paused while it's
    ///         blocked, re-targets that fetch thru this, so it delivers its response without the event loop as well; see
    ///         consume_a_preloaded_resource().
    controller: GcRefCell<Option<CppFetchController>>,

    /// AD-HOC: Whether this entry offers a speculative fetch's response to the normal parser's fetch.
    is_speculative: bool,
}

pub(crate) type PreloadEntryRef = Gc<EmbedderCell<PreloadEntry>>;

static PRELOAD_ENTRY_CLASS: EmbedderClass<PreloadEntry> = EmbedderClass::new("PreloadEntry");

impl EmbedderValue for PreloadEntry {
    const CLASS: &'static EmbedderClass<Self> = &PRELOAD_ENTRY_CLASS;
}

impl PreloadEntry {
    /// A new preload entry whose integrity metadata is `integrity_metadata`.
    pub(crate) fn create(vm: &Vm, integrity_metadata: Utf16String) -> PreloadEntryRef {
        Self::allocate(vm, integrity_metadata, false)
    }

    /// A new preload entry that offers the response of a speculative fetch to the normal parser's fetch.
    pub(crate) fn create_speculative(vm: &Vm) -> PreloadEntryRef {
        Self::allocate(vm, Utf16String::default(), true)
    }

    fn allocate(vm: &Vm, integrity_metadata: Utf16String, is_speculative: bool) -> PreloadEntryRef {
        PRELOAD_ENTRY_CLASS.allocate(vm, |_| Self {
            integrity_metadata,
            response: RefCell::new(None),
            on_response_available: GcRefCell::default(),
            cancelled: Cell::new(false),
            controller: GcRefCell::default(),
            is_speculative,
        })
    }

    pub(crate) fn controller(&self) -> Option<CppFetchController> {
        self.controller.borrow().clone()
    }

    pub(crate) fn set_controller(&self, controller: CppFetchController) {
        self.controller.replace(Some(controller));
    }

    pub(crate) fn has_response(&self) -> bool {
        self.response.borrow().is_some()
    }

    pub(crate) fn set_response(&self, response: CppResponse) {
        self.response.replace(Some(response));
    }

    /// Sets the entry's on response available to null, and returns what it was.
    pub(crate) fn take_on_response_available(&self) -> Option<OnResponseAvailable> {
        self.on_response_available.replace(None)
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.get()
    }

    pub(crate) fn cancel(&self) {
        if self.has_response() || self.cancelled() {
            return;
        }
        self.cancelled.set(true);
        if let Some(on_response_available) = self.take_on_response_available() {
            on_response_available.call(None);
        }
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#map-of-preloaded-resources
// FIXME: Entries leak until document destruction if a <link rel=preload> is never consumed.
#[derive(Default, Trace)]
struct MapOfPreloadedResources(GcRefCell<HashMap<PreloadKey, PreloadEntryRef>>);

static MAP_OF_PRELOADED_RESOURCES_CLASS: EmbedderClass<MapOfPreloadedResources> =
    EmbedderClass::new("MapOfPreloadedResources");

impl EmbedderValue for MapOfPreloadedResources {
    const CLASS: &'static EmbedderClass<Self> = &MAP_OF_PRELOADED_RESOURCES_CLASS;
}

/// The document's map of preloaded resources, or None if nothing was added to it yet.
fn map_of_preloaded_resources(document: &CppDocument) -> Option<Gc<EmbedderCell<MapOfPreloadedResources>>> {
    // SAFETY: Documents live on the main thread.
    let cx = unsafe { OnMainThreadByContract::new() };
    let preloads = dom_bindings::kept_object_if_any(cx, document.cell(), KeptObject::MapOfPreloadedResources)?;
    // SAFETY: The document keeps a live cell of the class as its map.
    Some(unsafe { Gc::from_non_null(preloads.cast()) })
}

pub(crate) fn has_preloaded_resource(document: &CppDocument, key: &PreloadKey) -> bool {
    map_of_preloaded_resources(document).is_some_and(|preloads| preloads.0.borrow().contains_key(key))
}

pub(crate) fn set_preloaded_resource(vm: &Vm, document: &CppDocument, key: PreloadKey, entry: PreloadEntryRef) {
    // SAFETY: Documents live on the main thread, and the document keeps a live cell of the class as its map.
    let preloads: Gc<EmbedderCell<MapOfPreloadedResources>> = unsafe {
        let preloads = dom_bindings::kept_object(
            OnMainThreadByContract::new(),
            document.cell(),
            KeptObject::MapOfPreloadedResources,
            || {
                MAP_OF_PRELOADED_RESOURCES_CLASS
                    .allocate(vm, |_| MapOfPreloadedResources::default())
                    .as_non_null()
                    .cast()
            },
        );
        Gc::from_non_null(preloads.cast())
    };
    preloads.0.borrow_mut(vm).insert(key, entry);
}

/// AD-HOC: Speculative fetches' responses that the normal parser didn't use must not be handed to a later fetch.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_discard_speculative_preloads(document: &LentCppCell<cpp_class::Document>) {
    if let Some(preloads) = map_of_preloaded_resources(&CppDocument::from_lent(document)) {
        preloads
            .0
            .borrow_mut(document.vm())
            .retain(|_, entry| !entry.is_speculative);
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#consume-a-preloaded-resource
/// NB: The request gives the URL, the destination, the mode, the credentials mode and the integrity metadata.
fn consume_a_preloaded_resource(
    vm: &Vm,
    document: &CppDocument,
    request: &InfrastructureRequest,
    on_response_available: OnResponseAvailable,
    consumer_is_sync_xhr: bool,
    preload_reports_timing: &mut bool,
) -> bool {
    // 1. Let key be a preload key whose URL is url, destination is destination, mode is mode, and credentials mode is
    //    credentialsMode.
    let key = PreloadKey::create(request);

    // 2. Let preloads be window's associated Document's map of preloaded resources.
    let Some(preloads) = map_of_preloaded_resources(document) else {
        return false;
    };

    // 3. If key does not exist in preloads, then return false.
    // 4. Let entry be preloads[key].
    let Some(entry) = preloads.0.borrow().get(&key).copied() else {
        return false;
    };

    // FIXME: 5. If the result of running match integrity metadata given integrityMetadata and entry's integrity metadata
    //           is false, then return false.

    // AD-HOC: A sync XHR consumer, whose event loop is paused while it's blocked, can't park on an in-flight entry whose
    //         fetch's response has already arrived: Its processing may already be queued against the event loop,
    //         beyond the reach of step 7's re-targeting, so it could not hand the response over. Return false, so
    //         the consumer fetches on its own (as Blink/WebKit have every sync request do; see step 7), and leave the
    //         entry in the map: The preload completes once the loop resumes.
    // AD-HOC: The same goes for an entry whose fetch itself waits for the response of a preload, as the fetch of a
    //         preload link does that has consumed the entry of a speculative fetch. That response comes from a fetch
    //         that step 7 does not re-target, so only the event loop can hand it over.
    if !entry.has_response()
        && consumer_is_sync_xhr
        && entry
            .controller()
            .is_some_and(|controller| controller.response_arrived() || controller.waits_for_preloaded_response())
    {
        return false;
    }

    // 6. Remove preloads[key].
    preloads.0.borrow_mut(vm).remove(&key);

    // AD-HOC: A cancelled entry has no response to give. Return false, so the consumer fetches on its own.
    if entry.cancelled() {
        return false;
    }

    // AD-HOC: A preload reports its own timing to Resource Timing, but a speculative fetch does not. Let the consumer
    //         know, so that it only reports timing when the preload does not.
    *preload_reports_timing = !entry.is_speculative;

    // 7. If entry's response is null, then set entry's on response available to onResponseAvailable.
    if !entry.has_response() {
        entry.on_response_available.replace(Some(on_response_available));

        // AD-HOC: A sync XHR consumer has its event loop paused while it waits, so the preload's fetch, whose response
        //         is otherwise handed over thru event-loop tasks, could never deliver. Move it onto a parallel queue of
        //         its own, with the consumer's body intent: fetch response handover then reads its body and runs its
        //         algorithms without the event loop, as it does for the consumer. Gecko too lets a sync XHR consume an
        //         in-flight preload (XMLHttpRequestMainThread::FindPreload, FetchPreloader::AsyncConsume); Blink never
        //         reuses a resource for a sync request (Resource::CanReuse), and WebKit's sync load bypasses its cache
        //         and preloads (DocumentThreadableLoader::loadRequest).
        if consumer_is_sync_xhr && let Some(controller) = entry.controller() {
            controller.retarget_for_sync_xhr();
        }
    }
    // 8. Otherwise, call onResponseAvailable with entry's response.
    else {
        on_response_available.call(entry.response.borrow().as_ref());
    }

    // 9. Return true.
    true
}

/// # Safety
///
/// `request` must be a request that LibWeb hands over a reference to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_consume_a_preloaded_resource(
    document: &LentCppCell<cpp_class::Document>,
    request: *mut c_void,
    on_response_available: &LentCppCell<cpp_class::Cell>,
    consumer_is_sync_xhr: bool,
    preload_reports_timing: &mut bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let request = unsafe { CppRequest::adopt(request) };
    // SAFETY: The request is live.
    let request = unsafe { describe(request.as_ptr(), None) };
    consume_a_preloaded_resource(
        document.vm(),
        &CppDocument::from_lent(document),
        &request,
        OnResponseAvailable(CppCell::from_lent(on_response_available)),
        consumer_is_sync_xhr,
        preload_reports_timing,
    )
}

/// Null, or the translated destination, which is none for the empty string.
/// https://html.spec.whatwg.org/multipage/links.html#translate-a-preload-destination
pub(crate) fn translate_a_preload_destination(destination: &Utf16String) -> Option<Option<Destination>> {
    // 1. If destination is not a preload destination, then return null.
    // 2. Return the result of translating destination.
    // NB: Translating "fetch" gives the empty string.
    if *destination == "fetch" {
        return Some(None);
    }
    [
        ("font", Destination::Font),
        ("image", Destination::Image),
        ("script", Destination::Script),
        ("style", Destination::Style),
        ("track", Destination::Track),
    ]
    .into_iter()
    .find(|(keyword, _)| *destination == *keyword)
    .map(|(_, destination)| Some(destination))
}
