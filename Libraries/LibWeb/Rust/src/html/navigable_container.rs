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
//! C++ keeps the navigables, swaps the content navigable of a container, and unloads the documents of a destroyed one.

use crate::css::style::replaced_content::record_replaced_content_input;
use crate::dom::entry_node::EntryNode;
use crate::dom::tree::for_each_shadow_including_descendant;
use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use libsnapshot_rust::SnapshotInParts;
use std::collections::HashSet;

use ak::Utf16View;
use libgc_api::Trace;
use liburl_rust::{BasicParseOptions, Url, basic_parse};
use libwebcommon_rust::high_resolution_time::clocks::coarsened_shared_current_time;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;
use libwebcommon_rust::html::url_length::is_url_too_long_to_navigate_to;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use super::event_loop::task::{TaskSource, queue_an_element_task};
use super::navigable::{
    LocalNavigableRef, NavigableMember, NavigableRef, NavigateParams, NavigationHistoryBehavior, RawLocalNavigableRef,
    RawNavigableRef, RawNullableNavigableRef, inclusive_ancestor_navigables_with_url, navigate,
};
use super::navigation_hooks;
use super::presentational_hints::{attribute, attribute_in_no_namespace};
use super::the_end::schedule_parser_end_check;
use super::{embed, focus, iframe, object};
use crate::bindings_hooks::bindings_hooks;
use crate::crypto::crypto::generate_random_uuid;
use crate::css::css_enums::visibility;
use crate::dom::bindings::may_run_script_and_node as main_thread_and_node_of_call;
use crate::dom::dispatch::{LOAD, fire_an_event};
use crate::dom::element::as_element;
use crate::dom::layout_invalidation::{
    LayoutUpdateReason, publish_dom_paint_facts, set_needs_layout_update, set_needs_repaint_and_hit_test,
};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DocumentLifecycleFlag;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::layout::used_values::FfiCssPixelSize;
use crate::painting::host::FfiNaturalSize;
use crate::stage::MayRunScript;
use crate::stage::script_calls;
use crate::stage::{MainThread, OnMainThread};

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Lays the content document of `container` out again, and reports the state of `container` to the UI process.
    fn web_html_navigable_container_viewport_scrolling_changed(container: RawNodeRef);
    /// Reports the state of `container`, which has a content navigable, to the UI process.
    fn web_html_navigable_container_report_state(container: RawNodeRef);
    /// Notes in the stats log whether the page shows the content navigable of `container`, and reports it to the UI
    /// process if that `changed`. Does nothing without a stats log.
    fn web_html_navigable_container_report_rendering_displayed(container: RawNodeRef, displayed: bool, changed: bool);
    /// Reports `viewport` of the content navigable of `container` to the UI process.
    fn web_html_navigable_container_report_viewport(container: RawNodeRef, viewport: &ReportedContentNavigableViewport);
    /// Writes the ID of the compositor context that the content navigable of `container` paints into to `context_id`,
    /// and returns whether it has one with something to show.
    fn web_html_composited_context_of_content_navigable(container: RawNodeRef, context_id: &mut u64) -> bool;
    /// Destroys `navigable`, whose container's document is being destroyed. Runs no script.
    fn web_html_destroy_navigable_with_its_container_document(navigable: RawNavigableRef);
    fn web_html_invoke_webdriver_bidi_navigable_destroyed(container: RawNodeRef, navigable: RawNavigableRef);
}

script_calls! {
    /// Gives the content navigable of `container` a viewport of `size`, if it has one in this process.
    fn web_html_set_viewport_of_content_navigable(container: RawNodeRef, size: &FfiCssPixelSize, zoom: f64);
    /// Returns a new navigable, initialized given a new document state and `parent`. `target_name` is the raw
    /// word of the navigable target name, or 0 for null.
    fn web_html_create_and_initialize_a_child_navigable(
        document: RawNodeRef,
        target_name: usize,
        parent: RawLocalNavigableRef,
    ) -> RawLocalNavigableRef;
    /// Has the Hub process unload the documents of `navigable` and its descendants, after which C++ runs steps 6 to 9
    /// of destroy a child navigable.
    fn web_html_unload_the_child_navigable(navigable: RawNavigableRef);
    /// Runs steps 6 to 9 of destroy a child navigable.
    fn web_html_finish_destroying_the_child_navigable(navigable: RawNavigableRef);
    /// Has the UI process append the session history traversal steps for the creation of `navigable`, the content
    /// navigable of `container`, and runs the preload scripts of WebDriver BiDi in it.
    fn web_html_append_the_steps_for_creating_a_child_navigable(container: RawNodeRef, navigable: RawLocalNavigableRef);
}

thread_local! {
    /// Every navigable container, which its finalizer removes.
    static NAVIGABLE_CONTAINERS: RefCell<HashSet<NodeRef>> = RefCell::default();
}

/// How the bindings fetch the resources of the embed and object elements.
///
/// Only a ScriptHook can run script, or update style or layout.
pub struct EmbeddedContentHooks {
    /// Fetches the URL for the element, and answers the fetch controller, a cell. Tells the element how the fetch went
    /// with embed::process_response(), or object::resource_did_load() or object::resource_did_fail(), and with
    /// embedded_content_fetch_stopped(), which it all gives `fetch_id`. Runs no script.
    pub fetch: fn(element: &NodeCell, &Url, fetch_id: u64) -> NonNull<c_void>,
    /// Aborts a fetch of the element.
    ///
    /// # Safety
    ///
    /// The fetch controller must be a live cell that fetch() answered.
    pub abort_fetch: unsafe fn(element: &NodeCell, fetch_controller: NonNull<c_void>),
}

/// How the bindings fetch the resources of the embed and object elements. None of the hooks runs script.
pub(crate) fn embedded_content_hooks(_main_thread: &mut MainThread<'_>) -> &'static EmbeddedContentHooks {
    &bindings_hooks().embedded_content
}

/// Tells `element`, an embed or object element, that its fetch `fetch_id` was stopped.
pub fn embedded_content_fetch_stopped(cx: impl OnMainThread, element: &NodeCell, fetch_id: u64) {
    let (mut main_thread, element) = main_thread_and_node_of_call(cx, element);
    match element.class_id() {
        NodeClassId::HTMLEmbedElement => embed::fetch_stopped(&mut main_thread, element, fetch_id),
        NodeClassId::HTMLObjectElement => object::fetch_stopped(element, fetch_id),
        class => unreachable!("{class:?} fetches no embedded content"),
    }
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
    content_navigable: NavigableMember,
    /// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#potentially-delays-the-load-event
    potentially_delays_the_load_event: Cell<bool>,
    content_navigable_may_be_restored: Cell<bool>,
    suppresses_viewport_scrolling: Cell<bool>,
    used_color_scheme_is_dark: Cell<bool>,
    reported_stats_displayed: Cell<Option<bool>>,
    reported_viewport: Cell<Option<ReportedContentNavigableViewport>>,
}

impl NavigableContainerState {
    fn set_content_navigable(&self, main_thread: &MainThread<'_>, container: NodeRef, navigable: Option<NavigableRef>) {
        let focus_changes = self.content_navigable.get().is_some() != navigable.is_some()
            && focus::focused_area(container.document()) == Some(container);
        if focus_changes && navigable.is_some() {
            focus::publish_container_focus(main_thread, container, false);
        }
        self.content_navigable.set(navigable);
        if focus_changes && navigable.is_none() {
            focus::publish_container_focus(main_thread, container, true);
        }
    }
}

impl Default for NavigableContainerState {
    fn default() -> Self {
        Self {
            content_navigable: NavigableMember::null(),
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
#[derive(Default, SnapshotInParts)]
pub(crate) struct NavigableContainerField(#[snapshot(refused = "a frame")] OnceCell<Box<NavigableContainerState>>);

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

/// `on_container` must neither make nor collect a navigable container.
pub(crate) fn for_each_navigable_container(on_container: impl FnMut(NodeRef)) {
    NAVIGABLE_CONTAINERS.with_borrow(|containers| containers.iter().copied().for_each(on_container));
}

/// Calls `steps` with each navigable container in `document`.
pub(super) fn for_each_navigable_container_in(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    mut steps: impl FnMut(&mut MainThread<'_>, NodeRef),
) {
    with_rooted_nodes(main_thread, |main_thread, containers| {
        for_each_navigable_container(|container| {
            if container.document() == document {
                containers.push(container);
            }
        });
        for &container in containers.as_slice() {
            steps(main_thread, container);
        }
    });
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#content-navigable
pub(crate) fn content_navigable(container: NodeRef) -> Option<NavigableRef> {
    state(container)?.content_navigable.get()
}

/// The compositor context that the content navigable of `container` paints into, if that has something to show.
pub(super) fn composited_context_of_content_navigable(_: &MainThread<'_>, container: NodeRef) -> Option<u64> {
    let mut context_id = 0;
    // SAFETY: The container is live.
    unsafe { web_html_composited_context_of_content_navigable(container, &mut context_id) }.then_some(context_id)
}

/// Gives the content navigable of `container` the viewport that a box of the effective zoom `zoom` shows at `size`. A
/// navigable another process hosts learns its viewport from the UI process, which the container tells of the viewport's
/// rect when its document is painted.
// FIXME: Such a navigable does not take the zoom over.
pub(crate) fn set_viewport_of_content_navigable(
    main_thread: &mut MayRunScript<'_>,
    container: NodeRef,
    size: FfiCssPixelSize,
    zoom: f64,
) {
    // SAFETY: The container is live.
    unsafe { web_html_set_viewport_of_content_navigable(main_thread, container, &size, zoom) };
}

/// How many CSS pixels of the document of `container` a CSS pixel of its content navigable is.
pub(crate) fn zoom_of_content_navigable(container: NodeRef) -> f64 {
    content_navigable(container)
        .and_then(NavigableRef::as_local)
        .map_or(1.0, LocalNavigableRef::container_zoom)
}

/// Updates what `container` paints, for a change of its content navigable or of what stands for its document.
fn content_navigable_changed(main_thread: &mut MainThread<'_>, container: NodeRef) {
    publish_dom_paint_facts(main_thread, container);
    set_needs_repaint_and_hit_test(main_thread, container);
}

/// See [`content_navigable_changed`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_content_navigable_changed(container: EntryNode<'_>) {
    let (mut main_thread, container) = container.enter();
    content_navigable_changed(&mut main_thread, container);
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#node-navigable
pub(crate) fn node_navigable(node: NodeRef) -> Option<LocalNavigableRef> {
    node.document_core().node_navigable().get()
}

/// The container of the node navigable of `document`, if that has one in this process.
pub(crate) fn container_of_node_navigable(document: NodeRef) -> Option<NodeRef> {
    node_navigable(document)?.container()
}

/// Whether `container`, or a container around it, has a style that hides it.
pub(crate) fn is_in_hidden_container(main_thread: &MainThread<'_>, container: Option<NodeRef>) -> bool {
    std::iter::successors(container, |container| container_of_node_navigable(container.document())).any(|container| {
        as_element(main_thread, container)
            .installed_style()
            .is_some_and(|style| style.computed_values().visibility() == visibility::HIDDEN)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigable_container_is_hidden(container: EntryNode<'_>) -> bool {
    let (main_thread, container) = container.enter();
    is_in_hidden_container(&main_thread, Some(container))
}

/// The active document of the top-level traversable of the node navigable of `document`, if this process hosts it.
pub(crate) fn top_level_document(document: NodeRef) -> Option<NodeRef> {
    node_navigable(document)?
        .top_level_traversable()
        .as_local()?
        .active_document()
}

/// Whether the node navigable of `document` is a top-level traversable.
pub(crate) fn is_top_level_document(document: NodeRef) -> bool {
    node_navigable(document).is_some_and(|navigable| navigable.is_top_level_traversable())
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#create-a-new-child-navigable
pub(super) fn create_new_child_navigable(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // 1. Let parentNavigable be element's node navigable.
    let parent_navigable = node_navigable(element).expect("the element has a node navigable");

    // 2. Let group be element's node document's browsing context's top-level browsing context's group.
    // NB: The UI process places documents in agents from its canonical browsing context group, so group is not resolved
    //     here.

    // 3. Let browsingContext and document be the result of creating a new browsing context and document given element's
    //    node document, element, and group.
    let document = (navigation_hooks::hooks(main_thread)
        .create_a_new_browsing_context_and_document
        .get(main_thread))(element.cell());
    // SAFETY: The bindings give a live document.
    let document = unsafe { NodeRef::from_cell(document.as_ref(), main_thread) };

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
            main_thread,
            document,
            target_name.as_ref().map_or(0, ak::Utf16String::raw_identity),
            parent_navigable,
        )
    };

    // 9. Set element's content navigable to navigable.
    let state = ensure_state(main_thread, element);
    state.set_content_navigable(main_thread, element, Some(*navigable));
    forget_reports(element);
    navigable.set_container(Some(element));
    content_navigable_changed(main_thread, element);

    // AD-HOC: In a document created for a history traversal, completing this navigable's creation can restore its
    //         session history, and the document's load event waits until then.
    state
        .content_navigable_may_be_restored
        .set(element.document_core().is_loading_for_a_history_traversal());

    // 10. Let historyEntry be navigable's active session history entry.
    // 11. Let traversable be parentNavigable's traversable navigable.
    // 12. Append the following session history traversal steps to traversable:
    // NB: The UI process appends them once it has the navigable.
    // SAFETY: The element is live, and keeps its content navigable alive.
    unsafe { web_html_append_the_steps_for_creating_a_child_navigable(main_thread, element, navigable) };
}

/// Destroys the child navigable of `container`, an iframe or a frame that has left its tree. Where script has inserted it
/// again before that, its post-connection steps have, see [`destroy_the_child_navigable_left_from_removal`].
pub(super) fn destroy_the_child_navigable_of_removed_container(main_thread: &mut MayRunScript<'_>, container: NodeRef) {
    if !container.is_connected() {
        destroy_the_child_navigable(main_thread, container);
    }
}

/// Destroys the child navigable that `container`, which is inserted again by script that ran before
/// [`destroy_the_child_navigable_of_removed_container`] could, still has from before its removal. Answers whether
/// `container` is still connected after the script that this can run.
pub(super) fn destroy_the_child_navigable_left_from_removal(
    main_thread: &mut MayRunScript<'_>,
    container: NodeRef,
) -> bool {
    if content_navigable(container).is_none() {
        return true;
    }
    destroy_the_child_navigable(main_thread, container);
    // NB: That script can also have removed the container and inserted it again, which gave it a new navigable.
    container.is_connected() && content_navigable(container).is_none()
}

/// Can run script.
/// https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-child-navigable
pub(super) fn destroy_the_child_navigable(main_thread: &mut MayRunScript<'_>, container: NodeRef) {
    // 1. Let navigable be container's content navigable.
    let navigable = content_navigable(container);

    // 2. If navigable is null, then return.
    let Some(navigable) = navigable else {
        return;
    };

    if navigable.has_been_destroyed() {
        return;
    }

    // 3. Set container's content navigable to null.
    if let Some(state) = state(container) {
        state.set_content_navigable(main_thread, container, None);
    }
    forget_reports(container);
    navigable.set_container(None);
    schedule_parser_end_check(container.document());
    content_navigable_changed(main_thread, container);

    let local_navigable = navigable.as_local();
    if let Some(local_navigable) = local_navigable {
        // AD-HOC: Otherwise, the navigable's "is delaying load events" flag could delay the load event of container's
        //         node document until the navigable is collected.
        local_navigable.set_delaying_load_events(false);

        // 4. Inform the navigation API about child navigable destruction given navigable.
        // INTEROP: Step 3 leaves navigable without a container, so its document is no longer fully active and the
        //          listeners of the navigate event's abort signal, and of navigateerror, are skipped. Other engines run
        //          them, so navigable is only marked destroyed, which is what makes its document not fully active
        //          here, after this.
        // NB: A navigable hosted by another process informs its navigation API there, when the Hub process's walk
        //     reaches its document.
        local_navigable.inform_the_navigation_api_about_child_navigable_destruction(main_thread);

        // NB: The abort ran script, which may have destroyed the navigable already.
        if navigable.has_been_destroyed() {
            return;
        }
    }
    navigable.set_has_been_destroyed(main_thread);

    // AD-HOC: The spec assumes the active document is non-null in step 5, but unloading an ancestor unloads the child
    //         documents before it fires pagehide at the ancestor, whose handler can then remove this container.
    if local_navigable.is_some_and(|local_navigable| local_navigable.active_document().is_none()) {
        // SAFETY: The navigable is live.
        unsafe { web_html_finish_destroying_the_child_navigable(main_thread, navigable) };
        return;
    }

    // 5. Destroy a document and its descendants given navigable's active document.
    // AD-HOC: We unload the document and its descendants instead, which fires pagehide, visibilitychange and unload
    //         before it destroys them. Other engines fire those events too.
    //         See https://github.com/whatwg/html/issues/12288
    // 6. Let parentDocState be container's node navigable's active session history entry's document state.
    // 7. Remove the nested history from parentDocState's nested histories whose id equals navigable's id.
    // 8. Let traversable be container's node navigable's traversable navigable.
    // 9. Append the following session history traversal steps to traversable:
    // NB: Steps 6 to 9 run once the documents are unloaded.
    // SAFETY: The navigable is live.
    unsafe { web_html_unload_the_child_navigable(main_thread, navigable) };

    // 10. Invoke WebDriver BiDi navigable destroyed with navigable.
    // NB: The Hub process holds the navigable tree, whose navigables are removed once their documents are
    //     destroyed. It reports navigable's destruction as the tree is now.
    // SAFETY: The container and the navigable are live.
    unsafe { web_html_invoke_webdriver_bidi_navigable_destroyed(container, navigable) };
}

pub(super) fn destroy_child_navigables_with_their_container_document(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) {
    for_each_navigable_container_in(main_thread, document, |_, container| {
        if let Some(navigable) = content_navigable(container) {
            // SAFETY: The navigable is live.
            unsafe { web_html_destroy_navigable_with_its_container_document(navigable) };
        }
    });
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#shared-attribute-processing-steps-for-iframe-and-frame-elements
pub(super) fn shared_attribute_processing_steps(
    main_thread: &mut MayRunScript<'_>,
    container: NodeRef,
    initial_insertion: InitialInsertion,
) -> Option<Url> {
    node_navigable(container)?;

    // AD-HOC: If the element was added and immediately removed, the content navigable will be null. Don't process the
    //         src attribute any further.
    content_navigable(container)?;

    // 1. Let url be the URL record about:blank.
    let mut url = about_blank();

    // 2. If element has a src attribute specified, and its value is not the empty string:
    let src = attribute(as_element(main_thread, container), ak::fly_string_raw!("src")).filter(|src| !src.is_empty());
    if let Some(src) = src {
        // 1. Let maybeURL be the result of encoding-parsing a URL given that attribute's value, relative to element's
        //    node document.
        let maybe_url = container.document_object().encoding_parse_url(src.units());

        // 2. If maybeURL is not failure, then set url to maybeURL.
        // AD-HOC: A URL that's too long counts as failure, so that the element still gets a load event.
        if let Some(maybe_url) = maybe_url.filter(|url| !is_url_too_long_to_navigate_to(url)) {
            url = maybe_url;
        }
    }

    // 3. If the inclusive ancestor navigables of element's node navigable contains a navigable whose active document's
    //    URL equals url with exclude fragments set to true, then return null.
    // INTEROP: Allow one level of self-reference, and return null only when a second navigable matches.
    //          Some sites load their own URL in an iframe.
    if inclusive_ancestor_navigables_with_url(container, &url) >= 2 {
        return None;
    }

    // 4. If url matches about:blank and initialInsertion is true, then perform the URL and history update steps given
    //    element's content navigable's active document and url.
    if url_matches_about_blank(&url) && initial_insertion == InitialInsertion::Yes {
        // NB: A newly inserted element's content navigable was created in this process.
        let active_document = content_navigable(container)
            .and_then(NavigableRef::as_local)
            .and_then(LocalNavigableRef::active_document)
            .expect("a newly inserted element's content navigable has an active document");
        (navigation_hooks::hooks(main_thread)
            .perform_url_and_history_update_steps_of_creation
            .get(main_thread))(active_document.cell(), &url);
    }

    // 5. Return url.
    Some(url)
}

/// Can run script. `referrer_policy` is the ReferrerPolicy::ReferrerPolicy.
/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#navigate-an-iframe-or-frame
pub(super) fn navigate_an_iframe_or_frame(
    main_thread: &mut MayRunScript<'_>,
    container: NodeRef,
    url: &Url,
    referrer_policy: usize,
    srcdoc_string: Option<&ak::Utf16String>,
    initial_insertion: InitialInsertion,
) {
    // 1. Let historyHandling be "auto".
    let mut history_handling = NavigationHistoryBehavior::Auto;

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
        history_handling = NavigationHistoryBehavior::Replace;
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
    navigate_content_navigable(
        main_thread,
        container,
        url,
        &NavigateParams {
            srcdoc: srcdoc_string.map_or(0, ak::Utf16String::raw_identity),
            navigation_id: navigation_id.as_ref().map_or(0, ak::Utf16String::raw_identity),
            referrer_policy,
            history_handling,
            is_initial_insertion: initial_insertion == InitialInsertion::Yes,
            ..NavigateParams::default()
        },
    );
}

/// Can run script. Navigates the content navigable of `container` to `url` using the node document of `container`.
pub(super) fn navigate_content_navigable(
    main_thread: &mut MayRunScript<'_>,
    container: NodeRef,
    url: &Url,
    params: &NavigateParams,
) {
    let content_navigable = content_navigable(container).expect("the container has a content navigable");
    navigate(main_thread, content_navigable, url, Some(container.document()), params)
        .expect("navigate only throws if exceptionsEnabled is true");
}

pub(super) fn report_container_state(_: &mut MainThread<'_>, container: NodeRef) {
    // SAFETY: The container is live.
    unsafe { web_html_navigable_container_report_state(container) };
}

/// Reports the state of the containers of `document` that processes hosting their content navigables read, which
/// includes the policy container of `document`.
pub(super) fn report_container_state_of_child_navigables(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // NB: Navigable containers in shadow trees have child navigables too.
    for_each_shadow_including_descendant(document, &mut |node| {
        if node.class_id().is_a(NodeClassId::NavigableContainer) && content_navigable(node).is_some() {
            report_container_state(main_thread, node);
        }
    });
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
    schedule_parser_end_check(container.document());
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigable_container_content_navigable_completely_finished_loading(
    container: EntryNode<'_>,
) {
    let (mut main_thread, container) = container.enter();
    content_navigable_completely_finished_loading(&mut main_thread, container);
}

/// Has the document of `container` see whether its parser can go on, as its content navigable may not delay the load
/// event of the document anymore.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigable_container_schedule_parser_end_check(container: EntryNode<'_>) {
    let (_, container) = container.enter();
    schedule_parser_end_check(container.document());
}

/// The natural size of the document that `container` shows in its content navigable, if it is an embed or object element
/// that shows one.
pub(crate) fn natural_size_of_shown_content_document(container: NodeRef) -> Option<FfiNaturalSize> {
    match container.class_id() {
        NodeClassId::HTMLEmbedElement => embed::natural_size_of_shown_content_document(container),
        NodeClassId::HTMLObjectElement => object::natural_size_of_shown_content_document(container),
        _ => None,
    }
}

/// Hands `container` the natural size of the <svg> document element of the document its content navigable shows, which
/// only sizes an embed or object element.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_natural_size_of_content_document(
    container: EntryNode<'_>,
    natural_size: &FfiNaturalSize,
) {
    let (mut main_thread, container) = container.enter();
    set_natural_size_of_content_document(&mut main_thread, container, natural_size);
}

pub(crate) fn set_natural_size_of_content_document(
    main_thread: &mut MainThread<'_>,
    container: NodeRef,
    natural_size: &FfiNaturalSize,
) {
    match container.class_id() {
        NodeClassId::HTMLEmbedElement => embed::set_natural_size_of_content_document(container, *natural_size),
        NodeClassId::HTMLObjectElement => object::set_natural_size_of_content_document(container, *natural_size),
        _ => return,
    }
    record_replaced_content_input(main_thread, container);
    set_needs_layout_update(main_thread, container, LayoutUpdateReason::EmbeddedDocumentResized);
}

pub(super) fn can_load_document_with_type(type_: &MimeType) -> bool {
    let essence = type_.essence();
    if essence.is_xml() {
        // NB: Which XML MIME types are rendered is up to the user agent. These are the ones that DOMParser supports.
        return ["application/xhtml+xml", "application/xml", "image/svg+xml", "text/xml"]
            .iter()
            .any(|xml_type| essence.is(xml_type));
    }
    essence.is_html()
        || essence.is_javascript()
        || essence.is_json()
        || essence.is_image()
        || essence.is_audio_or_video()
        || [
            "application/pdf",
            "multipart/x-mixed-replace",
            "text/css",
            "text/markdown",
            "text/pdf",
            "text/plain",
            "text/vtt",
        ]
        .iter()
        .any(|type_| essence.is(type_))
}

/// The URL record about:blank.
pub fn about_blank() -> Url {
    basic_parse("about:blank", BasicParseOptions::new()).expect("about:blank is a valid URL")
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#matches-about:blank
pub fn url_matches_about_blank<Serialization: AsRef<str>, BlobUrlEntrySlot>(
    url: &Url<Serialization, BlobUrlEntrySlot>,
) -> bool {
    // A URL matches about:blank if its scheme is "about", its path contains a single string "blank", its username and
    // password are the empty string, and its host is null.
    url.scheme() == "about"
        && url.serialize_path() == "blank"
        && url.username().is_empty()
        && url.password().is_empty()
        && url.serialized_host().is_none()
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#matches-about:srcdoc
pub(crate) fn url_matches_about_srcdoc<Serialization: AsRef<str>, BlobUrlEntrySlot>(
    url: &Url<Serialization, BlobUrlEntrySlot>,
) -> bool {
    // A URL matches about:srcdoc if its scheme is "about", its path contains a single string "srcdoc", its query is null,
    // its username and password are the empty string, and its host is null.
    url.scheme() == "about"
        && url.serialize_path() == "srcdoc"
        && url.query().is_none()
        && url.username().is_empty()
        && url.password().is_empty()
        && url.serialized_host().is_none()
}

/// The active document of the content navigable of `container`, where it has one and this process hosts it.
pub(crate) fn active_document_of_content_navigable(container: NodeRef) -> Option<NodeRef> {
    content_navigable(container)?.as_local()?.active_document()
}

/// https://html.spec.whatwg.org/multipage/browsers.html#concept-bcc-content-document
pub(crate) fn content_document_of(container: NodeRef) -> Option<NodeRef> {
    // 1. If container's content navigable is null, then return null.
    content_navigable(container)?;

    // 2. Let document be container's content navigable's active document.
    // NB: A document hosted by another process is never same origin-domain with container's node document here, until
    //     same-origin documents of different pages are stitched together.
    // AD-HOC: The active document can be null during navigation, after the old document has been destroyed but before
    //         the new document has been set.
    let document = active_document_of_content_navigable(container)?;

    // 3. If document's origin and container's node document's origin are not same origin-domain, then return null.
    if !document
        .document_core()
        .origin
        .get()
        .is_same_origin_domain(&container.document().document_core().origin.get())
    {
        return None;
    }

    // 4. Return document.
    Some(document)
}

/// https://html.spec.whatwg.org/multipage/browsers.html#concept-bcc-content-document
pub fn content_document(cx: impl OnMainThread, container: &NodeCell) -> Option<NodeRef> {
    let (_, node) = main_thread_and_node_of_call(cx, container);
    content_document_of(node)
}

/// https://html.spec.whatwg.org/multipage/embedded-content-other.html#dom-media-getsvgdocument
pub fn get_svg_document(cx: impl OnMainThread, container: &NodeCell) -> Option<NodeRef> {
    let (_, node) = main_thread_and_node_of_call(cx, container);

    // 1. Let document be this element's content document.
    let document = content_document_of(node);

    // 2. If document is non-null and was created by the page load processing model for XML files section because the computed type of the resource in the navigate algorithm was image/svg+xml, then return document.
    if let Some(document) = document
        && Utf16View::from(document.document_core().content_type().units()) == "image/svg+xml"
    {
        return Some(document);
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
    if content_navigable.is_in_a_destroyed_subtree() {
        return core::ptr::null_mut();
    }

    content_navigable.active_window_proxy()
}

/// The active HTML::WindowProxy of the content navigable of `container`, a navigable container, if it has a content
/// navigable.
pub fn active_window_proxy_of_content_navigable(cx: impl OnMainThread, container: &NodeCell) -> Option<*mut c_void> {
    let (_, container) = main_thread_and_node_of_call(cx, container);
    content_navigable(container).map(NavigableRef::active_window_proxy)
}

/// The ID of the content navigable of `container`, a navigable container, if it has a content navigable.
pub fn content_navigable_id(cx: impl OnMainThread, container: &NodeCell) -> Option<CrossProcessId> {
    let (_, container) = main_thread_and_node_of_call(cx, container);
    content_navigable(container).map(NavigableRef::id)
}

/// The content navigable of `container`, or null.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigable_container_content_navigable(container: EntryNode<'_>) -> RawNullableNavigableRef {
    let (_, container) = container.enter();
    content_navigable(container).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigable_container_set_content_navigable(
    container: EntryNode<'_>,
    navigable: RawNavigableRef,
) {
    let (mut main_thread, container) = container.enter();
    ensure_state(&mut main_thread, container).set_content_navigable(&main_thread, container, Some(navigable));
}

/// Forgets what `container` reported to the UI process about its content navigable, so that it reports it again.
fn forget_reports(container: NodeRef) {
    if let Some(state) = state(container) {
        state.reported_viewport.set(None);
        state.reported_stats_displayed.set(None);
    }
}

/// Whether the content navigable of `container` could still be restored until this call.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigable_container_take_content_navigable_may_be_restored(
    container: EntryNode<'_>,
) -> bool {
    let (_, container) = container.enter();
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

    content_navigable.delays_the_load_event_of_its_container()
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#potentially-delays-the-load-event
pub(super) fn set_potentially_delays_the_load_event(main_thread: &mut MainThread<'_>, container: NodeRef, value: bool) {
    ensure_state(main_thread, container)
        .potentially_delays_the_load_event
        .set(value);
    if !value {
        schedule_parser_end_check(container.document());
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigable_container_suppresses_viewport_scrolling(container: EntryNode<'_>) -> bool {
    let (_, container) = container.enter();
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

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigable_container_used_color_scheme_is_dark(container: EntryNode<'_>) -> bool {
    let (_, container) = container.enter();
    state(container).is_some_and(|state| state.used_color_scheme_is_dark.get())
}

/// Reports the used color scheme of `container`, which has a content navigable, where that changed. A content navigable
/// whose document another process hosts decides by it whether its canvas is opaque.
pub(super) fn report_used_color_scheme(main_thread: &mut MainThread<'_>, container: NodeRef, is_dark: bool) {
    let state = ensure_state(main_thread, container);
    if state.used_color_scheme_is_dark.replace(is_dark) != is_dark {
        report_container_state(main_thread, container);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigable_container_stats_displayed(container: EntryNode<'_>) -> bool {
    let (_, container) = container.enter();
    state(container).is_some_and(|state| state.reported_stats_displayed.get() == Some(true))
}

/// Reports whether the page shows any of what `container`, which has a content navigable, embeds, for the stats log.
pub(super) fn report_rendering_displayed(main_thread: &mut MainThread<'_>, container: NodeRef, displayed: bool) {
    let state = ensure_state(main_thread, container);
    let changed = state.reported_stats_displayed.replace(Some(displayed)) != Some(displayed);
    // SAFETY: The container is live, and has a content navigable.
    unsafe { web_html_navigable_container_report_rendering_displayed(container, displayed, changed) };
}

/// Reports `viewport` of the content navigable that `container` has, where it changed.
pub(super) fn report_viewport(
    main_thread: &mut MainThread<'_>,
    container: NodeRef,
    viewport: ReportedContentNavigableViewport,
) {
    let state = ensure_state(main_thread, container);
    if state.reported_viewport.replace(Some(viewport)) != Some(viewport) {
        // SAFETY: The container is live, and has a content navigable.
        unsafe { web_html_navigable_container_report_viewport(container, &viewport) };
    }
}
