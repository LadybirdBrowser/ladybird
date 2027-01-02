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

use crate::bindings_hooks::{script_hooks, security_hooks};
use crate::dom::hooks::InlineType;
use core::cell::Cell;

use libgc_api::Trace;
use libsnapshot_rust::{SnapshotFlags, SnapshotInParts};
use std::rc::Rc;

use crate::css::media_list::MediaList;
use crate::css::style::scope_sheets;
use crate::css::style::scope_sheets::ScopeSheet;
use crate::css::style::sheet_imports;
use crate::css::style::sheet_input;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::css::style::sheet_parsing::parse_the_rules_of_a_style_sheet;
use crate::css::style_sheet::NativeStyleSheet;
use crate::css::style_sheet::NativeStyleSheetFlag;
use crate::css::style_sheet::StyleSheetSource;
use crate::dom::attributes::changed_attribute_value;
use crate::dom::bindings::OnMainThread;
use crate::dom::bindings::node;
use crate::dom::dispatch::ERROR;
use crate::dom::dispatch::LOAD;
use crate::dom::dispatch::fire_an_event;
use crate::dom::document::is_temporary_document_for_fragment_parsing;
use crate::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use crate::dom::element::as_element;
use crate::dom::element::block_rendering;
use crate::dom::element::is_render_blocking;
use crate::dom::element::unblock_rendering;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::page_snapshot::saved_node::SavedElement;
use crate::dom::page_snapshot::saved_style_element::SavedStyleSheet;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::queries::child_text_content;
use crate::dom::strings::BorrowedString;
use crate::dom::weak_node::WeakNode;
use crate::html::event_loop::task::TaskSource;
use crate::html::event_loop::task::queue_an_element_task;
use crate::html::link::HeldSheet;
use crate::html::link::is_potentially_render_blocking;
use crate::html::presentational_hints::attribute;
use crate::html::script;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;
use crate::svg::use_element::ensure_svg_style_state;
use crate::svg::use_element::svg_style_state;

/// The state of a style element.
#[derive(Default, SnapshotInParts)]
pub(crate) struct StyleCore {
    /// The STYLE_* flags of the element.
    #[snapshot(flags = StyleFlags)]
    flags: Cell<u8>,
    /// AD-HOC: The number of times the element's associated CSS style sheet was replaced or removed, which tells the
    ///         tasks queued for an earlier sheet to do nothing.
    #[snapshot(made_again = "tells the sheets of one element from each other")]
    style_sheet_update_generation: Cell<u64>,
    /// The document whose parser created the element.
    #[snapshot(made_again = "only matters until the parser is done")]
    parser_document: Cell<Option<WeakNode>>,
    /// https://www.w3.org/TR/cssom/#associated-css-style-sheet
    #[snapshot(in_part = SavedElement::style_sheet)]
    associated_css_style_sheet: HeldSheet<ScopeSheet>,
    /// What delays the load event of the element's node document while its style sheet blocks scripts.
    #[snapshot(made_again = "the document counts what delays its load event, and waits until nothing does")]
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

#[derive(SnapshotFlags)]
#[repr(u8)]
enum StyleFlags {
    #[snapshot(made_again = "only matters until the sheet has loaded")]
    WasCreatedByParser = STYLE_SHEET_WAS_CREATED_BY_PARSER,
    #[snapshot(made_again = "only matters until the sheet has loaded")]
    WasEnabledWhenCreatedByParser = STYLE_SHEET_WAS_ENABLED_WHEN_CREATED_BY_PARSER,
    #[snapshot(made_again = "as the element gets its sheet")]
    MediaMatchesEnvironment = STYLE_SHEET_MEDIA_MATCHES_ENVIRONMENT,
    #[snapshot(waits_for = "a style sheet that loads")]
    LoadIsPendingForScriptBlocking = STYLE_SHEET_LOAD_IS_PENDING_FOR_SCRIPT_BLOCKING,
    #[snapshot(waits_for = "a style sheet that loads")]
    IsBlockingScripts = STYLE_SHEET_IS_BLOCKING_SCRIPTS,
    #[snapshot(waits_for = "a style element that is parsed")]
    IsOnParserStackOfOpenElements = STYLE_IS_ON_PARSER_STACK_OF_OPEN_ELEMENTS,
}

// SAFETY: Visits the sheet the element holds. The other fields hold no cells, as the parser document is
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

/// Sets the document whose parser created `element`, a style element, which is now on the parser's stack of open
/// elements.
pub(crate) fn set_parser_document(main_thread: &mut MainThread<'_>, element: NodeRef, document: NodeRef) {
    let core = style_core(main_thread, element);
    core.parser_document.set(Some(WeakNode::new(document)));
    core.set(STYLE_IS_ON_PARSER_STACK_OF_OPEN_ELEMENTS, true);
}

/// Runs the steps for `element`, a style element, being popped off the stack of open elements of a parser.
pub(crate) fn did_pop_off_parser_stack_of_open_elements(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    style_core(main_thread, element).set(STYLE_IS_ON_PARSER_STACK_OF_OPEN_ELEMENTS, false);
    update_a_style_block(main_thread, element, UpdateSource::ParserPop);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateSource {
    Dynamic,
    ParserPop,
}

fn update_a_style_block_for_dynamic_change(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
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
fn update_a_style_block(main_thread: &mut MayRunScript<'_>, element: NodeRef, update_source: UpdateSource) {
    // OPTIMIZATION: Skip parsing CSS if we're in the middle of parsing a HTML fragment.
    //               The style block will be parsed upon insertion into a proper document.
    if is_temporary_document_for_fragment_parsing(element.document()) {
        return;
    }
    flush_deferred_style_change_event(main_thread, element.document());

    // 1. Let element be the style element.
    let core = style_core(main_thread, element);

    // 2. If element has an associated CSS style sheet, remove the CSS style sheet in question.
    let replaced_sheet = core.associated_css_style_sheet.take();
    let replaced_sheet_scope = replaced_sheet
        .as_deref()
        .and_then(|sheet| scope_sheets::style_element_remove_sheet(main_thread, sheet));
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
        unblock_rendering(main_thread, element);
    }
}

/// The steps of updating the style block of `element`, which is not connected.
/// https://html.spec.whatwg.org/multipage/semantics.html#update-a-style-block
fn remove_the_style_block(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if is_temporary_document_for_fragment_parsing(element.document()) {
        return;
    }

    // 1. Let element be the style element.
    let core = style_core(main_thread, element);

    // 2. If element has an associated CSS style sheet, remove the CSS style sheet in question.
    let removed_sheet = core.associated_css_style_sheet.take();
    let scope = removed_sheet
        .as_deref()
        .and_then(|sheet| scope_sheets::style_element_remove_sheet(main_thread, sheet));
    // NB: See update_a_style_block().
    core.style_sheet_update_generation
        .set(core.style_sheet_update_generation.get() + 1);
    remove_from_script_blocking_style_sheet_set_if_needed(element, core);
    core.clear_associated_css_style_sheet_parser_blocking_state();

    // 3. If element is not connected, then return.
    if let Some((sheet, scope)) = removed_sheet.as_deref().zip(scope) {
        sheet_input::record_stylesheet_detached(main_thread, sheet, scope);
    }
    if is_render_blocking(element) {
        unblock_rendering(main_thread, element);
    }
}

/// Runs steps 3 to 8 of updating the style block of `element`, after removing `replaced_sheet_and_scope`, its sheet
/// and the scope that has yet to record its detachment, where it had one, and answers whether `element` now blocks
/// rendering.
fn create_the_associated_css_style_sheet(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    core: &StyleCore,
    update_source: UpdateSource,
    replaced_sheet_and_scope: Option<(&NativeStyleSheet, NodeRef)>,
) -> bool {
    let record_deferred_detachment = |main_thread: &mut MainThread<'_>| {
        if let Some((replaced_sheet, scope)) = replaced_sheet_and_scope {
            sheet_input::record_stylesheet_detached(main_thread, replaced_sheet, scope);
        }
    };
    remove_from_script_blocking_style_sheet_set_if_needed(element, core);
    core.clear_associated_css_style_sheet_parser_blocking_state();

    // 3. If element is not connected, then return.
    if !element.is_connected() {
        record_deferred_detachment(main_thread);
        return false;
    }

    // 4. If element's type attribute is present and its value is neither the empty string nor an ASCII
    //    case-insensitive match for "text/css", then return.
    if attribute(as_element(main_thread, element), ak::fly_string_raw!("type"))
        .is_some_and(|value| !value.is_empty() && !value.units().eq_ignore_ascii_case("text/css"))
    {
        record_deferred_detachment(main_thread);
        return false;
    }

    // 5. If the Should element's inline behavior be blocked by Content Security Policy? algorithm returns "Blocked"
    //    when executed upon element, "style", and element's child text content, then return. [CSP]
    // INTEROP: The policies of a page do not govern a style block that script of a wrapper world other than the main
    //          one updates, as they do not in other browsers: such script has its own policy. Once script of the main
    //          world changes the element, the block is checked again.
    let child_text = child_text_content(main_thread, element);
    if !(script_hooks(main_thread).running_script_is_of_other_world)()
        && (security_hooks(main_thread).inline_behavior_is_blocked)(element.cell(), InlineType::Style, &child_text)
    {
        record_deferred_detachment(main_thread);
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
    let replaced_sheet = replaced_sheet_and_scope.map(|(replaced_sheet, _)| replaced_sheet);
    let sheet_ref = create_a_css_style_sheet(main_thread, element, core, &child_text, replaced_sheet);
    if update_source == UpdateSource::ParserPop {
        let enabled = !sheet_ref.flag(NativeStyleSheetFlag::Disabled);
        core.set(STYLE_SHEET_WAS_CREATED_BY_PARSER, true);
        core.set(STYLE_SHEET_WAS_ENABLED_WHEN_CREATED_BY_PARSER, enabled);
        core.set(
            STYLE_SHEET_LOAD_IS_PENDING_FOR_SCRIPT_BLOCKING,
            enabled
                && core.has(STYLE_SHEET_MEDIA_MATCHES_ENVIRONMENT)
                && sheet_imports::loading_state(&sheet_ref) == sheet_imports::LoadingState::Loading,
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
    if core.has(STYLE_SHEET_MEDIA_MATCHES_ENVIRONMENT) && is_potentially_render_blocking(main_thread, element) {
        block_rendering(element);
        keep_render_blocking = true;
    }

    // AD-HOC: Check if we have already loaded the sheet's resources.
    let loading_state = sheet_imports::loading_state(&sheet_ref);
    if loading_state.is_over() {
        finished_loading_critical_subresources(
            main_thread,
            element,
            loading_state == sheet_imports::LoadingState::Error,
        );
    }
    keep_render_blocking
}

/// Gives `element` a CSS style sheet with the rules of `text`, in place of `replaced_sheet`.
fn create_a_css_style_sheet(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    core: &StyleCore,
    text: &ak::Utf16String,
    replaced_sheet: Option<&NativeStyleSheet>,
) -> Rc<NativeStyleSheet> {
    let document = Some(element.document());
    let rules = parse_the_rules_of_a_style_sheet(document, text.as_units().into(), false);
    let sheet = ScopeSheet::create(document, rules, MediaList::default(), StyleSheetSource::default());
    let sheet_ref = sheet.retained();
    core.associated_css_style_sheet.set(Some(sheet));
    scope_sheets::style_element_add_sheet(main_thread, element, &sheet_ref, replaced_sheet);
    evaluate_associated_style_sheet_media_queries(main_thread, element, core);
    sheet_ref
}

/// Gives `element`, which is in the document of a loaded page, the style sheet that it had, whose critical subresources
/// have been waited for.
pub(crate) fn restore_associated_css_style_sheet(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    saved: &SavedStyleSheet,
) {
    let core = style_core(main_thread, element);
    let text = child_text_content(main_thread, element);
    let sheet = create_a_css_style_sheet(main_thread, element, core, &text, None);
    sheet.set_title(saved.title.clone());
    sheet_input::change_disabled_flag(main_thread, &sheet, saved.is_disabled);
}

// https://html.spec.whatwg.org/multipage/semantics.html#the-style-element:critical-subresources
pub(crate) fn finished_loading_critical_subresources(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    any_failed: bool,
) {
    let core = style_core(main_thread, element);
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
    queue_an_element_task(
        main_thread,
        element,
        TaskSource::Networking,
        move |main_thread, element| {
            critical_subresources_task(main_thread, element, success, style_sheet_update_generation);
        },
    );
    core.stop_delaying_document_load_event();
}

/// The steps of the element task that finished_loading_critical_subresources() queues.
fn critical_subresources_task(
    main_thread: &mut MayRunScript<'_>,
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
    unblock_rendering(main_thread, element);
    core.set(STYLE_SHEET_LOAD_IS_PENDING_FOR_SCRIPT_BLOCKING, false);
}

fn associated_style_sheet_media_attribute_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    core: &StyleCore,
) {
    evaluate_associated_style_sheet_media_queries(main_thread, element, core);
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

fn evaluate_associated_style_sheet_media_queries(main_thread: &mut MainThread<'_>, element: NodeRef, core: &StyleCore) {
    let Some(sheet) = core.associated_css_style_sheet.get() else {
        core.set(STYLE_SHEET_MEDIA_MATCHES_ENVIRONMENT, false);
        return;
    };
    sheet_input::evaluate_media_queries(main_thread, &sheet, element.document());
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
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let local_name = name.local_name().raw_identity();
    if local_name == ak::fly_string_raw!("media") {
        let core = style_core(main_thread, element);
        let Some(sheet) = core.associated_css_style_sheet.get() else {
            return;
        };
        flush_deferred_style_change_event(main_thread, element.document());
        let media = sheet.media();
        if changed_attribute_value(main_thread, element, name, |value| media.set_media_text(value.units())).is_none() {
            media.set_media_text(ak::Utf16StringUnits::Ascii(&[]));
        }
        sheet_input::take_in_changed_media(main_thread, &sheet, false);
        associated_style_sheet_media_attribute_changed(main_thread, element, core);
    } else if local_name == ak::fly_string_raw!("type") {
        update_a_style_block_for_dynamic_change(main_thread, element);
    }
}

/// The insertion steps of a style element.
pub(crate) fn insertion_steps(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    update_a_style_block_for_dynamic_change(main_thread, element);
}

/// The removing steps of a style element.
pub(crate) fn removing_steps(
    tree: &mut TreeChange<'_, '_>,
    element: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    // NB: The element is not connected, which is where updating its style block returns before it runs any script.
    if !style_core(tree, element).has(STYLE_IS_ON_PARSER_STACK_OF_OPEN_ELEMENTS) {
        remove_the_style_block(tree, element);
    }
}

/// The moving steps of a style element.
pub(crate) fn moving_steps(
    tree: &mut TreeChange<'_, '_>,
    element: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
) {
    if let Some(sheet) = style_core(tree, element).associated_css_style_sheet.get() {
        scope_sheets::move_sheet(tree, &sheet);
    }
}

/// The children changed steps of a style element.
pub(crate) fn children_changed_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    _kind: ChildrenChangeKind,
    _removed_child: Option<NodeRef>,
    _: Option<NodeRef>,
) {
    update_a_style_block_for_dynamic_change(main_thread, element);
}

/// The adopting steps of a style element.
pub(crate) fn adopting_steps(tree: &mut TreeChange<'_, '_>, element: NodeRef, _old_document: NodeRef) {
    let core = style_core(tree, element);
    if let Some(delayer) = core.document_load_event_delayer.take() {
        drop(delayer);
        core.document_load_event_delayer
            .set(Some(DocumentLoadEventDelayer::new(element.document())));
    }
}

/// The associated CSS style sheet of `element`, a style element, if it has one.
pub(crate) fn associated_sheet(element: NodeRef) -> Option<Rc<NativeStyleSheet>> {
    existing_style_core(element).and_then(|core| core.associated_css_style_sheet.get())
}

/// Calls `callback` with the associated CSS style sheet of `element`, a style element.
/// https://www.w3.org/TR/cssom/#associated-css-style-sheet
pub fn with_associated_css_style_sheet<R>(
    cx: impl OnMainThread,
    element: &NodeCell,
    callback: impl FnOnce(&NativeStyleSheet) -> R,
) -> Option<R> {
    associated_sheet(node(cx, element)).map(|sheet| callback(&sheet))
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

/// https://html.spec.whatwg.org/multipage/semantics.html#the-style-element
pub(super) fn is_implicitly_potentially_render_blocking(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // A style element is implicitly potentially render-blocking if the element was created by its node document's
    // parser.
    style_core(main_thread, element).parser_document() == Some(element.document())
}
