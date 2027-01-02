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
use ak::time::Duration;
use libfetch_rust::infrastructure::http::request::{CredentialsMode, Destination as RecordDestination, Mode};
use libhttp_rust::header::Header;
use libhttp_rust::header_list::HeaderList;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Trace, Vm};
use libsnapshot_rust::Writer;
use liburl_rust::Url;
use libweb_rust::dom::bindings::{self as dom_bindings, KeptObject, OnMainThreadByContract};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::promise::WaitingSteps;
use crate::dom::document::{CppDocument, document_of};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::requests::{CppRequest, Destination, InfrastructureRequest, describe};
use crate::fetch::infrastructure::http::responses::CppResponse;
use crate::html::fetching::SpeculativeCompilation;
pub(crate) use crate::html::request_fields::RequestFields;
use crate::platform::timer::CppTimer;
use libweb_rust::dom::node::NodeCell;

unsafe extern "C" {
    /// Calls `on_field` with the name and the value of each header field that fetching the request now would send, as far
    /// as it can differ from that of an earlier request of the same client that has the same preload key.
    fn web_fetch_request_fields_to_match_with_vary(
        request: *mut c_void,
        fields: *mut c_void,
        on_field: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>, ak::Span<'_, u8>),
    );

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
pub(crate) struct OnResponseAvailable(pub(super) CppCell);

impl OnResponseAvailable {
    pub(crate) fn call(&self, response: Option<&CppResponse>) {
        let response = response.map_or(core::ptr::null_mut(), CppResponse::as_ptr);
        // SAFETY: The function is live, and the response is lent for the call.
        unsafe { web_fetch_call_on_preloaded_response_available(self.0.as_ptr(), response) };
    }
}

impl RequestFields {
    /// Those that `request` would send if it was fetched now.
    pub(crate) fn of(request: &CppRequest) -> Self {
        unsafe extern "C" fn on_field(fields: *mut c_void, name: ak::Span<'_, u8>, value: ak::Span<'_, u8>) {
            // SAFETY: fields is the header list of the caller, and LibWeb lends the name and the value for the call.
            unsafe { &mut *fields.cast::<HeaderList>() }.append(Header::new(name.as_slice(), value.as_slice()));
        }
        let mut fields = HeaderList::new();
        // SAFETY: The request is live, and the header list outlives the call.
        unsafe {
            web_fetch_request_fields_to_match_with_vary(request.as_ptr(), (&raw mut fields).cast(), on_field);
        }
        Self(fields)
    }
}

/// AD-HOC: What a speculative entry needs to tell whether its response is one for the request of a consumer, as the
///         preload key does not hold the header fields that the response may vary on.
struct VaryMatching {
    /// The fields of the request of the speculative fetch.
    fields: RequestFields,

    /// The names of the fields that the response varies on, once its headers arrived.
    varied_names: RefCell<Option<Vec<Vec<u8>>>>,

    /// The fields of the request of a consumer that waits for the response.
    consumer_fields: RefCell<Option<RequestFields>>,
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

    /// AD-HOC: Not null if this entry offers a speculative fetch's response to the normal parser's fetch.
    #[gc(untraced)]
    vary_matching: Option<VaryMatching>,

    /// AD-HOC: Whether the parser that a speculative entry was for ended before anything consumed it.
    discarded: Cell<bool>,

    /// AD-HOC: The compilation of the response of a speculative entry, if that is a classic script.
    compilation: GcRefCell<Option<Gc<EmbedderCell<SpeculativeCompilation>>>>,

    /// AD-HOC: How many times the entry was found there to be consumed as unused entries were looked for.
    times_found_unused: Cell<u32>,
}

pub(crate) type PreloadEntryRef = Gc<EmbedderCell<PreloadEntry>>;

static PRELOAD_ENTRY_CLASS: EmbedderClass<PreloadEntry> = EmbedderClass::new("PreloadEntry");

impl EmbedderValue for PreloadEntry {
    const CLASS: &'static EmbedderClass<Self> = &PRELOAD_ENTRY_CLASS;
}

impl PreloadEntry {
    /// A new preload entry whose integrity metadata is `integrity_metadata`.
    pub(crate) fn create(vm: &Vm, integrity_metadata: Utf16String) -> PreloadEntryRef {
        Self::allocate(vm, integrity_metadata, None)
    }

    /// A new preload entry that offers the response of a speculative fetch, whose request sends `fields`, to the normal
    /// parser's fetch.
    pub(crate) fn create_speculative(vm: &Vm, fields: RequestFields) -> PreloadEntryRef {
        let vary_matching = VaryMatching {
            fields,
            varied_names: RefCell::new(None),
            consumer_fields: RefCell::new(None),
        };
        Self::allocate(vm, Utf16String::default(), Some(vary_matching))
    }

    fn allocate(vm: &Vm, integrity_metadata: Utf16String, vary_matching: Option<VaryMatching>) -> PreloadEntryRef {
        PRELOAD_ENTRY_CLASS.allocate(vm, |_| Self {
            integrity_metadata,
            response: RefCell::new(None),
            on_response_available: GcRefCell::default(),
            cancelled: Cell::new(false),
            controller: GcRefCell::default(),
            vary_matching,
            discarded: Cell::new(false),
            compilation: GcRefCell::default(),
            times_found_unused: Cell::new(0),
        })
    }

    fn is_speculative(&self) -> bool {
        self.vary_matching.is_some()
    }

    /// Tells a speculative entry the names of the fields that its response varies on. Returns false if the response is
    /// not one for the request of the consumer that waits for it.
    pub(crate) fn set_varied_names(&self, varied_names: Vec<Vec<u8>>) -> bool {
        let Some(vary_matching) = &self.vary_matching else {
            return true;
        };
        let matches = vary_matching
            .consumer_fields
            .take()
            .is_none_or(|fields| fields.match_for(&vary_matching.fields, &varied_names));
        vary_matching.varied_names.replace(Some(varied_names));
        matches
    }

    /// Whether the response is one for `request`, that of a consumer. If a speculative entry can't tell yet, the
    /// consumer has to wait for the response, and set_varied_names() tells.
    fn may_answer(&self, request: &CppRequest) -> bool {
        let Some(vary_matching) = &self.vary_matching else {
            return true;
        };
        match &*vary_matching.varied_names.borrow() {
            Some(varied_names) => {
                varied_names.is_empty() || RequestFields::of(request).match_for(&vary_matching.fields, varied_names)
            }
            None => {
                vary_matching.consumer_fields.replace(Some(RequestFields::of(request)));
                true
            }
        }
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

    /// Whether the parser that the entry was for ended before anything consumed it, so that nothing will.
    pub(crate) fn discarded(&self) -> bool {
        self.discarded.get()
    }

    pub(crate) fn set_compilation(&self, compilation: Option<Gc<EmbedderCell<SpeculativeCompilation>>>) {
        self.compilation.replace(compilation);
    }

    /// Sets the entry's compilation to null, and returns what it was.
    pub(crate) fn take_compilation(&self) -> Option<Gc<EmbedderCell<SpeculativeCompilation>>> {
        self.compilation.replace(None)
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
#[derive(Trace)]
struct MapOfPreloadedResources {
    entries: GcRefCell<HashMap<PreloadKey, PreloadEntryRef>>,

    /// The document whose map this is.
    document: CppDocument,

    /// AD-HOC: Looks for unused entries while the map has any entry, so that a preload that nothing consumes does not
    ///         keep its response for as long as the document lives.
    unused_entries_timer: GcRefCell<Option<CppTimer>>,
    #[gc(untraced)]
    looks_for_unused_entries: Cell<bool>,
    #[gc(untraced)]
    document_was_loaded: Cell<bool>,
}

/// How often unused entries are looked for.
const UNUSED_ENTRIES_INTERVAL: Duration = Duration::from_seconds(10);

/// How many times an entry is found unused before it goes. Counting starts over as the document completes loading, so a
/// consumer has at least one interval after that and after the response arrived.
const TIMES_FOUND_UNUSED_IN_LOADED_DOCUMENT: u32 = 2;

/// As above, for a document that is still loading, or whose load was aborted and never completes.
const TIMES_FOUND_UNUSED_IN_LOADING_DOCUMENT: u32 = 6;

impl MapOfPreloadedResources {
    fn look_for_unused_entries_later(vm: &Vm, this: Gc<EmbedderCell<Self>>) {
        if this.looks_for_unused_entries.replace(true) {
            return;
        }
        let timer = this.unused_entries_timer.borrow().clone();
        let timer = timer.unwrap_or_else(|| {
            let timer = CppTimer::create_restartable(UnusedPreloads { resources: this });
            this.unused_entries_timer.borrow_mut(vm).replace(timer.clone());
            timer
        });
        timer.restart(UNUSED_ENTRIES_INTERVAL);
    }

    fn drop_unused_entries(vm: &Vm, this: Gc<EmbedderCell<Self>>) {
        this.looks_for_unused_entries.set(false);
        let is_loaded = this.document.is_completely_loaded();
        let has_just_loaded = is_loaded && !this.document_was_loaded.replace(is_loaded);
        let most_times = if is_loaded {
            TIMES_FOUND_UNUSED_IN_LOADED_DOCUMENT
        } else {
            TIMES_FOUND_UNUSED_IN_LOADING_DOCUMENT
        };
        this.entries.borrow_mut(vm).retain(|_, entry| {
            // NB: An entry that waits for its response is still being fetched.
            if !entry.has_response() && !entry.cancelled() {
                return true;
            }
            let times = if has_just_loaded {
                1
            } else {
                entry.times_found_unused.get() + 1
            };
            entry.times_found_unused.set(times);
            times < most_times
        });
        if !this.entries.borrow().is_empty() {
            Self::look_for_unused_entries_later(vm, this);
        }
    }
}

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

pub(crate) fn refuse_preloaded_resources(document: &CppDocument, writer: &mut Writer<'_>) {
    if map_of_preloaded_resources(document).is_some_and(|preloads| !preloads.entries.borrow().is_empty()) {
        writer.refuse_for_now("a preloaded resource");
    }
}

pub(crate) fn has_preloaded_resource(document: &CppDocument, key: &PreloadKey) -> bool {
    map_of_preloaded_resources(document).is_some_and(|preloads| preloads.entries.borrow().contains_key(key))
}

/// The entry of the document's map that offers the response of a speculative fetch for `key`, if there is one.
pub(crate) fn speculative_preload_entry(document: &CppDocument, key: &PreloadKey) -> Option<PreloadEntryRef> {
    let entry = map_of_preloaded_resources(document)?
        .entries
        .borrow()
        .get(key)
        .copied()?;
    entry.is_speculative().then_some(entry)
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
                    .allocate(vm, |_| MapOfPreloadedResources {
                        entries: GcRefCell::default(),
                        document: document.clone(),
                        unused_entries_timer: GcRefCell::default(),
                        looks_for_unused_entries: Cell::new(false),
                        document_was_loaded: Cell::new(false),
                    })
                    .as_non_null()
                    .cast()
            },
        );
        Gc::from_non_null(preloads.cast())
    };
    preloads.entries.borrow_mut(vm).insert(key, entry);
    MapOfPreloadedResources::look_for_unused_entries_later(vm, preloads);
}

/// AD-HOC: Speculative fetches' responses that the normal parser didn't use must not be handed to a later fetch.
pub(crate) fn discard_speculative_preloads(document: &NodeCell) {
    let vm = Vm::of_this_thread();
    if let Some(preloads) = map_of_preloaded_resources(&document_of(vm, document)) {
        preloads.entries.borrow_mut(vm).retain(|_, entry| {
            if !entry.is_speculative() {
                return true;
            }
            entry.discarded.set(true);
            entry.set_compilation(None);
            false
        });
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#consume-a-preloaded-resource
/// NB: The request gives the URL, the destination, the mode, the credentials mode and the integrity metadata.
fn consume_a_preloaded_resource(
    vm: &Vm,
    document: &CppDocument,
    request: &CppRequest,
    on_response_available: OnResponseAvailable,
    consumer_is_sync_xhr: bool,
    preload_reports_timing: &mut bool,
) -> bool {
    // 1. Let key be a preload key whose URL is url, destination is destination, mode is mode, and credentials mode is
    //    credentialsMode.
    // SAFETY: The request is live.
    let key = PreloadKey::create(&unsafe { describe(request.as_ptr(), None) });

    // 2. Let preloads be window's associated Document's map of preloaded resources.
    let Some(preloads) = map_of_preloaded_resources(document) else {
        return false;
    };

    // 3. If key does not exist in preloads, then return false.
    // 4. Let entry be preloads[key].
    let Some(entry) = preloads.entries.borrow().get(&key).copied() else {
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
    preloads.entries.borrow_mut(vm).remove(&key);

    // AD-HOC: A cancelled entry has no response to give. Return false, so the consumer fetches on its own.
    if entry.cancelled() {
        return false;
    }

    // AD-HOC: The response of a speculative fetch may be another than the one for the consumer's request, for example
    //         when a script before the element changed the URL of the document, which the request sends as its referrer.
    if !entry.may_answer(request) {
        return false;
    }

    // AD-HOC: A preload reports its own timing to Resource Timing, but a speculative fetch does not. Let the consumer
    //         know, so that it only reports timing when the preload does not.
    *preload_reports_timing = !entry.is_speculative();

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

/// Discard unused entries in the map of preloaded resources, https://html.spec.whatwg.org/multipage/links.html#map-of-preloaded-resources
#[derive(Clone, Copy, Trace)]
struct UnusedPreloads {
    resources: Gc<EmbedderCell<MapOfPreloadedResources>>,
}

impl WaitingSteps for UnusedPreloads {
    fn run(self, vm: &Vm) {
        MapOfPreloadedResources::drop_unused_entries(vm, self.resources);
    }
}
