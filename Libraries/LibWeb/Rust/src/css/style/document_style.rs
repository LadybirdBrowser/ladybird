/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a document keeps for its style whether or not it has a style engine yet.

use super::engine_calls::with_engine;
use super::host_atoms;
use super::scope_sheets::{FfiScopeSheets, for_each_sheet};
use super::sheet_input::{MediaEnvironmentReaders, flush_deferred_style_change_event, host_of, with_media_environment};
use super::style_computer::{commit_transition_stabilization_epoch, record_first_pass_transition_baselines};
use super::tree::StyleNodeID;
use crate::animations::rendering_trace::note_rendering_trace_event;
use crate::css::custom_properties::CustomPropertyRegistry;
use crate::css::custom_property_registration::CustomPropertyRegistration;
use crate::css::style_sheet::style_sheet_matches_dark_color_scheme;
use crate::dom::document_shadow_roots::shadow_roots;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_directory::{node_from_unique_id, unique_id};
use crate::dom::node_ref::NodeRef;
use crate::fast_hash::{FastMap, FastSet};
use crate::render_state::BegunRead;
use crate::stage::MainThread;
use ak::Utf16FlyString;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::Arc;

unsafe extern "C" {
    /// Publishes the presentational hints of `element` to the style engine.
    fn web_css_publish_presentational_hints(element: &NodeCell);
    /// Holds back scripts, microtasks and animation events until the epoch ends.
    fn web_css_enter_style_stabilization_epoch(document: &NodeCell);
    fn web_css_leave_style_stabilization_epoch(document: &NodeCell);
    /// Repaints `document` where its dark colors are forced.
    fn web_css_note_matching_dark_color_scheme_query(document: &NodeCell);
}

/// Elements by their unique IDs, which do not keep them alive.
type WeakElementIds = RefCell<FastSet<i64>>;

pub(crate) struct DocumentStyle {
    /// https://drafts.css-houdini.org/css-properties-values-api/#dom-window-registeredpropertyset-slot
    pub(crate) registered_property_set: RefCell<FastMap<Utf16FlyString, CustomPropertyRegistration>>,
    pub(crate) registered_properties_from_css_property_rules:
        RefCell<FastMap<Utf16FlyString, CustomPropertyRegistration>>,
    pub(crate) custom_property_registration_generation: Cell<u64>,
    pub(crate) custom_property_registry: RefCell<Arc<CustomPropertyRegistry>>,
    pub(crate) custom_property_registry_is_current: Cell<bool>,
    pub(crate) custom_property_environments_need_republishing: Cell<bool>,

    /// https://html.spec.whatwg.org/multipage/semantics.html#meta-color-scheme
    supported_color_schemes: RefCell<Option<Vec<Utf16FlyString>>>,
    supported_color_schemes_are_only: Cell<bool>,
    script_matched_dark_color_scheme: Cell<bool>,
    dark_color_scheme_query_generation: Cell<u64>,
    style_sheets_match_dark_color_scheme: Cell<Option<bool>>,

    elements_with_dirty_style_attributes: WeakElementIds,
    elements_with_dirty_svg_presentation_attribute_style: WeakElementIds,
    /// The elements whose style attributes a style update left out, as nothing of the engine read them.
    elements_with_unreported_style_attributes: WeakElementIds,

    style_stabilization_epoch_depth: Cell<u64>,
    style_stabilization_pass_count: Cell<u64>,
    style_stabilization_has_style_reactions: Cell<bool>,
    animated_custom_property_changes_in_stabilization_epoch: RefCell<FastMap<u32, u64>>,
    animated_custom_property_moves_in_stabilization_epoch: Cell<u64>,
    size_container_moves_in_stabilization_epoch: RefCell<FastMap<StyleNodeID, u64>>,
}

impl Default for DocumentStyle {
    fn default() -> Self {
        Self {
            registered_property_set: RefCell::default(),
            registered_properties_from_css_property_rules: RefCell::default(),
            custom_property_registration_generation: Cell::default(),
            custom_property_registry: RefCell::new(Arc::new(CustomPropertyRegistry::empty())),
            custom_property_registry_is_current: Cell::default(),
            custom_property_environments_need_republishing: Cell::default(),
            supported_color_schemes: RefCell::default(),
            supported_color_schemes_are_only: Cell::default(),
            script_matched_dark_color_scheme: Cell::default(),
            dark_color_scheme_query_generation: Cell::default(),
            style_sheets_match_dark_color_scheme: Cell::default(),
            elements_with_dirty_style_attributes: RefCell::default(),
            elements_with_dirty_svg_presentation_attribute_style: RefCell::default(),
            elements_with_unreported_style_attributes: RefCell::default(),
            style_stabilization_epoch_depth: Cell::default(),
            style_stabilization_pass_count: Cell::default(),
            style_stabilization_has_style_reactions: Cell::default(),
            animated_custom_property_changes_in_stabilization_epoch: RefCell::default(),
            animated_custom_property_moves_in_stabilization_epoch: Cell::default(),
            size_container_moves_in_stabilization_epoch: RefCell::default(),
        }
    }
}

/// The field of a document's core that owns its DocumentStyle, allocated the first time it is needed.
#[repr(transparent)]
pub struct DocumentStyleField(Cell<*mut c_void>);

impl DocumentStyleField {
    pub(crate) const fn null() -> Self {
        Self(Cell::new(std::ptr::null_mut()))
    }

    pub(crate) fn get(&self) -> Option<&DocumentStyle> {
        // SAFETY: The field points at a state that only this module allocates, and that lives as long as the document
        //         whose core holds the field.
        unsafe { self.0.get().cast::<DocumentStyle>().as_ref() }
    }

    pub(crate) fn ensure(&self) -> &DocumentStyle {
        if self.0.get().is_null() {
            self.0.set(Box::into_raw(Box::<DocumentStyle>::default()).cast());
        }
        self.get().expect("the state was allocated")
    }

    /// Frees the state, as the document is destroyed.
    ///
    /// # Safety
    ///
    /// Nothing may read the state after this.
    pub(crate) unsafe fn release(&self) {
        let state = self.0.replace(std::ptr::null_mut());
        if !state.is_null() {
            // SAFETY: The state was allocated as a Box, and nothing reads it anymore.
            drop(unsafe { Box::from_raw(state.cast::<DocumentStyle>()) });
        }
    }
}

fn style_of(document: &NodeRef) -> &DocumentStyle {
    document.document_core().style().ensure()
}

// NB: The codes are those of PreferredColorScheme.
const DARK: u8 = 1;
const LIGHT: u8 = 2;

/// Sets the color schemes `document` supports, none where `has_schemes` is false, and answers whether they changed.
/// `schemes` holds the raw identities of their names.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_set_supported_color_schemes(
    document: EntryNode<'_>,
    has_schemes: bool,
    schemes: ak::Span<'_, usize>,
    only: bool,
) -> bool {
    let (_, document) = document.enter();
    let style = style_of(&document);
    let schemes = has_schemes.then(|| {
        schemes
            .as_slice()
            .iter()
            // SAFETY: The caller keeps the names alive for the call.
            .map(|scheme| unsafe { Utf16FlyString::from_raw_borrowed(*scheme) })
            .collect::<Vec<_>>()
    });
    if *style.supported_color_schemes.borrow() == schemes && style.supported_color_schemes_are_only.get() == only {
        return false;
    }
    *style.supported_color_schemes.borrow_mut() = schemes;
    style.supported_color_schemes_are_only.set(only);
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_has_supported_color_schemes(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    style_of(&document).supported_color_schemes.borrow().is_some()
}

/// Whether the color schemes `document` supports hold the one with the name whose raw identity is `scheme`.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_supports_color_scheme(document: EntryNode<'_>, scheme: usize) -> bool {
    let (_, document) = document.enter();
    style_of(&document)
        .supported_color_schemes
        .borrow()
        .iter()
        .flatten()
        .any(|supported| supported.raw_identity() == scheme)
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_supported_color_schemes_are_only(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    style_of(&document).supported_color_schemes_are_only.get()
}

/// Writes the PreferredColorScheme codes of the color schemes `document` supports, each once and in order, and answers
/// whether it has a list of them.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_supported_color_scheme_codes(
    document: EntryNode<'_>,
    codes: &mut [u8; 4],
    count: &mut u8,
) -> bool {
    let (_, document) = document.enter();
    let schemes = style_of(&document).supported_color_schemes.borrow();
    *count = 0;
    for scheme in schemes.iter().flatten() {
        let name = scheme.as_units();
        let code = if name.eq_ignore_ascii_case("light") {
            LIGHT
        } else if name.eq_ignore_ascii_case("dark") {
            DARK
        } else {
            continue;
        };
        if !codes[..usize::from(*count)].contains(&code) {
            codes[usize::from(*count)] = code;
            *count += 1;
        }
    }
    schemes.is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_has_matching_dark_color_scheme_query(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    let style = style_of(&document);
    if style.script_matched_dark_color_scheme.get() {
        return true;
    }
    let generation = document.document_core().style_sheet_set_generation();
    if style.dark_color_scheme_query_generation.get() == generation
        && let Some(matched) = style.style_sheets_match_dark_color_scheme.get()
    {
        return matched;
    }

    let mut matched = false;
    with_media_environment(document, MediaEnvironmentReaders::MediaRules, &mut |environment| {
        let mut check_sheets_of = |scope: NodeRef| {
            for_each_sheet(scope, FfiScopeSheets::Active, &mut |sheet| {
                matched = matched || style_sheet_matches_dark_color_scheme(sheet, environment.borrow());
            });
        };
        check_sheets_of(document);
        for shadow_root in shadow_roots(document) {
            if !shadow_root.is_user_agent_internal_shadow_root() && shadow_root.is_connected() {
                check_sheets_of(shadow_root);
            }
        }
    });
    style.dark_color_scheme_query_generation.set(generation);
    style.style_sheets_match_dark_color_scheme.set(Some(matched));
    matched
}

/// Forgets whether a style sheet of `document` matched a dark color scheme, and answers whether that was known.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_forget_matching_dark_color_scheme_query(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    style_of(&document)
        .style_sheets_match_dark_color_scheme
        .take()
        .is_some()
}

pub(super) fn note_matching_dark_color_scheme_query(document: NodeRef) {
    // A script can discard its MediaQueryList as soon as it has picked a theme.
    if !style_of(&document).script_matched_dark_color_scheme.replace(true) {
        // SAFETY: The document is live.
        unsafe { web_css_note_matching_dark_color_scheme_query(document.cell()) };
    }
}

fn insert_element(main_thread: &mut MainThread<'_>, elements: &WeakElementIds, element: NodeRef) {
    let id = unique_id(main_thread, element);
    insert_element_id(main_thread, elements, id);
}

fn insert_element_id(main_thread: &mut MainThread<'_>, elements: &WeakElementIds, id: i64) {
    let mut elements = elements.borrow_mut();
    if elements.len() == elements.capacity() {
        elements.retain(|id| node_from_unique_id(main_thread, *id).is_some());
    }
    elements.insert(id);
}

fn holds_live_element(main_thread: &mut MainThread<'_>, elements: &WeakElementIds) -> bool {
    elements
        .borrow()
        .iter()
        .any(|id| node_from_unique_id(main_thread, *id).is_some())
}

pub(crate) fn mark_style_attribute_dirty(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if element.is_connected() {
        let document = element.document();
        insert_element(
            main_thread,
            &style_of(&document).elements_with_dirty_style_attributes,
            element,
        );
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_mark_style_attribute_dirty(element: EntryNode<'_>) {
    let (mut main_thread, element) = element.enter();
    mark_style_attribute_dirty(&mut main_thread, element);
}

/// Notes that the presentation attributes of the SVG element `element` changed what they declare.
pub(crate) fn presentation_attribute_style_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let document = element.document();
    flush_deferred_style_change_event(document);
    if element.is_connected() {
        insert_element(
            main_thread,
            &style_of(&document).elements_with_dirty_svg_presentation_attribute_style,
            element,
        );
    }
}

/// Visits the live elements among `ids` that are still connected in `document`.
fn visit_connected_elements(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    ids: FastSet<i64>,
    visit: &mut dyn FnMut(&mut MainThread<'_>, NodeRef),
) {
    for id in ids {
        if let Some(element) = node_from_unique_id(main_thread, id)
            && element.is_connected()
            && element.document() == document
        {
            visit(main_thread, element);
        }
    }
}

fn style_attribute_is_known_unread(document: NodeRef) -> bool {
    let host = host_of(document);
    let style = ak::fly_string!("style");
    // SAFETY: The name is live for the call.
    let name = unsafe { host_atoms::intern_attribute_name(host, style.raw_identity(), 0) };
    host_atoms::attribute_is_known_unread(host, name)
}

fn flush_dirty_svg_presentation_attribute_styles(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let elements = style_of(&document)
        .elements_with_dirty_svg_presentation_attribute_style
        .take();
    visit_connected_elements(main_thread, document, elements, &mut |_, element| {
        flush_deferred_style_change_event(document);
        // SAFETY: The element is live.
        unsafe { web_css_publish_presentational_hints(element.cell()) };
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_synchronize_dirty_style_attributes(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    flush_dirty_svg_presentation_attribute_styles(&mut main_thread, document);
    // OPTIMIZATION: A style update synchronizes the style attribute of an element whose declarations script changed only
    //               for the selectors and attr()s of the style engine. Where none reads the attribute, it is
    //               synchronized as the DOM reads it, which tells the engine then, and the elements left out are
    //               synchronized at the first style update that something of the engine reads it at.
    let style = style_of(&document);
    if style.elements_with_dirty_style_attributes.borrow().is_empty()
        && style.elements_with_unreported_style_attributes.borrow().is_empty()
    {
        return;
    }
    let mut elements = style.elements_with_dirty_style_attributes.take();
    if style_attribute_is_known_unread(document) {
        for id in elements {
            insert_element_id(&mut main_thread, &style.elements_with_unreported_style_attributes, id);
        }
        return;
    }
    elements.extend(style.elements_with_unreported_style_attributes.take());
    visit_connected_elements(&mut main_thread, document, elements, &mut |main_thread, element| {
        hooks::synchronize_style_attribute(main_thread, element);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_has_dirty_style_attributes(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    let style = style_of(&document);
    holds_live_element(&mut main_thread, &style.elements_with_dirty_style_attributes)
        || holds_live_element(
            &mut main_thread,
            &style.elements_with_dirty_svg_presentation_attribute_style,
        )
}

/// Whether a style update would synchronize any dirty style or SVG presentation attributes.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_has_dirty_style_attributes_to_report(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    let style = style_of(&document);
    holds_live_element(
        &mut main_thread,
        &style.elements_with_dirty_svg_presentation_attribute_style,
    ) || (holds_live_element(&mut main_thread, &style.elements_with_dirty_style_attributes)
        && !style_attribute_is_known_unread(document))
}

/// Whether a style update would report the style attributes it left out while nothing read them.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_has_unreported_style_attributes_to_report(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    holds_live_element(
        &mut main_thread,
        &style_of(&document).elements_with_unreported_style_attributes,
    ) && !style_attribute_is_known_unread(document)
}

const ORDINARY_STABILIZATION_ROUND_LIMIT: u64 = 8;

pub(crate) fn is_in_style_stabilization_epoch(document: NodeRef) -> bool {
    document
        .document_core()
        .style()
        .get()
        .is_some_and(|style| style.style_stabilization_epoch_depth.get() > 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_is_in_style_stabilization_epoch(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    is_in_style_stabilization_epoch(document)
}

pub(crate) fn is_in_style_stabilization_feedback_epoch(document: NodeRef) -> bool {
    is_in_style_stabilization_epoch(document) && style_of(&document).style_stabilization_pass_count.get() > 1
}

pub(crate) fn style_stabilization_has_style_reactions(document: NodeRef) -> bool {
    is_in_style_stabilization_epoch(document) && style_of(&document).style_stabilization_has_style_reactions.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_note_style_stabilization_has_style_reactions(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    assert!(is_in_style_stabilization_epoch(document));
    style_of(&document).style_stabilization_has_style_reactions.set(true);
}

pub(super) fn begin_style_stabilization_epoch(document: NodeRef) {
    let style = style_of(&document);
    let depth = style.style_stabilization_epoch_depth.get();
    style.style_stabilization_epoch_depth.set(depth + 1);
    if depth != 0 {
        return;
    }

    // SAFETY: The document is live.
    unsafe { web_css_enter_style_stabilization_epoch(document.cell()) };
    style.style_stabilization_pass_count.set(0);
    style.style_stabilization_has_style_reactions.set(false);
    style
        .animated_custom_property_changes_in_stabilization_epoch
        .borrow_mut()
        .clear();
    style.animated_custom_property_moves_in_stabilization_epoch.set(0);
    style.size_container_moves_in_stabilization_epoch.borrow_mut().clear();
    note_rendering_trace_event("style stabilization epoch");
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_begin_style_stabilization_epoch(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    begin_style_stabilization_epoch(document);
}

pub(super) fn end_style_stabilization_epoch(document: NodeRef) {
    let style = style_of(&document);
    let depth = style.style_stabilization_epoch_depth.get();
    assert!(depth > 0);
    if depth == 1 {
        // Transition actions are committed while the epoch is still active so cancellation events join the provisional
        // event queue and are published by the same observation barrier below.
        commit_transition_stabilization_epoch(document, host_of(document));
    }
    style.style_stabilization_epoch_depth.set(depth - 1);
    if depth == 1 {
        // SAFETY: The document is live.
        unsafe { web_css_leave_style_stabilization_epoch(document.cell()) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_end_style_stabilization_epoch(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    end_style_stabilization_epoch(document);
}

/// The passes after the ordinary rounds within which an epoch settles.
// Size-query and style-reaction dependencies are acyclic, so a coherent pass settles at least one more connected
// element, or moves the animated custom properties of one that reads another of them, which an element does a limited
// number of times in an epoch. Include inner StyleEngine transactions in the same exact bound as layout feedback so
// neither feedback path can spin independently of the epoch.
fn exact_stabilization_round_limit(document: NodeRef, read: &BegunRead) -> u64 {
    let connected_elements = with_engine(read, host_of(document), |engine| engine.connected_element_count());
    u64::from(connected_elements)
        + style_of(&document)
            .animated_custom_property_moves_in_stabilization_epoch
            .get()
        + 1
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_record_style_stabilization_pass(document: EntryNode<'_>, read: &BegunRead) {
    let (_, document) = document.enter();
    assert!(is_in_style_stabilization_epoch(document));
    let style = style_of(&document);
    note_rendering_trace_event("provisional style pass");
    let pass_count = style.style_stabilization_pass_count.get() + 1;
    style.style_stabilization_pass_count.set(pass_count);
    if pass_count == 2 {
        note_rendering_trace_event("style stabilization feedback epoch");
        record_first_pass_transition_baselines(host_of(document));
    }

    if pass_count == ORDINARY_STABILIZATION_ROUND_LIMIT + 1 {
        note_rendering_trace_event("style stabilization round guard");
    }
    // The exact bound is never reached within the ordinary rounds, so they need not ask the engine for it.
    if pass_count <= ORDINARY_STABILIZATION_ROUND_LIMIT {
        return;
    }
    note_rendering_trace_event("exact stabilization pass");
    assert!(pass_count <= ORDINARY_STABILIZATION_ROUND_LIMIT + exact_stabilization_round_limit(document, read));
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_is_at_style_stabilization_bound(document: EntryNode<'_>, read: &BegunRead) -> bool {
    // NB: A style update runs at most this many passes.
    const PASSES_OF_A_STYLE_UPDATE: u64 = 9;
    let (_, document) = document.enter();
    style_of(&document).style_stabilization_pass_count.get() + PASSES_OF_A_STYLE_UPDATE
        >= ORDINARY_STABILIZATION_ROUND_LIMIT + exact_stabilization_round_limit(document, read)
}

/// How many times the animated custom properties of the element moved in this style stabilization epoch, counting this
/// one.
pub(super) fn note_animated_custom_properties_moved_in_stabilization_epoch(document: NodeRef, style_node: u32) -> u64 {
    let style = style_of(&document);
    let moves = &style.animated_custom_property_moves_in_stabilization_epoch;
    moves.set(moves.get() + 1);
    let mut changes = style
        .animated_custom_property_changes_in_stabilization_epoch
        .borrow_mut();
    let changes = changes.entry(style_node).or_default();
    *changes += 1;
    *changes
}

/// Whether the dependents of a size container whose box moved are computed again, as they are for its first few moves in
/// a style stabilization epoch.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_note_size_container_moved_in_stabilization_epoch(
    document: EntryNode<'_>,
    style_node: u32,
) -> bool {
    // Inline-size containment keeps a container's content out of its intrinsic inline size, but the content can still
    // move its inline size through its block size: a grid item with a preferred aspect ratio stretched in its row has
    // its column sized from the row again, and the row grows to fit the content. Content sized in container-relative
    // units then grows with the container, and the container with it, without ever settling. Such a container's
    // dependents keep the style they computed against its box from the moves before.
    const MOVES_OF_A_SIZE_CONTAINER_IN_AN_EPOCH: u64 = 8;

    let (_, document) = document.enter();
    let Some(style_node) = StyleNodeID::from_raw(style_node) else {
        return true;
    };
    if !is_in_style_stabilization_epoch(document) {
        return true;
    }
    let mut moves = style_of(&document)
        .size_container_moves_in_stabilization_epoch
        .borrow_mut();
    let moves = moves.entry(style_node).or_default();
    *moves += 1;
    if *moves == MOVES_OF_A_SIZE_CONTAINER_IN_AN_EPOCH + 1 {
        note_rendering_trace_event("size container move guard");
    }
    *moves <= MOVES_OF_A_SIZE_CONTAINER_IN_AN_EPOCH
}
