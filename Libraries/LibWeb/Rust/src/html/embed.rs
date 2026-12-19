/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The embed element, https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-embed-element
//!
//! C++ queues the tasks of the element and fetches its resource, see HTML/HTMLEmbedElement.cpp.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;
use liburl_rust::{RustUrl, Url};
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use super::box_kinds;
use super::image_provider::{ElementImage, absent_natural_size};
use super::link::code_points;
use super::navigable_container::{
    self, can_load_document_with_type, content_navigable, create_new_child_navigable, destroy_the_child_navigable,
    inclusive_ancestor_navigables_with_url, navigate_content_navigable_with_replace, observe_document_activity,
};
use super::object;
use super::presentational_hints::{attribute, has_attribute};
use super::script::DocumentLoadEventDelayer;
use crate::css::style::bridge::ElementBoxKind;
use crate::css::style::element_facts::{ELEMENT_FACTS_BOX_KIND, record_element_facts};
use crate::dom::dispatch::{LOAD, fire_an_event};
use crate::dom::element::{Element, as_element};
use crate::dom::element_objects::{PayloadClass, RustPayload, payload_class};
use crate::dom::hooks::{self, IsSubtreeRoot};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::trace::WrappableMember;
use crate::painting::host::FfiNaturalSize;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Queues an element task on the embed task source that calls rust_html_embed_element_setup_task() with
    /// `generation`, or rust_html_embed_element_setup_task_discarded() if the task never runs.
    fn web_html_embed_element_queue_setup_task(embed: RawNodeRef, generation: u64);
    /// Queues an element task on the embed task source that calls rust_html_embed_element_rendering_change_task().
    fn web_html_embed_element_queue_rendering_change_task(embed: RawNodeRef);
    /// Fetches `url`, a URL::FFI::RustUrl, for the setup steps of `embed`, and returns the fetch controller. Calls
    /// rust_html_embed_element_process_response() with the response, or rust_html_embed_element_fetch_stopped().
    fn web_html_embed_element_fetch(embed: RawNodeRef, url: *const c_void, generation: u64) -> NonNull<c_void>;
    fn web_html_embed_element_abort_fetch(embed: RawNodeRef, fetch_controller: NonNull<c_void>);
    /// https://fetch.spec.whatwg.org/#cross-origin-resource-policy-check
    fn web_html_embed_element_cross_origin_resource_policy_allows(embed: RawNodeRef, response: NonNull<c_void>)
    -> bool;
    /// Returns a HTML::SharedResourceRequest that decodes the image from the body of `response`.
    fn web_html_embed_element_create_image_request(embed: RawNodeRef, response: NonNull<c_void>) -> NonNull<c_void>;
    /// Calls rust_html_embed_element_image_request_ended() once `image_request` has ended.
    fn web_html_embed_element_observe_image_request(embed: RawNodeRef, image_request: NonNull<c_void>, generation: u64);
    fn web_html_embed_element_end_image_request(image_request: NonNull<c_void>);
    fn web_html_embed_element_retarget_document_observer(embed: RawNodeRef, observer: NonNull<c_void>);
    fn web_html_embed_element_update_layout(embed: RawNodeRef);
    /// Tells style and layout that `embed` represents something else.
    fn web_html_embed_element_representation_changed(embed: RawNodeRef);
}

/// The response to the fetch of the setup steps of an embed element.
#[repr(C)]
pub struct EmbedResponse<'a> {
    /// The C++ Fetch::Infrastructure::ResponseView.
    pub response: NonNull<c_void>,
    pub is_network_error: bool,
    pub has_body: bool,
    /// The URL::FFI::RustUrl of the response's URL, or null.
    pub url: *const c_void,
    /// The serialization of the MIME type extracted from the response's header list, or empty on failure.
    pub content_type: ak::Span<'a, u8>,
}

/// The state of an embed element.
pub(crate) struct EmbedCore {
    image: ElementImage,
    setup_generation: Cell<u64>,
    was_rendered: Cell<bool>,
    natural_size_of_content_document: Cell<FfiNaturalSize>,
    /// The C++ DOM::DocumentObserver, which is null only until the creation steps of the element ran.
    document_observer: WrappableMember,
    /// The C++ Fetch::Infrastructure::FetchController, or null.
    fetch_controller: WrappableMember,
    load_event_delayer: RefCell<Option<DocumentLoadEventDelayer>>,
}

// SAFETY: Visits the image, the observer and the fetch controller in place. The other fields hold no cells, as the
//         delayer holds its document weakly.
unsafe impl Trace for EmbedCore {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.image.trace(visitor);
        self.document_observer.trace(visitor);
        self.fetch_controller.trace(visitor);
    }
}

impl RustPayload for EmbedCore {
    const NAME: &'static str = "HTMLEmbedElement";

    fn new() -> Self {
        Self {
            image: ElementImage::default(),
            setup_generation: Cell::new(0),
            was_rendered: Cell::new(false),
            natural_size_of_content_document: Cell::new(absent_natural_size()),
            document_observer: WrappableMember::null(),
            fetch_controller: WrappableMember::null(),
            load_event_delayer: RefCell::new(None),
        }
    }
}

/// The class of the embed elements, whose state is an EmbedCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<EmbedCore>();

#[inline(always)]
fn embed_core(embed: &NodeRef) -> &EmbedCore {
    assert!(embed.class_id() == NodeClassId::HTMLEmbedElement);
    // SAFETY: The payload of an embed element is an EmbedCore.
    unsafe { embed.payload::<EmbedCore>() }
}

/// The C++ HTML::SharedResourceRequest of the image that `embed` shows, if it has one.
pub(crate) fn resource_request(embed: NodeRef) -> Option<NonNull<c_void>> {
    embed_core(&embed).image.resource_request()
}

/// The natural size of the document that `embed` shows in its content navigable, or none where it shows none.
pub(crate) fn natural_size_of_shown_content_document(embed: NodeRef) -> Option<FfiNaturalSize> {
    content_navigable(embed)?;
    Some(embed_core(&embed).natural_size_of_content_document.get())
}

pub(crate) fn set_natural_size_of_content_document(embed: NodeRef, natural_size: FfiNaturalSize) {
    embed_core(&embed).natural_size_of_content_document.set(natural_size);
}

fn src_attribute(main_thread: &MainThread<'_>, embed: NodeRef) -> Option<ak::Utf16String> {
    attribute(as_element(main_thread, embed), ak::fly_string_raw!("src")).map(|value| value.to_utf16_string())
}

// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-embed-element-setup-steps
// Whenever an embed element that was not potentially active becomes potentially active, and whenever a potentially
// active embed element that is remaining potentially active has its src attribute set, changed, or removed or its type
// attribute set, changed, or removed, the user agent must queue an element task on the embed task source given the
// element to run the embed element setup steps for that element.
// NB: Whether the element is potentially active depends on its layout, so these hooks queue the setup steps whenever it
//     may have become potentially active, and the setup steps check that it is (see is_potentially_active()):
//     - document_activity_changed() and adopting_steps(): Its node document becomes fully active, or stops being fully
//       active.
//     - post_connection_steps() and removing_steps(): It's inserted into a document, or removed from one.
//     - attribute_change_steps(): Its src or type attribute is set, changed, or removed.
//     - rust_html_embed_element_rendering_changed(): It starts or stops being rendered.
//     - ancestor_object_started_showing_fallback_content(): An ancestor object element starts showing its fallback
//       content.

pub(crate) fn creation_steps(main_thread: &mut MainThread<'_>, embed: NodeRef) {
    navigable_container::creation_steps(main_thread, embed);
    embed_core(&embed)
        .document_observer
        .set(observe_document_activity(main_thread, embed));
}

pub(crate) fn finalize(embed: NodeRef) {
    navigable_container::finalize(embed);
    embed_core(&embed).image.unregister_client(embed);
}

pub(crate) fn document_activity_changed(main_thread: &mut MainThread<'_>, embed: NodeRef, became_active: bool) {
    if became_active {
        queue_setup_steps(main_thread, embed);
    } else {
        stop_loading(main_thread, embed);
    }
}

pub(crate) fn adopting_steps(_: &mut MainThread<'_>, embed: NodeRef, _old_document: NodeRef) {
    let observer = embed_core(&embed)
        .document_observer
        .get()
        .expect("an embed element has a document observer once it is created");
    // SAFETY: The element is live, and keeps its observer alive.
    unsafe { web_html_embed_element_retarget_document_observer(embed, observer) };
}

pub(crate) fn post_connection_steps(main_thread: &mut MainThread<'_>, embed: NodeRef) {
    queue_setup_steps(main_thread, embed);
}

pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    embed: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    stop_loading(main_thread, embed);
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    embed: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_none()
        && matches!(
            name.local_name().raw_identity(),
            ak::fly_string_raw!("src") | ak::fly_string_raw!("type")
        )
    {
        queue_setup_steps(main_thread, embed);
    }
}

fn abort_fetch(embed: NodeRef) {
    let core = embed_core(&embed);
    if let Some(fetch_controller) = core.fetch_controller.get() {
        // SAFETY: The element is live, and keeps its fetch controller alive.
        unsafe { web_html_embed_element_abort_fetch(embed, fetch_controller) };
    }
    core.fetch_controller.clear();
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#display-no-plugin
fn stop_loading(main_thread: &mut MainThread<'_>, embed: NodeRef) {
    // Whenever an embed element that was potentially active stops being potentially active, any plugin that had been
    // instantiated for that element must be unloaded.
    // NB: This displays no plugin for the element, and stops whatever it was loading or showing: Its fetch, its image,
    //     and its content navigable.
    let core = embed_core(&embed);
    core.setup_generation.set(core.setup_generation.get() + 1);
    abort_fetch(embed);
    core.load_event_delayer.replace(None);
    if core.image.resource_request().is_none() && content_navigable(embed).is_none() {
        return;
    }

    // NB: An image that is still being decoded from the response body delays the load event until it ends, so end it.
    if let Some(request) = core.image.resource_request() {
        // SAFETY: The element keeps its resource request alive.
        unsafe { web_html_embed_element_end_image_request(request) };
    }
    core.image.set_resource_request(embed, None);

    // 1. Destroy a child navigable given element.
    destroy_the_child_navigable(main_thread, embed);

    // FIXME: 2. Display an indication that no plugin could be found for element, as the contents of element.

    // 3. element now represents nothing.
    core.natural_size_of_content_document.set(absent_natural_size());
    update_representation(main_thread, embed);
}

pub(crate) fn box_kind(element: Element<'_>) -> ElementBoxKind {
    let embed = NodeRef::from(element.node());
    if content_navigable(embed).is_some() {
        return ElementBoxKind::NavigableContainerViewport;
    }
    if embed_core(&embed).image.image_data().is_some() {
        return ElementBoxKind::Image;
    }
    box_kinds::html_element(element)
}

fn update_representation(main_thread: &mut MainThread<'_>, embed: NodeRef) {
    record_element_facts(main_thread, embed, ELEMENT_FACTS_BOX_KIND);
    // SAFETY: The element is live.
    unsafe { web_html_embed_element_representation_changed(embed) };
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-embed-element-setup-steps
fn queue_setup_steps(main_thread: &mut MainThread<'_>, embed: NodeRef) {
    if !embed.is_connected() || !hooks::is_fully_active(main_thread, embed.document()) {
        return;
    }
    let core = embed_core(&embed);
    let generation = core.setup_generation.get() + 1;
    core.setup_generation.set(generation);

    // The embed element potentially delays the load event.
    // NB: The delay starts when the setup steps are queued, so that the load event can't fire between now and the fetch
    //     those steps start, and it ends once the steps have nothing more to load.
    core.load_event_delayer
        .replace(Some(DocumentLoadEventDelayer::new(embed.document())));
    // SAFETY: The element is live.
    unsafe { web_html_embed_element_queue_setup_task(embed, generation) };
}

/// # Safety
///
/// `embed` must be a live embed element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_embed_element_setup_task(embed: &NodeCell, generation: u64) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, embed) = unsafe { main_thread_and_node(embed) };

    // 1. If another task has since been queued to run the embed element setup steps for element, then return.
    if embed_core(&embed).setup_generation.get() != generation {
        return;
    }
    run_setup_steps(&mut main_thread, embed, generation);
}

/// # Safety
///
/// As for [`rust_html_embed_element_setup_task`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_embed_element_setup_task_discarded(embed: &NodeCell, generation: u64) {
    // SAFETY: Guaranteed by the caller.
    let (_, embed) = unsafe { main_thread_and_node(embed) };
    let core = embed_core(&embed);
    if core.setup_generation.get() == generation {
        core.load_event_delayer.replace(None);
    }
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#concept-embed-active
fn is_potentially_active(main_thread: &mut MainThread<'_>, embed: NodeRef) -> bool {
    // An embed element is said to be potentially active when the following conditions are all met simultaneously:
    // - The element is in a document or was in a document the last time the event loop reached step 1.
    // AD-HOC: "In a document" is a legacy term, and the spec's use of it hasn't been updated for shadow trees:
    //         https://dom.spec.whatwg.org/#in-a-document
    //         So an embed in a shadow tree counts once it's connected, the same as one in the document tree.
    // - The element's node document is fully active.
    if !embed.is_connected() || !hooks::is_fully_active(main_thread, embed.document()) {
        return false;
    }

    // - The element has either a src attribute set or a type attribute set (or both).
    let src = src_attribute(main_thread, embed);
    if src.is_none() && !has_attribute(as_element(main_thread, embed), ak::fly_string_raw!("type")) {
        return false;
    }

    // - The element's src attribute is either absent or its value is not the empty string.
    if src.is_some_and(|src| src.is_empty()) {
        return false;
    }

    // - The element is being rendered, or was being rendered the last time the event loop reached step 1.
    // NB: This is checked ahead of the ancestor conditions, so that the rendering state that
    //     rust_html_embed_element_rendering_changed() compares against is current, even when an ancestor keeps the
    //     element from being potentially active.
    // SAFETY: The element is live.
    unsafe { web_html_embed_element_update_layout(embed) };
    let is_rendered = embed.cpp_flags().has_layout_box();
    embed_core(&embed).was_rendered.set(is_rendered);
    if !is_rendered {
        return false;
    }

    // - The element is not a descendant of a media element.
    // - The element is not a descendant of an object element that is not showing its fallback content.
    !embed.ancestors().any(|ancestor| {
        ancestor.class_id().is_a(NodeClassId::HTMLMediaElement)
            || (ancestor.class_id() == NodeClassId::HTMLObjectElement && !object::shows_fallback_content(ancestor))
    })
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-embed-element-setup-steps
fn run_setup_steps(main_thread: &mut MainThread<'_>, embed: NodeRef, generation: u64) {
    // NB: Step 1 is done by the task that runs these steps. And since the steps are queued whenever the element may
    //     have become potentially active, they check here that it is, and unload what it shows if it isn't.
    if !is_potentially_active(main_thread, embed) {
        stop_loading(main_thread, embed);
        return;
    }

    // 2. If element has a src attribute set:
    let Some(src) = src_attribute(main_thread, embed) else {
        // 3. Otherwise, display no plugin for element.
        stop_loading(main_thread, embed);
        return;
    };

    // 1. Let url be the result of encoding-parsing a URL given element's src attribute's value, relative to element's
    //    node document.
    let url = hooks::encoding_parse_url(main_thread, embed, &src);

    // 2. If url is failure, then return.
    // AD-HOC: The spec leaves whatever a previous src loaded in place. Instead, display no plugin, as the element no
    //         longer names anything to show.
    let Some(url) = url else {
        stop_loading(main_thread, embed);
        return;
    };

    // 3. Let request be a new request whose URL is url, client is element's node document's relevant settings object,
    //    destination is "embed", credentials mode is "include", mode is "navigate", initiator type is "embed", and
    //    whose use-URL-credentials flag is set.
    // 4. Fetch request, with processResponse set to the following steps given response (a response):
    // NB: C++ makes the request, and the steps are those of rust_html_embed_element_process_response().
    // NB: A fetch from an earlier run of these steps is no longer wanted, so abort it.
    abort_fetch(embed);
    let url = RustUrl::from_url(&url);
    // SAFETY: The element is live, and the URL lives for the call.
    let fetch_controller = unsafe { web_html_embed_element_fetch(embed, (&raw const url).cast(), generation) };
    embed_core(&embed).fetch_controller.set(fetch_controller);

    // Fetching the resource must delay the load event of element's node document.
    // NB: The delay that queue_setup_steps() started lasts until the response has been handled.
}

/// # Safety
///
/// As for [`rust_html_embed_element_setup_task`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_embed_element_fetch_stopped(embed: &NodeCell, generation: u64) {
    // SAFETY: Guaranteed by the caller.
    let (_, embed) = unsafe { main_thread_and_node(embed) };
    let core = embed_core(&embed);

    // AD-HOC: A stopped fetch, such as one of a document that was stopped, never processes its response. Stop delaying
    //         the load event on it then, as if the user agent had given up on loading it.
    if core.setup_generation.get() != generation {
        return;
    }
    core.fetch_controller.clear();
    core.load_event_delayer.replace(None);

    // NB: An image that is being decoded from the response body won't get the rest of it either.
    if let Some(request) = core.image.resource_request() {
        // SAFETY: The element keeps its resource request alive.
        unsafe { web_html_embed_element_end_image_request(request) };
    }
}

/// The processResponse steps of step 2.4 of the embed element setup steps.
/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-embed-element-setup-steps
///
/// # Safety
///
/// As for [`rust_html_embed_element_setup_task`], and the caller must keep the response and its URL alive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_embed_element_process_response(
    embed: &NodeCell,
    generation: u64,
    response: &EmbedResponse<'_>,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, embed) = unsafe { main_thread_and_node(embed) };
    let main_thread = &mut main_thread;
    let core = embed_core(&embed);

    // 1. If another task has since been queued to run the embed element setup steps for element, then return.
    if core.setup_generation.get() != generation {
        return;
    }

    // 2. If response is a network error, then fire an event named load at element, and return.
    // NB: A response without a URL has nothing to navigate to, so it's handled as a network error.
    // SAFETY: Guaranteed by the caller.
    let response_url = unsafe { response.url.cast::<RustUrl>().as_ref().map(|url| url.to_url()) };
    let Some(response_url) = response_url.filter(|_| !response.is_network_error) else {
        handle_network_error(main_thread, embed);
        return;
    };

    // 3. Let type be the result of determining the type of content given element and response.
    let type_ = determine_the_type_of_content(main_thread, embed, response);

    // 4. Switch on type:
    //    null
    //        1. Display no plugin for element.
    let Some(type_) = type_ else {
        stop_loading(main_thread, embed);
        return;
    };

    // AD-HOC: The spec has no case for an image. Rather than navigating the content navigable to an image document,
    //         show a raster image as the element's own image:
    //         https://github.com/whatwg/html/issues/7939
    if type_.essence().is_image() && !type_.essence().is_xml() && response.has_body {
        show_image(main_thread, embed, response, &response_url, generation);
        return;
    }

    // NB: A type that names neither an image nor a type of document that can be loaded is null, as above.
    if !can_load_document_with_type(&type_) {
        stop_loading(main_thread, embed);
        return;
    }

    // AD-HOC: The spec does not stop an embed from embedding the document that contains it, so the nesting never ends
    //         and the load event never fires. As for an object element, allow one level of self-reference, and display
    //         no plugin at the second.
    if inclusive_ancestor_navigables_with_url(main_thread, embed, &response_url) >= 2 {
        stop_loading(main_thread, embed);
        return;
    }

    //    Otherwise
    core.image.set_resource_request(embed, None);
    core.natural_size_of_content_document.set(absent_natural_size());

    //        1. If element's content navigable is null, then create a new child navigable for element.
    if content_navigable(embed).is_none() {
        create_new_child_navigable(main_thread, embed);
    }

    //        2. Navigate element's content navigable to response's URL using element's node document, with response set
    //           to response, and historyHandling set to "replace".
    // FIXME: Navigate with response set to response, rather than fetching the document a second time.
    if content_navigable(embed).is_some() {
        navigate_content_navigable_with_replace(main_thread, embed, &response_url);
    }

    // NB: The content navigable delays the load event while it loads the document, so the element no longer needs to.
    //     And the navigation fetches the document itself, so this fetch can stop.
    core.load_event_delayer.replace(None);
    abort_fetch(embed);

    //        3. element now represents its content navigable.
    update_representation(main_thread, embed);
}

fn handle_network_error(main_thread: &mut MainThread<'_>, embed: NodeRef) {
    // AD-HOC: The spec leaves whatever a previous src loaded in place. Instead, display no plugin, as nothing loaded.
    stop_loading(main_thread, embed);
    fire_an_event(main_thread, embed, LOAD, 0);
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#concept-embed-type
fn determine_the_type_of_content(
    main_thread: &MainThread<'_>,
    embed: NodeRef,
    response: &EmbedResponse<'_>,
) -> Option<MimeType> {
    // AD-HOC: The spec determines the type of the content only for a plugin, and otherwise returns null, so that the
    //         element displays no plugin for an HTML or SVG document, or for an image. Instead, take the type from the
    //         response's Content-Type, or from a type attribute that names an image type or a type of document that
    //         can be loaded, and show documents and images, as the web expects:
    //         https://github.com/whatwg/html/issues/513
    attribute(as_element(main_thread, embed), ak::fly_string_raw!("type"))
        .and_then(|declared| MimeType::parse(&code_points(declared.units())))
        .filter(|declared| declared.essence().is_image() || can_load_document_with_type(declared))
        .or_else(|| navigable_container::parse_lent_mime_type(response.content_type))
}

fn show_image(
    main_thread: &mut MainThread<'_>,
    embed: NodeRef,
    response: &EmbedResponse<'_>,
    response_url: &Url,
    generation: u64,
) {
    // NB: The setup fetch uses navigation mode, but the raster response is consumed as an image subresource, so it
    //     gets the cross-origin resource policy check of one.
    // https://fetch.spec.whatwg.org/#cross-origin-resource-policy-check
    if matches!(response_url.scheme(), "http" | "https")
        // SAFETY: The element is live, and the caller keeps the response alive.
        && !unsafe { web_html_embed_element_cross_origin_resource_policy_allows(embed, response.response) }
    {
        handle_network_error(main_thread, embed);
        return;
    }
    destroy_the_child_navigable(main_thread, embed);
    let core = embed_core(&embed);
    core.natural_size_of_content_document.set(absent_natural_size());
    // SAFETY: As above.
    let request = unsafe { web_html_embed_element_create_image_request(embed, response.response) };
    core.image.set_resource_request(embed, Some(request));
    // SAFETY: The element is live, and keeps its resource request alive.
    unsafe { web_html_embed_element_observe_image_request(embed, request, generation) };
    update_representation(main_thread, embed);
}

/// # Safety
///
/// As for [`rust_html_embed_element_setup_task`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_embed_element_image_request_ended(embed: &NodeCell, generation: u64, loaded: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, embed) = unsafe { main_thread_and_node(embed) };
    let core = embed_core(&embed);
    if core.setup_generation.get() != generation {
        return;
    }
    if !loaded {
        stop_loading(&mut main_thread, embed);
        return;
    }
    core.image.register_client(embed);
    update_representation(&mut main_thread, embed);
    core.load_event_delayer.replace(None);
    core.fetch_controller.clear();
    fire_an_event(&mut main_thread, embed, LOAD, 0);
}

/// # Safety
///
/// As for [`rust_html_embed_element_setup_task`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_embed_element_rendering_changed(embed: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, embed) = unsafe { main_thread_and_node(embed) };
    if !has_attribute(as_element(&main_thread, embed), ak::fly_string_raw!("src")) || !embed.is_connected() {
        return;
    }
    // SAFETY: The element is live.
    unsafe { web_html_embed_element_queue_rendering_change_task(embed) };
}

/// # Safety
///
/// As for [`rust_html_embed_element_setup_task`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_embed_element_rendering_change_task(embed: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, embed) = unsafe { main_thread_and_node(embed) };
    if embed.cpp_flags().has_layout_box() != embed_core(&embed).was_rendered.get() {
        queue_setup_steps(&mut main_thread, embed);
    }
}

pub(crate) fn ancestor_object_started_showing_fallback_content(main_thread: &mut MainThread<'_>, embed: NodeRef) {
    // NB: The embed may start being rendered now, but it gets its layout box only at the next layout update, which can
    //     come after the object's fetch stops delaying the document's load event. Queueing the setup steps right away
    //     delays that load event until the embed has loaded.
    if has_attribute(as_element(main_thread, embed), ak::fly_string_raw!("src")) {
        queue_setup_steps(main_thread, embed);
    }
}
