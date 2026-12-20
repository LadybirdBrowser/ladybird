/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state that the embed, frame, iframe and object elements share as navigable containers,
//! https://html.spec.whatwg.org/multipage/document-sequences.html#navigable-container
//!
//! C++ keeps the navigables, and swaps and destroys the content navigable of a container.

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashSet;

use libgc_api::Trace;
use liburl_rust::{BasicParseOptions, RustUrl, Url, basic_parse};
use libwebcommon_rust::high_resolution_time::clocks::coarsened_shared_current_time;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use super::event_loop::task::{TaskSource, queue_an_element_task};
use super::navigable::{is_in_a_destroyed_subtree, set_container};
use super::presentational_hints::{attribute, attribute_in_no_namespace};
use super::script::web_dom_document_schedule_html_parser_end_check;
use super::{embed, iframe, object};
use crate::crypto::crypto::generate_random_uuid;
use crate::dom::bindings::{cell_of, main_thread_and_node as main_thread_and_node_of_call};
use crate::dom::dispatch::{LOAD, fire_an_event};
use crate::dom::element::as_element;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DocumentLifecycleFlag;
use crate::dom::node_ref::{NodeRef, RawNodeRef, RawNullableNodeRef};
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::trace::WrappableMember;
use crate::painting::host::FfiNaturalSize;
use crate::stage::{MainThread, OnMainThread};

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// The active document of `navigable`, or null where it has none or another process hosts it.
    fn web_html_content_navigable_active_document(navigable: NonNull<c_void>) -> RawNullableNodeRef;
    /// The active HTML::WindowProxy of `navigable`, or null.
    fn web_html_content_navigable_active_window_proxy(navigable: NonNull<c_void>) -> *mut c_void;
    fn web_html_content_navigable_delays_the_load_event_of_its_container(navigable: NonNull<c_void>) -> bool;
    /// Lays the content document of `container` out again, and reports the state of `container` to the UI process.
    fn web_html_navigable_container_viewport_scrolling_changed(container: RawNodeRef);
    /// Whether the origins of the documents are same origin-domain.
    fn web_html_navigable_container_documents_are_same_origin_domain(a: RawNodeRef, b: RawNodeRef) -> bool;
    fn web_html_navigable_container_document_is_svg(document: RawNodeRef) -> bool;
    /// Reports the state of `container`, which has a content navigable, to the UI process.
    fn web_html_navigable_container_report_state(container: RawNodeRef);
    /// The node navigable of `document`, an HTML::Navigable, or null.
    fn web_html_node_navigable(document: RawNodeRef) -> *mut c_void;
    /// Performs the URL and history update steps given the active document of the content navigable of `container` and
    /// `url`, a URL::FFI::RustUrl, for the creation of the navigable.
    fn web_html_navigable_container_perform_url_and_history_update_steps(container: RawNodeRef, url: *const c_void);
    fn web_html_navigable_container_navigate(container: RawNodeRef, navigation: &IFrameOrFrameNavigation);
    /// Creates a new browsing context and document given the node document of `embedder`, `embedder` and the group of its
    /// top-level browsing context, and returns the document, which keeps the browsing context.
    fn web_html_create_a_new_browsing_context_and_document(embedder: RawNodeRef) -> RawNodeRef;
    /// Returns a new HTML::LocalNavigable, initialized given a new document state and `parent`. `target_name` is the raw
    /// word of the navigable target name, or 0 for null.
    fn web_html_create_and_initialize_a_child_navigable(
        document: RawNodeRef,
        target_name: usize,
        parent: NonNull<c_void>,
    ) -> NonNull<c_void>;
    fn web_html_document_is_loading_for_a_history_traversal(document: RawNodeRef) -> bool;
    /// Updates what `container` paints, for a change of its content navigable.
    fn web_html_navigable_container_content_navigable_changed(container: RawNodeRef);
    /// Has the UI process append the session history traversal steps for the creation of `navigable`, the content
    /// navigable of `container`.
    fn web_html_append_the_steps_for_creating_a_child_navigable(container: RawNodeRef, navigable: NonNull<c_void>);
    fn web_html_navigable_container_destroy_the_child_navigable(container: RawNodeRef);
    /// Navigates the content navigable of `container` to `url`, a URL::FFI::RustUrl, using its node document, with
    /// historyHandling set to "replace".
    fn web_html_navigable_container_navigate_with_replace(container: RawNodeRef, url: *const c_void);
    /// The number of inclusive ancestor navigables of the node document of `container` whose active document's URL
    /// equals `url`, a URL::FFI::RustUrl, with exclude fragments set to true.
    fn web_html_navigable_container_inclusive_ancestor_navigables_with_url(
        container: RawNodeRef,
        url: *const c_void,
    ) -> usize;
    /// Returns a new DOM::DocumentObserver that calls rust_html_embed_or_object_document_activity_changed().
    fn web_html_embed_or_object_observe_document_activity(element: RawNodeRef) -> NonNull<c_void>;
    /// Tells style and layout that what the box of `element` is sized from changed.
    fn web_html_embed_or_object_natural_size_changed(element: RawNodeRef);
    fn web_html_can_load_document_with_essence(essence: ak::Span<'_, u8>) -> bool;
}

thread_local! {
    /// Every navigable container, which its finalizer removes.
    static NAVIGABLE_CONTAINERS: RefCell<HashSet<NodeRef>> = RefCell::default();
}

/// What the content navigable of an iframe or frame element navigates to.
#[repr(C)]
pub struct IFrameOrFrameNavigation {
    /// The URL::FFI::RustUrl.
    pub url: *const c_void,
    /// The raw word of the srcdoc string, or 0 for null.
    pub srcdoc: usize,
    /// The raw word of the id of the navigation, or 0 for none.
    pub navigation_id: usize,
    /// The ReferrerPolicy::ReferrerPolicy.
    pub referrer_policy: usize,
    /// Whether historyHandling is "replace" rather than "auto".
    pub replaces_history: bool,
    pub is_initial_insertion: bool,
}

/// Whether the post-connection steps of an iframe or frame element run its steps.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InitialInsertion {
    Yes,
    No,
}

/// The rects, in device pixels, that a container last reported to the UI process for its content navigable.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ReportedContentNavigableViewport {
    /// The x, y, width and height of the content box, in the viewport of the local root.
    pub rect: [i32; 4],
    /// The x, y, width and height of the part of the content box that the top-level viewport shows.
    pub intersection: [i32; 4],
}

pub(crate) struct NavigableContainerState {
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#content-navigable
    content_navigable: WrappableMember,
    /// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#potentially-delays-the-load-event
    potentially_delays_the_load_event: Cell<bool>,
    content_navigable_may_be_restored: Cell<bool>,
    suppresses_viewport_scrolling: Cell<bool>,
    used_color_scheme_is_dark: Cell<bool>,
    reported_stats_displayed: Cell<Option<bool>>,
    reported_viewport: Cell<Option<ReportedContentNavigableViewport>>,
}

impl Default for NavigableContainerState {
    fn default() -> Self {
        Self {
            content_navigable: WrappableMember::null(),
            // NB: All of embed, frame, iframe and object elements potentially delay the load event.
            potentially_delays_the_load_event: Cell::new(true),
            content_navigable_may_be_restored: Cell::new(false),
            suppresses_viewport_scrolling: Cell::new(false),
            used_color_scheme_is_dark: Cell::new(false),
            reported_stats_displayed: Cell::new(None),
            reported_viewport: Cell::new(None),
        }
    }
}

/// The state of a navigable container, from the first time some of it differs from the default.
#[derive(Default)]
pub(crate) struct NavigableContainerField(OnceCell<Box<NavigableContainerState>>);

// SAFETY: Visits the content navigable in place, in the allocation the node owns. The other fields hold no cells.
unsafe impl Trace for NavigableContainerField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if let Some(state) = self.0.get() {
            state.content_navigable.trace(visitor);
        }
    }
}

fn state<'a>(container: NodeRef) -> Option<&'a NavigableContainerState> {
    rare_extras(container)?
        .rarer()?
        .navigable_container
        .0
        .get()
        .map(|state| &**state)
}

fn ensure_state<'a>(main_thread: &mut MainThread<'_>, container: NodeRef) -> &'a NavigableContainerState {
    ensure_rare_extras(main_thread, container)
        .ensure_rarer()
        .navigable_container
        .0
        .get_or_init(Box::default)
}

pub(crate) fn creation_steps(_: &mut MainThread<'_>, container: NodeRef) {
    NAVIGABLE_CONTAINERS.with_borrow_mut(|containers| containers.insert(container));
}

pub(crate) fn finalize(container: NodeRef) {
    NAVIGABLE_CONTAINERS.with_borrow_mut(|containers| containers.remove(&container));
}

/// Whether `predicate`, which must neither make nor collect a navigable container, holds for any navigable container.
pub(crate) fn any_navigable_container(predicate: impl Fn(NodeRef) -> bool) -> bool {
    NAVIGABLE_CONTAINERS.with_borrow(|containers| containers.iter().any(|&container| predicate(container)))
}

/// Calls `on_container` with `context` and each navigable container, which must neither make nor collect one.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_for_each_navigable_container(
    context: *mut c_void,
    on_container: unsafe extern "C" fn(context: *mut c_void, container: RawNodeRef),
) {
    NAVIGABLE_CONTAINERS.with_borrow(|containers| {
        for &container in containers {
            // SAFETY: The container is live, and the caller passes the context that the callback takes.
            unsafe { on_container(context, container) };
        }
    });
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#content-navigable
pub(super) fn content_navigable(container: NodeRef) -> Option<NonNull<c_void>> {
    state(container)?.content_navigable.get()
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#node-navigable
fn node_navigable(node: NodeRef) -> Option<NonNull<c_void>> {
    // SAFETY: The document is live.
    NonNull::new(unsafe { web_html_node_navigable(node.document()) })
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#create-a-new-child-navigable
pub(super) fn create_new_child_navigable(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. Let parentNavigable be element's node navigable.
    let parent_navigable = node_navigable(element).expect("the element has a node navigable");

    // 2. Let group be element's node document's browsing context's top-level browsing context's group.
    // NB: The UI process places documents in agents from its canonical browsing context group, so group is not resolved
    //     here.

    // 3. Let browsingContext and document be the result of creating a new browsing context and document given element's
    //    node document, element, and group.
    // SAFETY: The element is live.
    let document = unsafe { web_html_create_a_new_browsing_context_and_document(element) };

    // 4. Let targetName be null.
    let mut target_name = None;

    // 5. If element has a name content attribute, then set targetName to the value of that attribute.
    if let Some(name) = attribute_in_no_namespace(as_element(main_thread, element), ak::fly_string_raw!("name")) {
        target_name = Some(name.to_utf16_string());
    }

    // 6. Let documentState be a new document state, with
    //    document: document
    //    initiator origin: document's origin
    //    origin: document's origin
    //    navigable target name: targetName
    //    about base URL: document's about base URL
    // 7. Let navigable be a new navigable.
    // 8. Initialize the navigable navigable given documentState and parentNavigable.
    // SAFETY: The document, the navigable and the string live for the call.
    let navigable = unsafe {
        web_html_create_and_initialize_a_child_navigable(
            document,
            target_name.as_ref().map_or(0, ak::Utf16String::raw_identity),
            parent_navigable,
        )
    };

    // 9. Set element's content navigable to navigable.
    let state = ensure_state(main_thread, element);
    state.content_navigable.set(navigable);
    forget_reports(element);
    set_container(navigable, element);
    // SAFETY: The element is live.
    unsafe { web_html_navigable_container_content_navigable_changed(element) };

    // AD-HOC: In a document created for a history traversal, completing this navigable's creation can restore its
    //         session history, and the document's load event waits until then.
    state
        .content_navigable_may_be_restored
        // SAFETY: The document is live.
        .set(unsafe { web_html_document_is_loading_for_a_history_traversal(element.document()) });

    // 10. Let historyEntry be navigable's active session history entry.
    // 11. Let traversable be parentNavigable's traversable navigable.
    // 12. Append the following session history traversal steps to traversable:
    // NB: The UI process appends them once it has the navigable.
    // SAFETY: The element is live, and keeps its content navigable alive.
    unsafe { web_html_append_the_steps_for_creating_a_child_navigable(element, navigable) };
}

/// Can run script.
/// https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-child-navigable
pub(super) fn destroy_the_child_navigable(_: &mut MainThread<'_>, container: NodeRef) {
    // SAFETY: The container is live.
    unsafe { web_html_navigable_container_destroy_the_child_navigable(container) };
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#shared-attribute-processing-steps-for-iframe-and-frame-elements
pub(super) fn shared_attribute_processing_steps(
    main_thread: &mut MainThread<'_>,
    container: NodeRef,
    initial_insertion: InitialInsertion,
) -> Option<Url> {
    node_navigable(container)?;

    // AD-HOC: If the element was added and immediately removed, the content navigable will be null. Don't process the
    //         src attribute any further.
    content_navigable(container)?;

    // 1. Let url be the URL record about:blank.
    let mut url = basic_parse("about:blank", BasicParseOptions::new()).expect("about:blank is a valid URL");

    // 2. If element has a src attribute specified, and its value is not the empty string:
    let src = attribute(as_element(main_thread, container), ak::fly_string_raw!("src"))
        .map(|src| src.to_utf16_string())
        .filter(|src| !src.is_empty());
    if let Some(src) = src {
        // 1. Let maybeURL be the result of encoding-parsing a URL given that attribute's value, relative to element's
        //    node document.
        let maybe_url = hooks::encoding_parse_url(main_thread, container, &src);

        // 2. If maybeURL is not failure, then set url to maybeURL.
        if let Some(maybe_url) = maybe_url {
            url = maybe_url;
        }
    }

    // 3. If the inclusive ancestor navigables of element's node navigable contains a navigable whose active document's
    //    URL equals url with exclude fragments set to true, then return null.
    // INTEROP: Allow one level of self-reference, and return null only when a second navigable matches.
    //          Some sites load their own URL in an iframe.
    if inclusive_ancestor_navigables_with_url(main_thread, container, &url) >= 2 {
        return None;
    }

    // 4. If url matches about:blank and initialInsertion is true, then perform the URL and history update steps given
    //    element's content navigable's active document and url.
    if url_matches_about_blank(&url) && initial_insertion == InitialInsertion::Yes {
        let url = RustUrl::from_url(&url);
        // SAFETY: The container is live, and the URL lives for the call.
        unsafe {
            web_html_navigable_container_perform_url_and_history_update_steps(container, (&raw const url).cast());
        }
    }

    // 5. Return url.
    Some(url)
}

/// Can run script. `referrer_policy` is the ReferrerPolicy::ReferrerPolicy.
/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#navigate-an-iframe-or-frame
pub(super) fn navigate_an_iframe_or_frame(
    main_thread: &mut MainThread<'_>,
    container: NodeRef,
    url: &Url,
    referrer_policy: usize,
    srcdoc_string: Option<&ak::Utf16String>,
    initial_insertion: InitialInsertion,
) {
    // 1. Let historyHandling be "auto".
    let mut replaces_history = false;

    // 2. If element's content navigable's active document is not completely loaded, then set historyHandling to
    //    "replace".
    // AD-HOC: Only apply this check during initial insertion. For subsequent attribute-driven navigations, the previous
    //         document may have parsed and run scripts but not yet fired its load event; forcing "replace" in that case
    //         would incorrectly discard the history entry.
    if initial_insertion == InitialInsertion::Yes
        // NB: A newly inserted element's content navigable was created in this process.
        && active_document_of_content_navigable(container).is_some_and(|document| {
            !document
                .document_core()
                .has_lifecycle_flag(DocumentLifecycleFlag::IsCompletelyLoaded)
        })
    {
        replaces_history = true;
    }

    // 3. If element is an iframe:
    let mut navigation_id = None;
    if iframe::is_iframe(container) {
        // 1. Set element's pending resource-timing start time to the current high resolution time given element's node
        //    document's relevant global object.
        // AD-HOC: Fetch timing info holds shared times, which Resource Timing converts to times relative to the time
        //         origin. A relative time here would be made relative twice and come out as a large negative value, so
        //         store the coarsened shared current time, as Fetch does for its own start time. See also:
        //         https://github.com/whatwg/fetch/issues/1812
        let start_time =
            coarsened_shared_current_time(iframe::cross_origin_isolated_capability(main_thread, container));
        iframe::set_pending_resource_timing_start_time(container, start_time);

        // 2. Set element's pending resource-timing URL to url.
        iframe::set_pending_resource_timing_url(container, url.clone());

        // NB: The navigation's id tells the pending resource timing apart from a later navigation's.
        let id = generate_random_uuid();
        iframe::set_pending_resource_timing_navigation_id(container, id.clone());
        navigation_id = Some(id);
    }

    // 4. Navigate element's content navigable to url using element's node document, with historyHandling set to
    //    historyHandling, referrerPolicy set to referrerPolicy, documentResource set to srcdocString, and
    //    initialInsertion set to initialInsertion.
    let url = RustUrl::from_url(url);
    let navigation = IFrameOrFrameNavigation {
        url: (&raw const url).cast(),
        srcdoc: srcdoc_string.map_or(0, ak::Utf16String::raw_identity),
        navigation_id: navigation_id.as_ref().map_or(0, ak::Utf16String::raw_identity),
        referrer_policy,
        replaces_history,
        is_initial_insertion: initial_insertion == InitialInsertion::Yes,
    };
    // SAFETY: The container is live, and the URL and the strings live for the call.
    unsafe { web_html_navigable_container_navigate(container, &navigation) };
}

pub(super) fn report_container_state(_: &mut MainThread<'_>, container: NodeRef) {
    // SAFETY: The container is live.
    unsafe { web_html_navigable_container_report_state(container) };
}

pub(super) fn navigate_content_navigable_with_replace(_: &mut MainThread<'_>, container: NodeRef, url: &Url) {
    let url = RustUrl::from_url(url);
    // SAFETY: The container is live, and the URL lives for the call.
    unsafe { web_html_navigable_container_navigate_with_replace(container, (&raw const url).cast()) };
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#completely-finish-loading
pub(super) fn content_navigable_completely_finished_loading(main_thread: &mut MainThread<'_>, container: NodeRef) {
    // 4. If container is an iframe element, then queue an element task on the DOM manipulation task source given
    //    container to run the iframe load event steps given container.
    if container.class_id() == NodeClassId::HTMLIFrameElement {
        queue_an_element_task(
            main_thread,
            container,
            TaskSource::DOMManipulation,
            iframe::run_iframe_load_event_steps,
        );
    }
    // 5. Otherwise, if container is non-null, then queue an element task on the DOM manipulation task source given
    //    container to fire an event named load at container.
    else {
        queue_an_element_task(
            main_thread,
            container,
            TaskSource::DOMManipulation,
            |main_thread, container| {
                fire_an_event(main_thread, container, LOAD, 0);
            },
        );
    }

    // AD-HOC: Finishing a child document can unblock its parent's load-event-delay phase, so wake the parent parser end
    //         state after queueing the container's load event.
    // SAFETY: The document is live.
    unsafe { web_dom_document_schedule_html_parser_end_check(container.document().cell().into()) };
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_content_navigable_completely_finished_loading(
    container: &NodeCell,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    content_navigable_completely_finished_loading(&mut main_thread, container);
}

/// The number of inclusive ancestor navigables of the node document of `container` that show `url`, whatever its
/// fragment.
pub(super) fn inclusive_ancestor_navigables_with_url(_: &MainThread<'_>, container: NodeRef, url: &Url) -> usize {
    let url = RustUrl::from_url(url);
    // SAFETY: The container is live, and the URL lives for the call.
    unsafe { web_html_navigable_container_inclusive_ancestor_navigables_with_url(container, (&raw const url).cast()) }
}

/// Returns the C++ DOM::DocumentObserver that tells `element`, an embed or object element, when its node document starts
/// or stops being fully active, for as long as the element keeps it.
pub(super) fn observe_document_activity(_: &mut MainThread<'_>, element: NodeRef) -> NonNull<c_void> {
    // SAFETY: The element is live.
    unsafe { web_html_embed_or_object_observe_document_activity(element) }
}

/// # Safety
///
/// `element` must be a live embed or object element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_embed_or_object_document_activity_changed(element: &NodeCell, became_active: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    if element.class_id() == NodeClassId::HTMLEmbedElement {
        embed::document_activity_changed(&mut main_thread, element, became_active);
    } else {
        object::document_activity_changed(&mut main_thread, element);
    }
}

/// Writes the natural size of the document that `container` shows in its content navigable to `natural_size`, and
/// returns whether it is an embed or object element that shows one.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_natural_size_of_shown_content_document(
    container: &NodeCell,
    natural_size: &mut FfiNaturalSize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    let shown = match container.class_id() {
        NodeClassId::HTMLEmbedElement => embed::natural_size_of_shown_content_document(container),
        NodeClassId::HTMLObjectElement => object::natural_size_of_shown_content_document(container),
        _ => None,
    };
    if let Some(shown) = shown {
        *natural_size = shown;
    }
    shown.is_some()
}

/// Hands `container` the natural size of the <svg> document element of the document its content navigable shows, which
/// only sizes an embed or object element.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_natural_size_of_content_document(
    container: &NodeCell,
    natural_size: &FfiNaturalSize,
) {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    match container.class_id() {
        NodeClassId::HTMLEmbedElement => embed::set_natural_size_of_content_document(container, *natural_size),
        NodeClassId::HTMLObjectElement => object::set_natural_size_of_content_document(container, *natural_size),
        _ => return,
    }
    // SAFETY: The container is live.
    unsafe { web_html_embed_or_object_natural_size_changed(container) };
}

pub(super) fn can_load_document_with_type(type_: &MimeType) -> bool {
    let essence = format!("{}/{}", type_.type_(), type_.subtype());
    // SAFETY: The essence lives for the call.
    unsafe { web_html_can_load_document_with_essence(ak::Span::new(essence.as_bytes())) }
}

/// The MIME type whose serialization C++ lends, or none for an empty one.
pub(super) fn parse_lent_mime_type(serialization: ak::Span<'_, u8>) -> Option<MimeType> {
    let serialization = core::str::from_utf8(serialization.as_slice()).expect("C++ lends UTF-8 strings");
    MimeType::parse(&serialization.chars().collect::<Vec<_>>())
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#matches-about:blank
pub(super) fn url_matches_about_blank(url: &Url) -> bool {
    // A URL matches about:blank if its scheme is "about", its path contains a single string "blank", its username and
    // password are the empty string, and its host is null.
    url.scheme() == "about"
        && url.serialize_path() == "blank"
        && url.username().is_empty()
        && url.password().is_empty()
        && url.serialized_host().is_none()
}

/// The active document of the content navigable of `container`, where it has one and this process hosts it.
pub(super) fn active_document_of_content_navigable(container: NodeRef) -> Option<NodeRef> {
    // SAFETY: The container keeps its content navigable alive, which keeps its active document alive.
    unsafe { web_html_content_navigable_active_document(content_navigable(container)?) }.into()
}

/// https://html.spec.whatwg.org/multipage/browsers.html#concept-bcc-content-document
fn content_document_of(container: NodeRef) -> Option<NodeRef> {
    // 1. If container's content navigable is null, then return null.
    content_navigable(container)?;

    // 2. Let document be container's content navigable's active document.
    // NB: A document hosted by another process is never same origin-domain with container's node document here, until
    //     same-origin documents of different pages are stitched together.
    // AD-HOC: The active document can be null during navigation, after the old document has been destroyed but before
    //         the new document has been set.
    let document = active_document_of_content_navigable(container)?;

    // 3. If document's origin and container's node document's origin are not same origin-domain, then return null.
    // SAFETY: The documents are live.
    if !unsafe { web_html_navigable_container_documents_are_same_origin_domain(document, container.document()) } {
        return None;
    }

    // 4. Return document.
    Some(document)
}

/// https://html.spec.whatwg.org/multipage/browsers.html#concept-bcc-content-document
///
/// # Safety
///
/// `container` must be a navigable container. The returned document is only guaranteed to stay alive until the caller
/// next calls into C++, so the caller must root it before then.
pub unsafe fn content_document(cx: impl OnMainThread, container: &NodeCell) -> Option<&NodeCell> {
    let (_, node) = main_thread_and_node_of_call(cx, container);
    content_document_of(node).map(|document| cell_of(container, document))
}

/// https://html.spec.whatwg.org/multipage/embedded-content-other.html#dom-media-getsvgdocument
///
/// # Safety
///
/// As for [`content_document`].
pub unsafe fn get_svg_document(cx: impl OnMainThread, container: &NodeCell) -> Option<&NodeCell> {
    let (_, node) = main_thread_and_node_of_call(cx, container);

    // 1. Let document be this element's content document.
    let document = content_document_of(node);

    // 2. If document is non-null and was created by the page load processing model for XML files section because the computed type of the resource in the navigate algorithm was image/svg+xml, then return document.
    if let Some(document) = document
        // SAFETY: The document is live.
        && unsafe { web_html_navigable_container_document_is_svg(document) }
    {
        return Some(cell_of(container, document));
    }

    // 3. Return null.
    None
}

/// The active HTML::WindowProxy of the content navigable of `container`, a navigable container, or null.
/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#dom-iframe-contentwindow
pub fn content_window(cx: impl OnMainThread, container: &NodeCell) -> *mut c_void {
    let (_, container) = main_thread_and_node_of_call(cx, container);
    let Some(content_navigable) = content_navigable(container) else {
        return core::ptr::null_mut();
    };

    // INTEROP: Browsers discard the navigables of a removed navigable container right away, while the spec only
    //          destroys their documents in a later task. So a navigable in a destroyed subtree has no WindowProxy here.
    if is_in_a_destroyed_subtree(content_navigable) {
        return core::ptr::null_mut();
    }

    // SAFETY: The container keeps its content navigable alive.
    unsafe { web_html_content_navigable_active_window_proxy(content_navigable) }
}

/// The active HTML::WindowProxy of the content navigable of `container`, a navigable container, if it has a content
/// navigable.
pub fn active_window_proxy_of_content_navigable(cx: impl OnMainThread, container: &NodeCell) -> Option<*mut c_void> {
    let (_, container) = main_thread_and_node_of_call(cx, container);
    // SAFETY: The container keeps its content navigable alive.
    content_navigable(container)
        .map(|content_navigable| unsafe { web_html_content_navigable_active_window_proxy(content_navigable) })
}

/// The HTML::Navigable that is the content navigable of `container`, or null.
///
/// # Safety
///
/// `container` must be a live navigable container, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_content_navigable(container: &NodeCell) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    content_navigable(container).map_or(core::ptr::null_mut(), NonNull::as_ptr)
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`], and `navigable` must be null or the start of a live
/// HTML::Navigable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_content_navigable(
    container: &NodeCell,
    navigable: *mut c_void,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    let member = &ensure_state(&mut main_thread, container).content_navigable;
    match NonNull::new(navigable) {
        Some(navigable) => member.set(navigable),
        None => member.clear(),
    }
}

/// Forgets what `container` reported to the UI process about its content navigable, so that it reports it again.
fn forget_reports(container: NodeRef) {
    if let Some(state) = state(container) {
        state.reported_viewport.set(None);
        state.reported_stats_displayed.set(None);
    }
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_forget_reports(container: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    forget_reports(container);
}

/// Whether the content navigable of `container` could still be restored until this call.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_take_content_navigable_may_be_restored(
    container: &NodeCell,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    state(container).is_some_and(|state| state.content_navigable_may_be_restored.take())
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#potentially-delays-the-load-event
pub(crate) fn currently_delays_the_load_event(container: NodeRef) -> bool {
    let Some(state) = state(container) else {
        return false;
    };
    if !state.potentially_delays_the_load_event.get() {
        return false;
    }

    // If an element type potentially delays the load event, then for each element element of that type,
    // the user agent must delay the load event of element's node document if element's content navigable is non-null
    // and any of the following are true:
    let Some(content_navigable) = state.content_navigable.get() else {
        return false;
    };

    if state.content_navigable_may_be_restored.get() {
        return true;
    }

    // SAFETY: The container keeps its content navigable alive.
    unsafe { web_html_content_navigable_delays_the_load_event_of_its_container(content_navigable) }
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#potentially-delays-the-load-event
pub(super) fn set_potentially_delays_the_load_event(main_thread: &mut MainThread<'_>, container: NodeRef, value: bool) {
    ensure_state(main_thread, container)
        .potentially_delays_the_load_event
        .set(value);
    if !value {
        // SAFETY: The document is live.
        unsafe { web_dom_document_schedule_html_parser_end_check(container.document().cell().into()) };
    }
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_suppresses_viewport_scrolling(container: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    state(container).is_some_and(|state| state.suppresses_viewport_scrolling.get())
}

/// Runs the steps of `container`, an iframe or frame element, for a change to its scrolling attribute.
pub(super) fn scrolling_attribute_changed(main_thread: &mut MainThread<'_>, container: NodeRef) {
    // https://html.spec.whatwg.org/multipage/rendering.html#the-page
    let scrolling = attribute_in_no_namespace(as_element(main_thread, container), ak::fly_string_raw!("scrolling"));
    let suppresses_scrolling = scrolling.is_some_and(|value| {
        ["no", "off", "noscroll"]
            .into_iter()
            .any(|keyword| value.units().eq_ignore_ascii_case(keyword))
    });
    let state = ensure_state(main_thread, container);
    if state.suppresses_viewport_scrolling.replace(suppresses_scrolling) == suppresses_scrolling {
        return;
    }
    if state.content_navigable.get().is_some() {
        // SAFETY: The container is live, and has a content navigable.
        unsafe { web_html_navigable_container_viewport_scrolling_changed(container) };
    }
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_used_color_scheme_is_dark(container: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    state(container).is_some_and(|state| state.used_color_scheme_is_dark.get())
}

/// Returns whether this changed the used color scheme of `container`.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_used_color_scheme_is_dark(
    container: &NodeCell,
    is_dark: bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    let state = ensure_state(&mut main_thread, container);
    state.used_color_scheme_is_dark.replace(is_dark) != is_dark
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_stats_displayed(container: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    state(container).is_some_and(|state| state.reported_stats_displayed.get() == Some(true))
}

/// Returns whether `displayed` differs from what `container` reported last.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_reported_stats_displayed(
    container: &NodeCell,
    displayed: bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    let state = ensure_state(&mut main_thread, container);
    state.reported_stats_displayed.replace(Some(displayed)) != Some(displayed)
}

/// Returns whether `viewport` differs from what `container` reported last.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_reported_viewport(
    container: &NodeCell,
    viewport: ReportedContentNavigableViewport,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    let state = ensure_state(&mut main_thread, container);
    state.reported_viewport.replace(Some(viewport)) != Some(viewport)
}
