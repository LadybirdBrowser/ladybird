/*
 * Copyright (c) 2020-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The object element, https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element
//!
//! C++ queues the tasks of the element and fetches its resource, see HTML/HTMLObjectElement.cpp.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashSet;

use libgc_api::Trace;
use liburl_rust::{RustUrl, Url};
use libwebcommon_rust::mime_sniff::mime_type::MimeType;
use libwebcommon_rust::mime_sniff::resource::{SniffingContext, sniff};

use super::box_kinds;
use super::embed;
use super::image_provider::{ElementImage, absent_natural_size, shared_resource_request_for_url};
use super::link::code_points;
use super::navigable_container::{
    self, can_load_document_with_type, content_navigable, content_navigable_completely_finished_loading,
    create_new_child_navigable, destroy_the_child_navigable, inclusive_ancestor_navigables_with_url,
    navigate_content_navigable_with_replace, observe_document_activity,
};
use super::presentational_hints::{attribute, attribute_in_no_namespace, has_attribute};
use super::script::DocumentLoadEventDelayer;
use crate::css::style::bridge::ElementBoxKind;
use crate::css::style::element_facts::{ELEMENT_FACTS_BOX_KIND, record_element_facts};
use crate::dom::dispatch::{ERROR, LOAD, fire_an_event};
use crate::dom::element::{Element, as_element};
use crate::dom::element_objects::{PayloadClass, RustPayload, payload_class};
use crate::dom::hooks::{self, IsSubtreeRoot};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::trace::WrappableMember;
use crate::painting::host::FfiNaturalSize;
use crate::stage::MainThread;
use crate::svg::svg_image_element::ImageElementFetchEnd;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Queues an element task on the DOM manipulation task source that calls
    /// rust_html_object_element_representation_task() with `task_number`, or
    /// rust_html_object_element_representation_task_discarded() if the task never runs.
    fn web_html_object_element_queue_representation_task(object: RawNodeRef, task_number: u64);
    /// Queues an element task on the DOM manipulation task source that calls
    /// rust_html_object_element_load_event_task().
    fn web_html_object_element_queue_load_event_task(object: RawNodeRef);
    /// Fetches `url`, a URL::FFI::RustUrl, for `object`. Calls rust_html_object_element_resource_did_load(),
    /// rust_html_object_element_resource_did_fail() or rust_html_object_element_fetch_stopped() with `fetch_id`.
    fn web_html_object_element_fetch(object: RawNodeRef, url: *const c_void, fetch_id: u64);
    /// Fetches `image_request`, the new HTML::SharedResourceRequest of `object`, if nothing has yet, and calls
    /// rust_html_object_element_image_fetch_ended() once the fetch ends.
    fn web_html_object_element_fetch_image(object: RawNodeRef, image_request: NonNull<c_void>);
    /// Tells style and layout that `object` represents something else.
    fn web_html_object_element_representation_changed(object: RawNodeRef);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Representation {
    Unknown,
    Image,
    ContentNavigable,
    Children,
}

/// The state of an object element.
pub(crate) struct ObjectCore {
    image: ElementImage,
    representation: Cell<Representation>,
    natural_size_of_content_document: Cell<FfiNaturalSize>,
    /// The C++ DOM::DocumentObserver, which is null only until the creation steps of the element ran.
    document_observer: WrappableMember,
    /// The document of the last object representation task queued, while that task has not started yet.
    document_of_queued_representation_task: NodeMember,
    representation_task_count: Cell<u64>,
    load_event_delayers_for_representation_tasks: RefCell<Vec<DocumentLoadEventDelayer>>,
    load_event_delayers_for_resource_loads: RefCell<Vec<DocumentLoadEventDelayer>>,
    /// The resource fetches that still delay the load event, until their response is handled or they're stopped.
    pending_resource_fetches: RefCell<HashSet<u64>>,
    last_resource_fetch_id: Cell<u64>,
}

// SAFETY: Visits the image, the observer and the document in place. The other fields hold no cells, as the delayers
//         hold their documents weakly.
unsafe impl Trace for ObjectCore {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.image.trace(visitor);
        self.document_observer.trace(visitor);
        self.document_of_queued_representation_task.trace(visitor);
    }
}

impl RustPayload for ObjectCore {
    const NAME: &'static str = "HTMLObjectElement";

    fn new() -> Self {
        Self {
            image: ElementImage::default(),
            representation: Cell::new(Representation::Unknown),
            natural_size_of_content_document: Cell::new(absent_natural_size()),
            document_observer: WrappableMember::null(),
            document_of_queued_representation_task: NodeMember::null(),
            representation_task_count: Cell::new(0),
            load_event_delayers_for_representation_tasks: RefCell::default(),
            load_event_delayers_for_resource_loads: RefCell::default(),
            pending_resource_fetches: RefCell::default(),
            last_resource_fetch_id: Cell::new(0),
        }
    }
}

/// The class of the object elements, whose state is an ObjectCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<ObjectCore>();

#[inline(always)]
fn object_core(object: &NodeRef) -> &ObjectCore {
    assert!(object.class_id() == NodeClassId::HTMLObjectElement);
    // SAFETY: The payload of an object element is an ObjectCore.
    unsafe { object.payload::<ObjectCore>() }
}

/// The C++ HTML::SharedResourceRequest of the image that `object` shows, if it has one.
pub(crate) fn resource_request(object: NodeRef) -> Option<NonNull<c_void>> {
    object_core(&object).image.resource_request()
}

pub(crate) fn shows_fallback_content(object: NodeRef) -> bool {
    object_core(&object).representation.get() == Representation::Children
}

/// The natural size of the document that `object` shows in its content navigable, or none where it shows none.
pub(crate) fn natural_size_of_shown_content_document(object: NodeRef) -> Option<FfiNaturalSize> {
    let core = object_core(&object);
    (core.representation.get() == Representation::ContentNavigable).then(|| core.natural_size_of_content_document.get())
}

pub(crate) fn set_natural_size_of_content_document(object: NodeRef, natural_size: FfiNaturalSize) {
    object_core(&object).natural_size_of_content_document.set(natural_size);
}

pub(crate) fn creation_steps(main_thread: &mut MainThread<'_>, object: NodeRef) {
    navigable_container::creation_steps(main_thread, object);

    // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element
    // Whenever one of the following conditions occur:
    // - the element is created,
    // ...the user agent must queue an element task on the DOM manipulation task source given the object element to run
    // the following steps to (re)determine what the object element represents.
    queue_element_task_to_run_object_representation_steps(main_thread, object);

    object_core(&object)
        .document_observer
        .set(observe_document_activity(main_thread, object));
}

pub(crate) fn finalize(object: NodeRef) {
    navigable_container::finalize(object);
    object_core(&object).image.unregister_client(object);
}

pub(crate) fn document_activity_changed(main_thread: &mut MainThread<'_>, object: NodeRef) {
    // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element
    // Whenever one of the following conditions occur:
    // - the element's node document changes whether it is fully active,
    // ...the user agent must queue an element task on the DOM manipulation task source given the object element to run
    // the following steps to (re)determine what the object element represents.
    queue_element_task_to_run_object_representation_steps(main_thread, object);
}

pub(crate) fn adopting_steps(_: &mut MainThread<'_>, object: NodeRef, _old_document: NodeRef) {
    let core = object_core(&object);
    for delayers in [
        &core.load_event_delayers_for_representation_tasks,
        &core.load_event_delayers_for_resource_loads,
    ] {
        let count = delayers.borrow().len();
        let new_delayers = (0..count)
            .map(|_| DocumentLoadEventDelayer::new(object.document()))
            .collect();
        delayers.replace(new_delayers);
    }
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    object: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }

    let name = name.local_name().raw_identity();
    let element = as_element(main_thread, object);
    let has_classid = has_attribute(element, ak::fly_string_raw!("classid"));
    let has_data = has_attribute(element, ak::fly_string_raw!("data"));

    // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element
    // Whenever one of the following conditions occur:
    if
    // - the element's classid attribute is set, changed, or removed,
    name == ak::fly_string_raw!("classid")
        // - the element's classid attribute is not present, and its data attribute is set, changed, or removed,
        || (!has_classid && name == ak::fly_string_raw!("data"))
        // - neither the element's classid attribute nor its data attribute are present, and its type attribute is set,
        //   changed, or removed,
        || (!has_classid && !has_data && name == ak::fly_string_raw!("type"))
    {
        // ...the user agent must queue an element task on the DOM manipulation task source given the object element to
        // run the following steps to (re)determine what the object element represents.
        queue_element_task_to_run_object_representation_steps(main_thread, object);
    }
}

pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    object: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    destroy_the_child_navigable(main_thread, object);
}

pub(crate) fn box_kind(element: Element<'_>) -> ElementBoxKind {
    let object = NodeRef::from(element.node());
    let core = object_core(&object);
    match core.representation.get() {
        Representation::Children => box_kinds::html_element(element),
        Representation::ContentNavigable => ElementBoxKind::NavigableContainerViewport,
        Representation::Image => {
            if core.image.image_data().is_some() {
                ElementBoxKind::Image
            } else {
                ElementBoxKind::NoBox
            }
        }
        // AD-HOC: Until it is known what the element represents, it takes the box of an empty content navigable, as it
        //         does in other engines, rather than none.
        Representation::Unknown => ElementBoxKind::NavigableContainerViewport,
    }
}

fn has_ancestor_media_element_or_object_element_not_showing_fallback_content(object: NodeRef) -> bool {
    object.ancestors().any(|ancestor| {
        ancestor.class_id().is_a(NodeClassId::HTMLMediaElement)
            || (ancestor.class_id() == NodeClassId::HTMLObjectElement && !shows_fallback_content(ancestor))
    })
}

fn release_load_event_delay(delayers: &RefCell<Vec<DocumentLoadEventDelayer>>) {
    let delayer = delayers.borrow_mut().pop();
    assert!(delayer.is_some());
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element:queue-an-element-task
fn queue_element_task_to_run_object_representation_steps(main_thread: &mut MainThread<'_>, object: NodeRef) {
    let document = object.document();

    // AD-HOC: If the document isn't fully active, this task will never run, and we will indefinitely delay the load
    //         event.
    if !hooks::is_fully_active(main_thread, document) {
        return;
    }

    // OPTIMIZATION: A queued task that has not started yet reads the element's state when it runs, so another task
    //               would only repeat its work. It would also fetch the resource a second time.
    // NB: A task queued before the element moved to another document stays with that document, which may never run
    //     it, so the element's new document queues a task of its own.
    let core = object_core(&object);
    if core.document_of_queued_representation_task.get() == Some(document.pointer()) {
        return;
    }
    core.document_of_queued_representation_task
        .set(Some(document.pointer()));
    let task_number = core.representation_task_count.get() + 1;
    core.representation_task_count.set(task_number);

    // This task being queued or actively running must delay the load event of the element's node document.
    let delayer = DocumentLoadEventDelayer::new(document);
    core.load_event_delayers_for_representation_tasks
        .borrow_mut()
        .push(delayer);
    // SAFETY: The element is live.
    unsafe { web_html_object_element_queue_representation_task(object, task_number) };
}

fn representation_task_started_or_discarded(core: &ObjectCore, task_number: u64) {
    if core.representation_task_count.get() == task_number {
        core.document_of_queued_representation_task.set(None);
    }
}

/// # Safety
///
/// `object` must be a live object element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_object_element_representation_task(object: &NodeCell, task_number: u64) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, object) = unsafe { main_thread_and_node(object) };
    let core = object_core(&object);
    representation_task_started_or_discarded(core, task_number);
    run_object_representation_steps(&mut main_thread, object);
    release_load_event_delay(&core.load_event_delayers_for_representation_tasks);
}

/// # Safety
///
/// As for [`rust_html_object_element_representation_task`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_object_element_representation_task_discarded(object: &NodeCell, task_number: u64) {
    // SAFETY: Guaranteed by the caller.
    let (_, object) = unsafe { main_thread_and_node(object) };
    let core = object_core(&object);
    representation_task_started_or_discarded(core, task_number);
    release_load_event_delay(&core.load_event_delayers_for_representation_tasks);
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element:queue-an-element-task
fn run_object_representation_steps(main_thread: &mut MainThread<'_>, object: NodeRef) {
    // FIXME: 1. If the user has indicated a preference that this object element's fallback content be shown instead of
    //           the element's usual behavior, then jump to the step below labeled fallback.

    // 2. If the element has an ancestor media element, or has an ancestor object element that is not showing its
    //    fallback content, or if the element is not in a document whose browsing context is non-null, or if the
    //    element's node document is not fully active, or if the element is still in the stack of open elements of
    //    an HTML parser or XML parser, or if the element is not being rendered, then jump to the step below labeled
    //    fallback.
    // FIXME: Handle the element being in the stack of open elements.
    // FIXME: Handle the element not being rendered.
    if !object.document_core().has_browsing_context() || !hooks::is_fully_active(main_thread, object.document()) {
        run_object_representation_fallback_steps(main_thread, object);
        return;
    }
    if has_ancestor_media_element_or_object_element_not_showing_fallback_content(object) {
        run_object_representation_fallback_steps(main_thread, object);
        return;
    }

    // 3. If the data attribute is present and its value is not the empty string:
    if let Some(data) = data_attribute(main_thread, object).filter(|data| !data.is_empty()) {
        // 1. If the type attribute is present and its value is not a type that the user agent supports, then the user
        //    agent may jump to the step below labeled fallback without fetching the content to examine its real type.

        // 2. Let url be the result of encoding-parsing a URL given the data attribute's value, relative to the
        //    element's node document.
        let url = hooks::encoding_parse_url(main_thread, object, &data);

        // 3. If url is failure, then fire an event named error at the element and jump to the step below labeled
        //    fallback.
        let Some(url) = url else {
            fire_an_event(main_thread, object, ERROR, 0);
            run_object_representation_fallback_steps(main_thread, object);
            return;
        };

        // 4. Let request be a new request whose URL is url, client is the element's node document's relevant settings
        //    object, destination is "object", credentials mode is "include", mode is "navigate", initiator type is
        //    "object", and whose use-URL-credentials flag is set.
        // NB: C++ makes the request.

        // NB: Each fetch releases its load event delay once, when its response is handled or when it's stopped,
        //     whichever comes first. Anything that arrives for it after that is ignored.
        let core = object_core(&object);
        let fetch_id = core.last_resource_fetch_id.get() + 1;
        core.last_resource_fetch_id.set(fetch_id);
        core.pending_resource_fetches.borrow_mut().insert(fetch_id);

        // 5. Fetch request.
        let url = RustUrl::from_url(&url);
        // SAFETY: The element is live, and the URL lives for the call.
        unsafe { web_html_object_element_fetch(object, (&raw const url).cast(), fetch_id) };

        //    Fetching the resource must delay the load event of the element's node document until the task that is
        //    queued by the networking task source once the resource has been fetched (defined next) has been run.
        let delayer = DocumentLoadEventDelayer::new(object.document());
        core.load_event_delayers_for_resource_loads.borrow_mut().push(delayer);

        // 6. If the resource is not yet available (e.g. because the resource was not available in the cache, so that
        //    loading the resource required making a request over the network), then jump to the step below labeled
        //    fallback. The task that is queued by the networking task source once the resource is available must
        //    restart this algorithm from this step. Resources can load incrementally; user agents may opt to consider
        //    a resource "available" whenever enough data has been obtained to begin processing the resource.

        // NOTE: The request is always asynchronous, even if it is cached or succeeded/failed immediately. Allow the
        //       response callback to invoke the fallback steps. This prevents the fallback layout from flashing very
        //       briefly between here and the resource loading.
        return;
    }

    run_object_representation_fallback_steps(main_thread, object);
}

fn data_attribute(main_thread: &MainThread<'_>, object: NodeRef) -> Option<ak::Utf16String> {
    attribute(as_element(main_thread, object), ak::fly_string_raw!("data")).map(|value| value.to_utf16_string())
}

/// Returns whether the fetch `fetch_id` of `object` was still pending.
fn take_pending_fetch(object: NodeRef, fetch_id: u64) -> bool {
    object_core(&object)
        .pending_resource_fetches
        .borrow_mut()
        .remove(&fetch_id)
}

/// # Safety
///
/// As for [`rust_html_object_element_representation_task`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_object_element_fetch_stopped(object: &NodeCell, fetch_id: u64) {
    // SAFETY: Guaranteed by the caller.
    let (_, object) = unsafe { main_thread_and_node(object) };

    // AD-HOC: A stopped fetch, such as one of a document that was stopped, never processes its response. Stop
    //         delaying the load event on it then, as if the user agent had given up on loading it.
    if take_pending_fetch(object, fetch_id) {
        release_load_event_delay(&object_core(&object).load_event_delayers_for_resource_loads);
    }
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element:concept-event-fire-2
///
/// # Safety
///
/// As for [`rust_html_object_element_representation_task`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_object_element_resource_did_fail(object: &NodeCell, fetch_id: u64) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, object) = unsafe { main_thread_and_node(object) };
    if !take_pending_fetch(object, fetch_id) {
        return;
    }

    // 3.7. If the load failed (e.g. there was an HTTP 404 error, there was a DNS error), fire an event named error at
    //      the element, then jump to the step below labeled fallback.
    fire_an_event(&mut main_thread, object, ERROR, 0);
    run_object_representation_fallback_steps(&mut main_thread, object);

    release_load_event_delay(&object_core(&object).load_event_delayers_for_resource_loads);
}

/// Runs the steps of `object` for the resource `data` of the fetch `fetch_id`, whose response has the URL
/// `response_url`, a URL::FFI::RustUrl or null, and `content_type`, the serialization of the MIME type extracted from
/// its header list, or empty on failure.
///
/// # Safety
///
/// As for [`rust_html_object_element_representation_task`], and the caller must keep the URL alive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_object_element_resource_did_load(
    object: &NodeCell,
    fetch_id: u64,
    response_url: *const c_void,
    content_type: ak::Span<'_, u8>,
    data: ak::Span<'_, u8>,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, object) = unsafe { main_thread_and_node(object) };
    if !take_pending_fetch(object, fetch_id) {
        return;
    }

    let content_type = navigable_container::parse_lent_mime_type(content_type);
    match determine_the_resource_type(&main_thread, object, content_type, data.as_slice()) {
        Some(resource_type) => {
            // SAFETY: Guaranteed by the caller.
            let response_url = unsafe { response_url.cast::<RustUrl>().as_ref().map(|url| url.to_url()) };
            run_object_representation_handler_steps(
                &mut main_thread,
                object,
                response_url.as_ref(),
                &resource_type,
                data.as_slice(),
            );
        }
        None => run_object_representation_fallback_steps(&mut main_thread, object),
    }

    release_load_event_delay(&object_core(&object).load_event_delayers_for_resource_loads);
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#object-type-detection
fn determine_the_resource_type(
    main_thread: &MainThread<'_>,
    object: NodeRef,
    content_type: Option<MimeType>,
    data: &[u8],
) -> Option<MimeType> {
    // 3.8. Determine the resource type, as follows:

    // 1. Let the resource type be unknown.
    let mut resource_type = None;

    // FIXME: 2. If the user agent is configured to strictly obey Content-Type headers for this resource, and the
    //           resource has associated Content-Type metadata, then let the resource type be the type specified in the
    //           resource's Content-Type metadata, and jump to the step below labeled handler.

    // 3. Run the appropriate set of steps from the following list:
    let type_attribute = attribute_in_no_namespace(as_element(main_thread, object), ak::fly_string_raw!("type"))
        .map(|value| code_points(value.units()))
        .unwrap_or_default();

    // -> If the resource has associated Content-Type metadata
    if let Some(content_type) = content_type {
        // 1. Let binary be false.
        let mut binary = false;

        // 2. If the type specified in the resource's Content-Type metadata is "text/plain", and the result of applying
        //    the rules for distinguishing if a resource is text or binary to the resource is that the resource is not
        //    text/plain, then set binary to true.
        if content_type.essence().is("text/plain") {
            let computed_type = sniff(
                data,
                SniffingContext::TextOrBinary,
                "",
                Some(content_type.clone()),
                false,
            );
            if !computed_type.essence().is("text/plain") {
                binary = true;
            }
        }

        // 3. If the type specified in the resource's Content-Type metadata is "application/octet-stream", then set
        //    binary to true.
        if content_type.essence().is("application/octet-stream") {
            binary = true;
        }

        // 4. If binary is false, then let the resource type be the type specified in the resource's Content-Type
        //    metadata, and jump to the step below labeled handler.
        if !binary {
            return Some(content_type);
        }

        // 5. If there is a type attribute present on the object element, and its value is not application/octet-stream,
        //    then run the following steps:
        if !type_attribute.is_empty() && !type_attribute.iter().copied().eq("application/octet-stream".chars()) {
            // 1. If the attribute's value is a type that starts with "image/" that is not also an XML MIME type, then
            //    let the resource type be the type specified in that type attribute.
            if type_attribute.starts_with(&['i', 'm', 'a', 'g', 'e', '/']) {
                resource_type = MimeType::parse(&type_attribute).filter(|type_| !type_.essence().is_xml());
            }

            // 2. Jump to the step below labeled handler.
        }
    }
    // -> Otherwise, if the resource does not have associated Content-Type metadata
    else {
        // 1. If there is a type attribute present on the object element, then let the tentative type be the type
        //    specified in that type attribute.
        //    Otherwise, let tentative type be the computed type of the resource.
        let tentative_type = if type_attribute.is_empty() {
            Some(sniff(data, SniffingContext::None, "", None, false))
        } else {
            MimeType::parse(&type_attribute)
        };

        // 2. If tentative type is not application/octet-stream, then let resource type be tentative type and jump to
        //    the step below labeled handler.
        resource_type = tentative_type.filter(|type_| !type_.essence().is("application/octet-stream"));
    }

    resource_type
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#matches-about:blank
fn url_matches_about_blank(url: &Url) -> bool {
    // A URL matches about:blank if its scheme is "about", its path contains a single string "blank", its username and
    // password are the empty string, and its host is null.
    url.scheme() == "about"
        && url.serialize_path() == "blank"
        && url.username().is_empty()
        && url.password().is_empty()
        && url.serialized_host().is_none()
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element:xml-mime-type-2
fn run_object_representation_handler_steps(
    main_thread: &mut MainThread<'_>,
    object: NodeRef,
    response_url: Option<&Url>,
    resource_type: &MimeType,
    data: &[u8],
) {
    // 3.9. Handler: Handle the content as given by the first of the following cases that matches:

    // -> If the resource type is an XML MIME type, or if the resource type does not start with "image/"
    if can_load_document_with_type(resource_type)
        && (resource_type.essence().is_xml() || !resource_type.essence().is_image())
    {
        let url_to_navigate_to = response_url.filter(|url| !url_matches_about_blank(url));

        // AD-HOC: The spec does not stop an object from embedding the document that contains it, so the nesting never
        //         ends and the load event never fires. Matching other engines, allow one level of self-reference and
        //         show the fallback content at the second.
        if let Some(url) = url_to_navigate_to
            && inclusive_ancestor_navigables_with_url(main_thread, object, url) >= 2
        {
            run_object_representation_fallback_steps(main_thread, object);
            return;
        }

        // If the object element's content navigable is null, then create a new child navigable for the element.
        // AD-HOC: The spec only gets here for an element "in a document", a legacy term that its use here hasn't been
        //         updated for shadow trees:
        //         https://dom.spec.whatwg.org/#in-a-document
        //         So an object in a shadow tree gets its navigable once it's connected, the same as one in the document
        //         tree.
        if content_navigable(object).is_none() && object.is_connected() {
            create_new_child_navigable(main_thread, object);
        }

        // NOTE: Creating a new nested browsing context can fail if the document is not attached to a browsing context
        if content_navigable(object).is_none() {
            return;
        }

        // Let response be the response from fetch.

        // If response's URL does not match about:blank, then navigate the element's content navigable to response's URL
        // using the element's node document, with historyHandling set to "replace".
        if let Some(url) = url_to_navigate_to {
            navigate_content_navigable_with_replace(main_thread, object, url);
        } else if response_url.is_some() {
            content_navigable_completely_finished_loading(main_thread, object);
        }

        // The object element represents its content navigable.
        run_object_representation_completed_steps(main_thread, object, Representation::ContentNavigable);
    }
    // -> If the resource type starts with "image/", and support for images has not been disabled
    // FIXME: Handle disabling image support.
    else if resource_type.essence().is_image() {
        // Destroy a child navigable given the object element.
        destroy_the_child_navigable(main_thread, object);

        // Apply the image sniffing rules to determine the type of the image.
        // The object element represents the specified image.
        // If the image cannot be rendered, e.g. because it is malformed or in an unsupported format, jump to the step
        // below labeled fallback.
        // AD-HOC: The spec only jumps to fallback here. But an empty image is a resource that failed to load, so fire
        //         error first, as for any other.
        if data.is_empty() {
            fire_an_event(main_thread, object, ERROR, 0);
            run_object_representation_fallback_steps(main_thread, object);
            return;
        }

        load_image(main_thread, object);
    }
    // -> Otherwise
    else {
        // The given resource type is not supported. Jump to the step below labeled fallback.
        run_object_representation_fallback_steps(main_thread, object);
    }
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element:the-object-element-15
fn run_object_representation_completed_steps(
    main_thread: &mut MainThread<'_>,
    object: NodeRef,
    representation: Representation,
) {
    // 3.10. The element's contents are not part of what the object element represents.

    // 3.11. If the object element does not represent its content navigable, then once the resource is completely
    //       loaded, queue an element task on the DOM manipulation task source given the object element to fire an event
    //       named load at the element.
    if representation != Representation::ContentNavigable {
        // SAFETY: The element is live.
        unsafe { web_html_object_element_queue_load_event_task(object) };
    }

    update_layout_and_child_objects(main_thread, object, representation);

    // 3.12. Return.
}

/// # Safety
///
/// As for [`rust_html_object_element_representation_task`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_object_element_load_event_task(object: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, object) = unsafe { main_thread_and_node(object) };
    fire_an_event(&mut main_thread, object, LOAD, 0);
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element:the-object-element-18
fn run_object_representation_fallback_steps(main_thread: &mut MainThread<'_>, object: NodeRef) {
    // 4. Fallback: The object element represents the element's children. This is the element's fallback content.
    //    Destroy a child navigable given the element.
    destroy_the_child_navigable(main_thread, object);

    update_layout_and_child_objects(main_thread, object, Representation::Children);
}

fn load_image(main_thread: &mut MainThread<'_>, object: NodeRef) {
    // FIXME: This currently reloads the image instead of reusing the resource we've already downloaded.
    let data = data_attribute(main_thread, object).unwrap_or_default();
    let Some(url) = hooks::encoding_parse_url(main_thread, object, &data) else {
        run_object_representation_fallback_steps(main_thread, object);
        return;
    };

    let core = object_core(&object);
    let delayer = DocumentLoadEventDelayer::new(object.document());
    core.load_event_delayers_for_resource_loads.borrow_mut().push(delayer);

    let request = shared_resource_request_for_url(object.document(), &url);
    core.image.set_resource_request(object, Some(request));
    // An image representation has a box only once the new request has image data.
    record_element_facts(main_thread, object, ELEMENT_FACTS_BOX_KIND);
    // SAFETY: The element is live, and keeps its resource request alive.
    unsafe { web_html_object_element_fetch_image(object, request) };
}

/// # Safety
///
/// As for [`rust_html_object_element_representation_task`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_object_element_image_fetch_ended(
    object: &NodeCell,
    fetch_end: ImageElementFetchEnd,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, object) = unsafe { main_thread_and_node(object) };
    let core = object_core(&object);
    match fetch_end {
        ImageElementFetchEnd::Loaded => {
            core.image.register_client(object);
            run_object_representation_completed_steps(&mut main_thread, object, Representation::Image);
        }
        ImageElementFetchEnd::Failed => run_object_representation_fallback_steps(&mut main_thread, object),
        ImageElementFetchEnd::Stopped => {}
    }
    release_load_event_delay(&core.load_event_delayers_for_resource_loads);
}

fn update_layout_and_child_objects(main_thread: &mut MainThread<'_>, object: NodeRef, representation: Representation) {
    let core = object_core(&object);
    if representation == Representation::Children {
        for child in object.children() {
            if child.class_id() == NodeClassId::HTMLObjectElement {
                queue_element_task_to_run_object_representation_steps(main_thread, child);
            }
        }
        if core.representation.get() != Representation::Children {
            for descendant in object.descendants() {
                if descendant.class_id() == NodeClassId::HTMLEmbedElement {
                    embed::ancestor_object_started_showing_fallback_content(main_thread, descendant);
                }
            }
        }
    }

    core.representation.set(representation);
    // The representation decides which box the element asks for, and what that box is sized from.
    record_element_facts(main_thread, object, ELEMENT_FACTS_BOX_KIND);
    // SAFETY: The element is live.
    unsafe { web_html_object_element_representation_changed(object) };
}
