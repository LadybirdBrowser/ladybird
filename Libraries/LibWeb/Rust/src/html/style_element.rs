/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The style elements, HTML and SVG, whose associated CSS style sheets are made from their child text content,
//! https://html.spec.whatwg.org/multipage/semantics.html#the-style-element
//!
//! An HTML style element keeps its state in its payload, and an SVG style element with the state it keeps of its element
//! instances, see svg/use_element.rs.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;

use crate::css::style::scope_sheets;
use crate::css::style::scope_sheets::ScopeSheet;
use crate::css::style::sheet_input;
use crate::css::style_sheet::NativeStyleSheet;
use crate::css::style_sheet::NativeStyleSheetFlag;
use crate::dom::bindings::OnMainThread;
use crate::dom::bindings::OnMainThreadByContract;
use crate::dom::bindings::node;
use crate::dom::dispatch::ERROR;
use crate::dom::dispatch::LOAD;
use crate::dom::dispatch::fire_an_event;
use crate::dom::element::as_element;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::queries::child_text_content;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::units_equal_ascii;
use crate::editing::document_editing::WeakNode;
use crate::html::body::changed_attribute_value;
use crate::html::link::HeldSheet;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::html::script;
use crate::html::script::DocumentLoadEventDelayer;
use crate::stage::MainThread;
use crate::svg::use_element::ensure_svg_style_state;
use crate::svg::use_element::svg_style_state;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Whether the node document of `element` is a temporary document for fragment parsing.
    fn web_html_style_element_document_is_temporary_for_fragment_parsing(element: NonNull<NodeCell>) -> bool;
    /// Whether the Should element's inline behavior be blocked by Content Security Policy? algorithm returns "Blocked"
    /// for `element`, "style" and `source_text`.
    fn web_html_style_element_inline_behavior_is_blocked_by_csp(element: NonNull<NodeCell>, source_text: usize)
    -> bool;
    /// The NativeStyleSheet of a new CSS style sheet parsed from `text` in the node document of `element`, whose
    /// reference to the state of the sheet passes to the caller.
    fn web_html_style_element_parse_a_style_sheet(element: NonNull<NodeCell>, text: usize) -> NonNull<c_void>;
    /// The CSS::StyleSheetState::LoadingState of the critical subresources of the state `companion`.
    fn web_html_style_element_sheet_loading_state(companion: *const c_void) -> u8;
    /// Queues an element task on the networking task source given `element` that runs
    /// rust_html_style_element_critical_subresources_task() with `success` and `generation`.
    fn web_html_style_element_queue_critical_subresources_task(
        element: NonNull<NodeCell>,
        success: bool,
        generation: u64,
    );
}

/// The CSS::StyleSheetState::LoadingState values that the steps tell apart.
const LOADING_STATE_LOADING: u8 = 1;
const LOADING_STATE_LOADED: u8 = 2;
const LOADING_STATE_ERROR: u8 = 3;

/// The state of a style element.
#[derive(Default)]
pub(crate) struct StyleCore {
    /// The STYLE_* flags of the element.
    flags: Cell<u8>,
    /// AD-HOC: The number of times the element's associated CSS style sheet was replaced or removed, which tells the
    ///         tasks queued for an earlier sheet to do nothing.
    style_sheet_update_generation: Cell<u64>,
    /// The document whose parser created the element.
    parser_document: Cell<Option<WeakNode>>,
    /// https://www.w3.org/TR/cssom/#associated-css-style-sheet
    associated_css_style_sheet: HeldSheet<ScopeSheet>,
    /// What delays the load event of the element's node document while its style sheet blocks scripts.
    document_load_event_delayer: Cell<Option<DocumentLoadEventDelayer>>,
}

/// Whether the associated CSS style sheet was created as the parser popped the element.
const STYLE_SHEET_WAS_CREATED_BY_PARSER: u8 = 1 << 0;
/// Whether the associated CSS style sheet was enabled when the parser created it.
const STYLE_SHEET_WAS_ENABLED_WHEN_CREATED_BY_PARSER: u8 = 1 << 1;
/// Whether the media of the associated CSS style sheet matches the environment.
const STYLE_SHEET_MEDIA_MATCHES_ENVIRONMENT: u8 = 1 << 2;
/// Whether the associated CSS style sheet the parser created still loads critical subresources that block scripts.
const STYLE_SHEET_LOAD_IS_PENDING_FOR_SCRIPT_BLOCKING: u8 = 1 << 3;
/// Whether the element is in the script-blocking style sheet set of its node document.
const STYLE_SHEET_IS_BLOCKING_SCRIPTS: u8 = 1 << 4;
/// Whether the element is on the stack of open elements of a parser.
const STYLE_IS_ON_PARSER_STACK_OF_OPEN_ELEMENTS: u8 = 1 << 5;

// SAFETY: Visits the state of the sheet the element holds. The other fields hold no cells, as the parser document is
//         held weakly, and the delayer holds its document weakly.
unsafe impl Trace for StyleCore {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.associated_css_style_sheet.trace(visitor);
    }
}

impl RustPayload for StyleCore {
    const NAME: &'static str = "HTMLStyleElement";

    #[inline(always)]
    fn new() -> Self {
        Self::default()
    }

    fn release(&self) {
        self.associated_css_style_sheet.set(None);
    }
}

// NB: The state of an SVG style element is not a payload, so it lets go of the sheet as it is dropped.
impl Drop for StyleCore {
    fn drop(&mut self) {
        self.associated_css_style_sheet.set(None);
    }
}

/// The class of the HTML style elements, whose state is a StyleCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<StyleCore>();

/// Whether nodes of the class `class_id` are style elements.
#[inline(always)]
pub(crate) fn is_style_element_class(class_id: NodeClassId) -> bool {
    class_id == NodeClassId::HTMLStyleElement || class_id == NodeClassId::SVGStyleElement
}

/// The core of `element`, a style element.
fn style_core<'a>(main_thread: &mut MainThread<'_>, element: NodeRef) -> &'a StyleCore {
    if element.class_id() == NodeClassId::HTMLStyleElement {
        // SAFETY: The payload of an HTML style element is a StyleCore, which lives as long as the element.
        return unsafe { &*core::ptr::from_ref(element.payload::<StyleCore>()) };
    }
    assert!(element.class_id() == NodeClassId::SVGStyleElement);
    ensure_svg_style_state(main_thread, element)
}

/// The core of `element`, a style element, where it has one.
fn existing_style_core<'a>(element: NodeRef) -> Option<&'a StyleCore> {
    if element.class_id() == NodeClassId::HTMLStyleElement {
        // SAFETY: The payload of an HTML style element is a StyleCore, which lives as long as the element.
        return Some(unsafe { &*core::ptr::from_ref(element.payload::<StyleCore>()) });
    }
    assert!(element.class_id() == NodeClassId::SVGStyleElement);
    svg_style_state(element)
}

impl StyleCore {
    #[inline(always)]
    fn has(&self, flag: u8) -> bool {
        self.flags.get() & flag != 0
    }

    #[inline(always)]
    fn set(&self, flag: u8, value: bool) {
        let flags = self.flags.get();
        self.flags.set(if value { flags | flag } else { flags & !flag });
    }

    fn parser_document(&self) -> Option<NodeRef> {
        let parser_document = self.parser_document.take();
        let document = parser_document.as_ref().and_then(WeakNode::get);
        self.parser_document.set(parser_document);
        document
    }

    fn stop_delaying_document_load_event(&self) {
        drop(self.document_load_event_delayer.take());
    }

    fn clear_associated_css_style_sheet_parser_blocking_state(&self) {
        self.set(
            STYLE_SHEET_WAS_CREATED_BY_PARSER
                | STYLE_SHEET_WAS_ENABLED_WHEN_CREATED_BY_PARSER
                | STYLE_SHEET_MEDIA_MATCHES_ENVIRONMENT
                | STYLE_SHEET_LOAD_IS_PENDING_FOR_SCRIPT_BLOCKING
                | STYLE_SHEET_IS_BLOCKING_SCRIPTS,
            false,
        );
    }
}

fn is_render_blocking(element: NodeRef) -> bool {
    // SAFETY: The element is live.
    unsafe { script::web_dom_element_is_render_blocking(element.cell().into()) }
}

fn unblock_rendering(element: NodeRef) {
    // SAFETY: The element is live.
    unsafe { script::web_dom_element_unblock_rendering(element.cell().into()) };
}

fn loading_state(sheet: &NativeStyleSheet) -> u8 {
    // SAFETY: The element holds the state of its sheet.
    unsafe { web_html_style_element_sheet_loading_state(sheet.companion()) }
}

/// Sets the document whose parser created `element`, a style element, which is now on the parser's stack of open
/// elements.
pub(crate) fn set_parser_document(main_thread: &mut MainThread<'_>, element: NodeRef, document: NodeRef) {
    let core = style_core(main_thread, element);
    core.parser_document.set(Some(WeakNode::new(document)));
    core.set(STYLE_IS_ON_PARSER_STACK_OF_OPEN_ELEMENTS, true);
}

/// Runs the steps for `element`, a style element, being popped off the stack of open elements of a parser.
pub(crate) fn did_pop_off_parser_stack_of_open_elements(main_thread: &mut MainThread<'_>, element: NodeRef) {
    style_core(main_thread, element).set(STYLE_IS_ON_PARSER_STACK_OF_OPEN_ELEMENTS, false);
    update_a_style_block(main_thread, element, UpdateSource::ParserPop);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateSource {
    Dynamic,
    ParserPop,
}

fn update_a_style_block_for_dynamic_change(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if style_core(main_thread, element).has(STYLE_IS_ON_PARSER_STACK_OF_OPEN_ELEMENTS) {
        return;
    }
    update_a_style_block(main_thread, element, UpdateSource::Dynamic);
}

// The user agent must run the "update a style block" algorithm whenever one of the following conditions occur:
// The element is popped off the stack of open elements of an HTML parser or XML parser.
//
// NOTE: This is basically done by children_changed_steps() today:
// The element's children changed steps run.
//
// NOTE: This is basically done by insertion_steps() and removing_steps() today:
// The element is not on the stack of open elements of an HTML parser or XML parser, and it becomes connected or disconnected.
//
// https://html.spec.whatwg.org/multipage/semantics.html#update-a-style-block
fn update_a_style_block(main_thread: &mut MainThread<'_>, element: NodeRef, update_source: UpdateSource) {
    // OPTIMIZATION: Skip parsing CSS if we're in the middle of parsing a HTML fragment.
    //               The style block will be parsed upon insertion into a proper document.
    // SAFETY: The element is live.
    if unsafe { web_html_style_element_document_is_temporary_for_fragment_parsing(element.cell().into()) } {
        return;
    }

    // 1. Let element be the style element.
    let core = style_core(main_thread, element);

    // 2. If element has an associated CSS style sheet, remove the CSS style sheet in question.
    let replaced_sheet = core.associated_css_style_sheet.take();
    let replaced_sheet_scope = replaced_sheet
        .as_deref()
        .and_then(scope_sheets::style_element_remove_sheet);
    let replaced_sheet_and_scope = replaced_sheet.as_deref().zip(replaced_sheet_scope);

    // AD-HOC: The script-blocking style sheet set tracks elements, but a style element's associated sheet can be
    //         replaced before that sheet's critical subresources finish loading. Keep that set and any queued
    //         completions in sync with the sheet removed above.
    core.style_sheet_update_generation
        .set(core.style_sheet_update_generation.get() + 1);
    // NB: Keep an existing render-blocking entry while replacing its sheet. Once the body exists,
    //     removing the entry would prevent the new sheet from blocking rendering again.
    let keep_render_blocking =
        create_the_associated_css_style_sheet(main_thread, element, core, update_source, replaced_sheet_and_scope);
    if !keep_render_blocking && is_render_blocking(element) {
        unblock_rendering(element);
    }
}

/// Runs steps 3 to 8 of updating the style block of `element`, after removing `replaced_sheet_and_scope`, its sheet
/// and the scope that has yet to record its detachment, where it had one, and answers whether `element` now blocks
/// rendering.
fn create_the_associated_css_style_sheet(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    core: &StyleCore,
    update_source: UpdateSource,
    replaced_sheet_and_scope: Option<(&NativeStyleSheet, NodeRef)>,
) -> bool {
    let record_deferred_detachment = || {
        if let Some((replaced_sheet, scope)) = replaced_sheet_and_scope {
            sheet_input::record_stylesheet_detached(replaced_sheet, scope);
        }
    };
    remove_from_script_blocking_style_sheet_set_if_needed(element, core);
    core.clear_associated_css_style_sheet_parser_blocking_state();

    // 3. If element is not connected, then return.
    if !element.is_connected() {
        record_deferred_detachment();
        return false;
    }

    // 4. If element's type attribute is present and its value is neither the empty string nor an ASCII
    //    case-insensitive match for "text/css", then return.
    if attribute(as_element(main_thread, element), ak::fly_string_raw!("type"))
        .is_some_and(|value| !value.is_empty() && !equals_ignoring_case(value.units(), "text/css"))
    {
        record_deferred_detachment();
        return false;
    }

    // 5. If the Should element's inline behavior be blocked by Content Security Policy? algorithm returns "Blocked"
    //    when executed upon element, "style", and element's child text content, then return. [CSP]
    // INTEROP: The policies of a page do not govern a style block that script of a wrapper world other than the main
    //          one updates, as they do not in other browsers: such script has its own policy. Once script of the main
    //          world changes the element, the block is checked again.
    let child_text = child_text_content(main_thread, element);
    // SAFETY: The element is live, and the string lives for the calls.
    if !unsafe { script::web_html_script_element_running_script_is_of_other_world() }
        && unsafe {
            web_html_style_element_inline_behavior_is_blocked_by_csp(element.cell().into(), child_text.raw_identity())
        }
    {
        record_deferred_detachment();
        return false;
    }

    // 6. Create a CSS style sheet with the following properties:
    //        type
    //            text/css
    //        owner node
    //            element
    //        media
    //            The media attribute of element.
    //        title
    //            The title attribute of element, if element is in a document tree, or the empty string otherwise.
    //        alternate flag
    //            Unset.
    //        origin-clean flag
    //            Set.
    //        location
    //        parent CSS style sheet
    //        owner CSS rule
    //            null
    //        disabled flag
    //            Left at its default value.
    //        CSS rules
    //          Left uninitialized.
    // AD-HOC: The spec never tells us when to parse this style sheet, but the most logical place is here.
    // SAFETY: The element is live, the string lives for the call, and C++ returns a live sheet with a reference to its
    //         state, which the element takes over.
    let sheet = unsafe {
        let sheet = web_html_style_element_parse_a_style_sheet(element.cell().into(), child_text.raw_identity());
        ScopeSheet::adopt(sheet.cast::<NativeStyleSheet>().as_ref())
    };
    let sheet_ref = sheet.retained();
    core.associated_css_style_sheet.set(Some(sheet));
    // SAFETY: The steps run on the main thread.
    let cx = unsafe { OnMainThreadByContract::new() };
    scope_sheets::style_element_add_sheet(
        cx,
        element,
        &sheet_ref,
        replaced_sheet_and_scope.map(|(replaced_sheet, _)| replaced_sheet),
    );

    evaluate_associated_style_sheet_media_queries(element, core);
    if update_source == UpdateSource::ParserPop {
        let enabled = !sheet_ref.flag(NativeStyleSheetFlag::Disabled);
        core.set(STYLE_SHEET_WAS_CREATED_BY_PARSER, true);
        core.set(STYLE_SHEET_WAS_ENABLED_WHEN_CREATED_BY_PARSER, enabled);
        core.set(
            STYLE_SHEET_LOAD_IS_PENDING_FOR_SCRIPT_BLOCKING,
            enabled
                && core.has(STYLE_SHEET_MEDIA_MATCHES_ENVIRONMENT)
                && loading_state(&sheet_ref) == LOADING_STATE_LOADING,
        );
    }

    // 7. If element contributes a script-blocking style sheet, append element to its node document's script-blocking
    //    style sheet set.
    if contributes_a_script_blocking_style_sheet(element, core) {
        core.stop_delaying_document_load_event();
        core.document_load_event_delayer
            .set(Some(DocumentLoadEventDelayer::new(element.document())));
        script::script_blocking_style_sheet_set_append(main_thread, element.document(), element);
        core.set(STYLE_SHEET_IS_BLOCKING_SCRIPTS, true);
    }

    // 8. If element's media attribute's value matches the environment and element is potentially render-blocking, then
    //    block rendering on element.
    let mut keep_render_blocking = false;
    // SAFETY: The element is live.
    if core.has(STYLE_SHEET_MEDIA_MATCHES_ENVIRONMENT)
        && unsafe { script::web_dom_element_is_potentially_render_blocking(element.cell().into()) }
    {
        // SAFETY: As above.
        unsafe { script::web_dom_element_block_rendering(element.cell().into()) };
        keep_render_blocking = true;
    }

    // AD-HOC: Check if we have already loaded the sheet's resources.
    let loading_state = loading_state(&sheet_ref);
    if loading_state == LOADING_STATE_LOADED || loading_state == LOADING_STATE_ERROR {
        finished_loading_critical_subresources(element, core, loading_state == LOADING_STATE_ERROR);
    }
    keep_render_blocking
}

// https://html.spec.whatwg.org/multipage/semantics.html#the-style-element:critical-subresources
fn finished_loading_critical_subresources(element: NodeRef, core: &StyleCore, any_failed: bool) {
    // 1. Let element be the style element associated with the style sheet in question.
    let style_sheet_update_generation = core.style_sheet_update_generation.get();

    // 2. Let success be true.
    let mut success = true;

    // 3. If the attempts to obtain any of the style sheet's critical subresources failed for any reason
    //    (e.g., DNS error, HTTP 404 response, a connection being prematurely closed, unsupported Content-Type),
    //    set success to false.
    //    Note that content-specific errors, e.g., CSS parse errors or PNG decoding errors, do not affect success.
    if any_failed {
        success = false;
    }

    // 4. Queue an element task on the networking task source given element and the following steps:
    // NB: rust_html_style_element_critical_subresources_task() runs the steps.
    // SAFETY: The element is live.
    unsafe {
        web_html_style_element_queue_critical_subresources_task(
            element.cell().into(),
            success,
            style_sheet_update_generation,
        );
    }
    core.stop_delaying_document_load_event();
}

/// The steps of the element task that finished_loading_critical_subresources() queues.
fn critical_subresources_task(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    success: bool,
    style_sheet_update_generation: u64,
) {
    // AD-HOC: If the associated stylesheet has been replaced or removed since this task was queued, ignore it.
    let core = style_core(main_thread, element);
    if core.style_sheet_update_generation.get() != style_sheet_update_generation {
        return;
    }

    // 1. If success is true, fire an event named load at element.
    // 2. Otherwise, fire an event named error at element.
    fire_an_event(main_thread, element, if success { LOAD } else { ERROR }, 0);
    // NB: A load or error handler can replace the sheet and start blocking for its new resources.
    if core.style_sheet_update_generation.get() != style_sheet_update_generation {
        return;
    }

    // 3. If element contributes a script-blocking style sheet:
    if contributes_a_script_blocking_style_sheet(element, core) {
        // 1. Assert: element's node document's script-blocking style sheet set contains element.
        assert!(script::script_blocking_style_sheet_set_contains(
            element.document(),
            element
        ));
        assert!(core.has(STYLE_SHEET_IS_BLOCKING_SCRIPTS));
        // 2. Remove element from its node document's script-blocking style sheet set.
        script::script_blocking_style_sheet_set_remove(element.document(), element);
        core.set(STYLE_SHEET_IS_BLOCKING_SCRIPTS, false);
    }
    // 4. Unblock rendering on element.
    unblock_rendering(element);
    core.set(STYLE_SHEET_LOAD_IS_PENDING_FOR_SCRIPT_BLOCKING, false);
}

fn associated_style_sheet_media_attribute_changed(element: NodeRef, core: &StyleCore) {
    evaluate_associated_style_sheet_media_queries(element, core);
    if !contributes_a_script_blocking_style_sheet(element, core) {
        remove_from_script_blocking_style_sheet_set_if_needed(element, core);
        core.set(STYLE_SHEET_LOAD_IS_PENDING_FOR_SCRIPT_BLOCKING, false);
    }
}

// https://html.spec.whatwg.org/multipage/semantics.html#contributes-a-script-blocking-style-sheet
fn contributes_a_script_blocking_style_sheet(element: NodeRef, core: &StyleCore) -> bool {
    // An element el in the context of a Document of an HTML parser or XML parser contributes a script-blocking style
    // sheet if all of the following are true:

    // el was created by that Document's parser.
    if core.parser_document() != Some(element.document()) {
        return false;
    }

    if !core.has(STYLE_SHEET_WAS_CREATED_BY_PARSER) {
        return false;
    }

    // el is either a style element or a link element that was an external resource link that contributes to the
    // styling processing model when the el was created by the parser.
    // NB: This is a style element, so all good!

    // el's media attribute's value matches the environment.
    if !core.has(STYLE_SHEET_MEDIA_MATCHES_ENVIRONMENT) {
        return false;
    }

    // el's style sheet was enabled when the element was created by the parser.
    if !core.has(STYLE_SHEET_WAS_ENABLED_WHEN_CREATED_BY_PARSER) {
        return false;
    }

    // FIXME: The last time the event loop reached step 1, el's root was that Document.

    // FIXME: The user agent hasn't given up on loading that particular style sheet yet.
    //        A user agent may give up on loading a style sheet at any time.

    // AD-HOC: Once this parser-created stylesheet has finished loading or stopped blocking scripts, it no longer
    //         contributes a script-blocking stylesheet even though it is still the current associated stylesheet.
    // FIXME: May not be needed once the other clauses above are implemented.
    if !core.has(STYLE_SHEET_LOAD_IS_PENDING_FOR_SCRIPT_BLOCKING) {
        return false;
    }

    true
}

fn evaluate_associated_style_sheet_media_queries(element: NodeRef, core: &StyleCore) {
    let Some(sheet) = core.associated_css_style_sheet.get() else {
        core.set(STYLE_SHEET_MEDIA_MATCHES_ENVIRONMENT, false);
        return;
    };
    sheet_input::evaluate_media_queries(&sheet, element.document());
    core.set(STYLE_SHEET_MEDIA_MATCHES_ENVIRONMENT, sheet.media().matches());
}

fn remove_from_script_blocking_style_sheet_set_if_needed(element: NodeRef, core: &StyleCore) {
    if !core.has(STYLE_SHEET_IS_BLOCKING_SCRIPTS) {
        return;
    }
    if script::script_blocking_style_sheet_set_contains(element.document(), element) {
        script::script_blocking_style_sheet_set_remove(element.document(), element);
    }
    core.set(STYLE_SHEET_IS_BLOCKING_SCRIPTS, false);
    core.stop_delaying_document_load_event();
}

/// The attribute change steps of a style element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let local_name = name.local_name().units();
    if units_equal_ascii(local_name, "media") {
        let core = style_core(main_thread, element);
        let Some(sheet) = core.associated_css_style_sheet.get() else {
            return;
        };
        let media = sheet.media();
        if changed_attribute_value(main_thread, element, name, |value| media.set_media_text(value.units())).is_none() {
            media.set_media_text(ak::Utf16StringUnits::Ascii(&[]));
        }
        // SAFETY: The steps run on the main thread.
        sheet_input::media_changed(unsafe { OnMainThreadByContract::new() }, &sheet, false);
        associated_style_sheet_media_attribute_changed(element, core);
    } else if units_equal_ascii(local_name, "type") {
        update_a_style_block_for_dynamic_change(main_thread, element);
    }
}

/// The insertion steps of a style element.
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, element: NodeRef) {
    update_a_style_block_for_dynamic_change(main_thread, element);
}

/// The removing steps of a style element.
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    update_a_style_block_for_dynamic_change(main_thread, element);
}

/// The moving steps of a style element.
pub(crate) fn moving_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
) {
    if let Some(sheet) = style_core(main_thread, element).associated_css_style_sheet.get() {
        scope_sheets::move_sheet(&sheet);
    }
}

/// The children changed steps of a style element.
pub(crate) fn children_changed_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    _kind: ChildrenChangeKind,
    _removed_child: Option<NodeRef>,
) {
    update_a_style_block_for_dynamic_change(main_thread, element);
}

/// The adopting steps of a style element.
pub(crate) fn adopting_steps(main_thread: &mut MainThread<'_>, element: NodeRef, _old_document: NodeRef) {
    let core = style_core(main_thread, element);
    if let Some(delayer) = core.document_load_event_delayer.take() {
        drop(delayer);
        core.document_load_event_delayer
            .set(Some(DocumentLoadEventDelayer::new(element.document())));
    }
}

/// The state of the associated CSS style sheet of `element`, a style element, or null.
pub fn associated_css_style_sheet(cx: impl OnMainThread, element: &NodeCell) -> *const c_void {
    existing_style_core(node(cx, element))
        .and_then(|core| core.associated_css_style_sheet.get())
        .map_or(core::ptr::null(), |sheet| sheet.companion())
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-style-disabled
pub fn disabled(cx: impl OnMainThread, element: &NodeCell) -> bool {
    // 1. If this does not have an associated CSS style sheet, return false.
    let Some(sheet) = existing_style_core(node(cx, element)).and_then(|core| core.associated_css_style_sheet.get())
    else {
        return false;
    };

    // 2. If this's associated CSS style sheet's disabled flag is set, return true.
    // 3. Return false.
    sheet.flag(NativeStyleSheetFlag::Disabled)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-style-disabled
pub fn set_disabled(cx: impl OnMainThread, element: &NodeCell, value: bool) {
    // 1. If this does not have an associated CSS style sheet, return.
    let Some(sheet) = existing_style_core(node(cx, element)).and_then(|core| core.associated_css_style_sheet.get())
    else {
        return;
    };

    // 2. If the given value is true, set this's associated CSS style sheet's disabled flag. Otherwise, unset this's
    //    associated CSS style sheet's disabled flag.
    sheet_input::set_disabled(cx, &sheet, value);
}

/// # Safety
///
/// The element must be a live style element, and the call made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_style_element_associated_css_style_sheet(element: &NodeCell) -> *const c_void {
    // SAFETY: Guaranteed by the caller.
    associated_css_style_sheet(unsafe { OnMainThreadByContract::new() }, element)
}

/// Runs the steps for the critical subresources of the associated CSS style sheet of `element`, a style element,
/// having finished loading, where `any_failed` says whether any failed.
///
/// # Safety
///
/// As for [`rust_html_style_element_associated_css_style_sheet`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_style_element_finished_loading_critical_subresources(
    element: &NodeCell,
    any_failed: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    let core = style_core(&mut main_thread, element);
    finished_loading_critical_subresources(element, core, any_failed);
}

/// Runs the steps of the element task that
/// web_html_style_element_queue_critical_subresources_task() queued for `element`.
///
/// # Safety
///
/// As for [`rust_html_style_element_associated_css_style_sheet`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_style_element_critical_subresources_task(
    element: &NodeCell,
    success: bool,
    style_sheet_update_generation: u64,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    critical_subresources_task(&mut main_thread, element, success, style_sheet_update_generation);
}

/// Whether `element`, an HTML style element, is implicitly potentially render-blocking.
/// https://html.spec.whatwg.org/multipage/semantics.html#the-style-element
///
/// # Safety
///
/// The element must be a live HTML style element, and the call made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_style_is_implicitly_potentially_render_blocking(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // A style element is implicitly potentially render-blocking if the element was created by its node document's
    // parser.
    style_core(&mut main_thread, element).parser_document() == Some(element.document())
}
