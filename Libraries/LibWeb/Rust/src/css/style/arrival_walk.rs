/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The take-in of the subtrees waiting to arrive: every node in them takes its style node identity, every element
//! records its arrival, and a publication writes the features an element arrives with in the same row.

use crate::css::style::presentational_hints::{is_table_part, publish_presentational_hints};
use crate::dom::attributes::synchronize_attribute;
use crate::dom::cssom_view::host_of;
use crate::dom::element::as_element;
use crate::dom::element::inline_style_declarations;
use crate::fast_hash::{FastMap, FastSet};
use crate::html::body::has_link_color_hints;
use crate::html::navigable_container::container_of_node_navigable;
use crate::html::presentational_hints::{has_attribute, has_table_rules_hints};
use std::cell::{Cell, RefCell};
use std::collections::hash_map::Entry;

use super::arrivals;
use super::boundary::StyleChange;
use super::bridge::FfiElementArrival;
use super::document_style::without_script;
use super::dom_inputs::{self, ElementArrivals};
use super::element_facts;
use super::engine_calls::EngineWrite;
use super::host_atoms;
use super::identities::MintedElements;
use super::index::StyleAtomID;
use super::inputs::{NaturalSize, ReplacedContentInput};
use super::tree::{StyleNodeID, TextArrival, TreeScopeID};
use crate::css::css_pixels::CssPixels;
use crate::css::css_tokenizer::TokenizerInput;
use crate::css::declaration_block::prefetch;
use crate::css::element_states;
use crate::css::ffi_support::{FfiUtf16View, ascii_lowercase};
use crate::css::style::arrivals::{
    request_frame_for_first_non_replayable_input, request_frame_for_first_recorded_input,
};
use crate::dom::element;
use crate::dom::element_core::{
    ELEMENT_EXTRA_IN_TOP_LAYER, ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER, ELEMENT_INITIAL_STYLE_FEATURES_PENDING,
    ELEMENT_STYLE_DEPENDS_ON_SIZE_CONTAINER_QUERY, ELEMENT_STYLE_IS_SIZE_QUERY_CONTAINER, ElementCore,
};
use crate::dom::hooks::DIRECTIONALITY_RTL;
use crate::dom::inline_style::publish_inline_style;
use crate::dom::language;
use crate::dom::layout_invalidation::{
    LayoutTreeUpdateReason, dom_paint_facts, may_have_layout_box, record_dom_paint_facts, set_needs_layout_tree_update,
};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{
    CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, CPP_NODE_STYLE_ARRIVAL_PENDING,
    DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STYLE_NEEDS_UPDATE, DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE,
    DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STYLE_NEEDS_UPDATE, NodePointer, NodeType,
};
use crate::dom::node_directory;
use crate::dom::node_directory::unique_id_if_named;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::tree::shadow_including_inclusive_descendants;
use crate::dom::{slots, top_layer};
use crate::html::custom_states::for_each_matched_custom_state;
use crate::html::focus::publish_is_in_focused_text_control;
use crate::html::style_element::is_style_element_class;
use crate::html::text_control::is_text_control;
use crate::html::{
    details, directionality, frameset, html_element, html_image_element, input_shadow_tree, select, select_rendering,
    table,
};
use crate::layout::layout_changes::LayoutChange;
use crate::mathml;
use crate::render_state::{ArenaChange, BegunRead, DocumentHost};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::svg::{geometry, use_element};

const BESIDE_ROW_REPLACED_CONTENT: u8 = 1 << 0;
const BESIDE_ROW_PARTS: u8 = 1 << 1;
const BESIDE_ROW_INLINE_STYLE: u8 = 1 << 2;
const BESIDE_ROW_HINTS: u8 = 1 << 3;
/// The natural size of the captured image of a ::view-transition-old() or a ::view-transition-new().
const BESIDE_ROW_VIEW_TRANSITION_IMAGE: u8 = 1 << 4;

/// Whether `element` has hints to publish that come from beside its own presentational attributes.
fn has_presentational_hints_from_context(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let class = element.class_id();
    // A table cell can take hints from its table's border and cellpadding, and an image from its <picture>'s <source>,
    // without a presentational attribute of its own.
    if class.is_a(NodeClassId::SVGElement)
        || class == NodeClassId::HTMLTableCellElement
        || class == NodeClassId::HTMLImageElement
    {
        return true;
    }
    // The other parts of a table take hints from its rules attribute.
    if is_table_part(class) {
        return has_table_rules_hints(element.read(main_thread));
    }
    // A body takes its margins from its frame's marginwidth and marginheight.
    if class == NodeClassId::HTMLBodyElement
        && let Some(container) = container_of_node_navigable(element.document())
    {
        let container = as_element(main_thread, container);
        return has_attribute(container, ak::fly_string_raw!("marginwidth"))
            || has_attribute(container, ak::fly_string_raw!("marginheight"));
    }
    // A body's link, vlink and alink attributes are presentational hints on every link, by the link's :link, :visited
    // and :active state.
    has_link_color_hints(main_thread, element)
}

/// The elements whose initial features wait for the next submit, and those waiting to be prepared for their style
/// computation, of a document.
#[derive(Default)]
pub(crate) struct InitialFeatures {
    deferred: RefCell<Vec<StyleNodeID>>,
    /// The queue of those waiting to be prepared, in the order noted, with the slot of a canceled one cleared.
    awaiting_preparation: RefCell<Vec<Option<StyleNodeID>>>,
    awaiting_preparation_slots: RefCell<FastMap<StyleNodeID, usize>>,
    /// Preparation also holds changes to elements with installed styles. Reads of
    /// those styles must wait for them even if the host's selector state did not move.
    pub(super) pending_placeholder_styles: Cell<bool>,
    /// Whether the rows of a list box wait to be built again, which can move layout.
    pending_list_box_updates: Cell<bool>,
    /// The language tag last interned, its atom and the atom generation it was interned in.
    last_language: RefCell<(Vec<u16>, StyleAtomID, u64)>,
}

impl InitialFeatures {
    pub(crate) fn note_awaiting_preparation(&self, node: StyleNodeID) {
        let mut awaiting_preparation = self.awaiting_preparation.borrow_mut();
        if let Entry::Vacant(slot) = self.awaiting_preparation_slots.borrow_mut().entry(node) {
            slot.insert(awaiting_preparation.len());
            awaiting_preparation.push(Some(node));
        }
    }

    pub(crate) fn cancel(&self, node: StyleNodeID) {
        if let Some(slot) = self.awaiting_preparation_slots.borrow_mut().remove(&node) {
            self.awaiting_preparation.borrow_mut()[slot] = None;
        }
    }

    pub(crate) fn take_awaiting_preparation(&self) -> Vec<StyleNodeID> {
        self.awaiting_preparation_slots.borrow_mut().clear();
        std::mem::take(&mut *self.awaiting_preparation.borrow_mut())
            .into_iter()
            .flatten()
            .collect()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.deferred.borrow().is_empty() && self.awaiting_preparation_slots.borrow().is_empty()
    }
}

pub(super) fn style_node_of(node: Option<NodeRef>) -> u32 {
    node.and_then(NodeRef::style_node_id).map_or(0, StyleNodeID::raw)
}

/// The host of the engine `element` is recorded into, once it has taken its identity.
pub(crate) fn identified_host(element: &NodeRef) -> Option<&DocumentHost> {
    if !element.is_connected() || element.style_node_id().is_none() {
        return None;
    }
    element.document_core().style_engine_host()
}

fn mint_elements(host: &DocumentHost, count: usize) -> MintedElements {
    let nodes = super::engine_calls::mint_style_nodes(host, count);
    // The layout tree keys marks by identity alone. Clear the previous holders' marks
    // before any element or shadow root takes one of their identities.
    for node in &nodes.reused {
        crate::layout::tree_update_marks::render_state_clear_layout_tree_update_marks(host, *node);
    }
    nodes
}

fn set_element_style_node_id(main_thread: &mut MainThread<'_>, element: NodeRef, style_node: Option<StyleNodeID>) {
    let old_style_node = element.style_node_id();
    if old_style_node == style_node {
        return;
    }
    // An element gives its identity up as it leaves the document, before it can take another one.
    assert!(old_style_node.is_none() || style_node.is_none());
    if let Some(animations) = element.element_animations_pointer() {
        // SAFETY: The element is live, and nothing else holds a reference to its lists.
        unsafe { &mut *animations.as_ptr() }.forget_published_effect_descriptions();
    }
    // NB: A newly minted identity holds no style on the render side, whatever the element and its pseudo-elements
    //     still hold: the render side styles the element as it arrives, and swaps in what it computed.
    element.set_style_node_id(style_node);
    element::style_node_changed(main_thread, element, old_style_node);
}

/// Takes the identity off `element`, if it has one.
pub(super) fn clear_element_style_node_id(main_thread: &mut MainThread<'_>, element: NodeRef) {
    set_element_style_node_id(main_thread, element, None);
    // NB: The arena tells a node about its boxes through its identity, so it cannot name this one anymore.
    element.cpp_flags().set_box_presence(false, false);
}

/// Takes the identity off `text`, a text node.
pub(super) fn clear_text_style_node_id(text: NodeRef) {
    text.set_style_node_id(None);
    // NB: As for an element.
    text.cpp_flags().set_box_presence(false, false);
}

fn register(host: &DocumentHost, style_node: StyleNodeID, node: NodeRef) {
    host.engine_memo().style_nodes.register(style_node, node);
}

/// A shadow root's identity, minted on first use. The root gets no style, but it is the parent its children's relations
/// name, and a subtree and a scope at once. Its link to its host is made every time, as the two can be identified in
/// either order.
pub(crate) fn identity_of_shadow_root(host: &DocumentHost, shadow_root: NodeRef) -> u32 {
    let tree_scope = || host.engine_memo().style_nodes.tree_scope_of(shadow_root);
    if shadow_root.style_node_id().is_none() {
        let style_node = mint_elements(host, 1).only();
        shadow_root.set_style_node_id(Some(style_node));
        register(host, style_node, shadow_root);
        set_tree_scope_root(host, tree_scope(), style_node);
    }
    let root = shadow_root.style_node_id().expect("the shadow root has an identity");
    if slots::uses_document_style_sheets(shadow_root) {
        host.queue_change(ArenaChange::Style(StyleChange::SetTreeScopeUsesDocumentSheets {
            tree_scope: tree_scope(),
        }));
    }
    if let Some(shadow_host) = shadow_root.host()
        && let Some(shadow_host_node) = shadow_host.style_node_id()
    {
        // NB: A root that is not its host's shadow root is the root of the host's view transition tree.
        match shadow_host.shadow_root() == Some(shadow_root) {
            true => set_shadow_root(host, shadow_host_node, root),
            false => set_view_transition_root(host, shadow_host_node, Some(root)),
        }
    }
    root.raw()
}

fn set_view_transition_root(host: &DocumentHost, shadow_host: StyleNodeID, root: Option<StyleNodeID>) {
    host.engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .set_view_transition_root(shadow_host, root);
}

/// Records that `root`, the root of the view transition tree of a document element, which it has just been linked to,
/// is connected, as a shadow root that is attached is.
pub(crate) fn record_view_transition_tree_connected(root: NodeRef) {
    if !root.is_connected() {
        return;
    }
    let Some(host) = root.document_core().style_engine_host() else {
        return;
    };
    if let Some(shadow_host) = root.host() {
        arrivals::record_shadow_host_connected(host, shadow_host);
    }
    identity_of_shadow_root(host, root);
}

/// Records that the view transition tree of `shadow_host`, whose root has no children left, is about to be unlinked.
pub(crate) fn record_view_transition_tree_unlinking(shadow_host: NodeRef) {
    if let (Some(host), Some(shadow_host)) = (
        shadow_host.document_core().style_engine_host(),
        shadow_host.style_node_id(),
    ) {
        set_view_transition_root(host, shadow_host, None);
    }
}

fn set_shadow_root(host: &DocumentHost, shadow_host: StyleNodeID, shadow_root: StyleNodeID) {
    let Some(attached) = host
        .engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .set_shadow_root(shadow_host, shadow_root)
    else {
        return;
    };
    host.queue_change(ArenaChange::Engine(EngineWrite::ShadowRoot {
        host: shadow_host,
        attached,
    }));
}

fn set_tree_scope_root(host: &DocumentHost, tree_scope: TreeScopeID, root: StyleNodeID) {
    // NB: A shadow root is a node selectors reach and nothing publishes features for, so this is where it gets a row of
    //     its own.
    if tree_scope != TreeScopeID::DOCUMENT {
        host.engine_memo().projection.borrow_mut().ensure_facts(root);
    }
    host.queue_change(ArenaChange::Engine(EngineWrite::TreeScopeRoot { tree_scope, root }));
}

fn ensure_dom_order_parent_identity(host: &DocumentHost, parent: Option<NodeRef>) {
    if let Some(parent) = parent
        && parent.is_shadow_root()
        && parent.style_node_id().is_none()
    {
        identity_of_shadow_root(host, parent);
    }
}

pub(crate) fn identify_style_tree_parent_of(host: &DocumentHost, element: NodeRef) {
    if let Some(parent) = element.parent()
        && parent.is_shadow_root()
    {
        identity_of_shadow_root(host, parent);
    }
}

pub(super) fn assigned_slot_identity_of(element: NodeRef) -> u32 {
    style_node_of(element.assigned_slot())
}

/// The elements and shadow roots taking their identities, and the elements
/// and text nodes in tree order, which is the order their places in the DOM child sequence can be taken in.
struct Collected<'r, 'a, 'b, 'c> {
    arrivals: &'r mut RootedNodes<'a>,
    dom_order: &'r mut RootedNodes<'b>,
    /// The slottables that had an identity before this take-in, which a slot taking its identity now was published to
    /// as no slot at all.
    slottables_identified_earlier: &'r mut RootedNodes<'c>,
    element_count: usize,
}

impl Collected<'_, '_, '_, '_> {
    fn collect(
        &mut self,
        main_thread: &mut MainThread<'_>,
        style_nodes: &super::style_nodes::StyleNodes,
        node: NodeRef,
    ) {
        arrivals::set(node, CPP_NODE_STYLE_ARRIVAL_PENDING, false);
        arrivals::set(node, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, false);
        if node.style_node_id().is_some() {
            return;
        }
        if node.is_element() {
            self.arrivals.push(node);
            self.dom_order.push(node);
            self.element_count += 1;
            if node.class_id().is_a(NodeClassId::HTMLSlotElement) {
                slots::assign_slottables_of_slot_if_needed(main_thread, node);
                for index in 0..slots::assigned_node_count(node) {
                    let assigned = slots::assigned_node(node, index);
                    if assigned.is_element() && assigned.style_node_id().is_some() {
                        self.slottables_identified_earlier.push(assigned);
                    }
                }
            }
        } else if node.is_shadow_root() {
            style_nodes.tree_scope_of(node);
            self.arrivals.push(node);
        } else if node.class_id().is_a(NodeClassId::Text) {
            self.dom_order.push(node);
        }
    }
}

/// How many nodes ahead a loop over a big list of nodes asks for their memory.
const NODES_AHEAD: usize = 8;

fn prefetch_node(node: NodeRef) {
    let bytes = core::ptr::from_ref(node.cell()).cast::<u8>();
    for offset in (0..size_of::<crate::dom::prefix::ElementPrefix>()).step_by(64) {
        prefetch(bytes.wrapping_add(offset));
    }
}

/// OPTIMIZATION: Most of an element's publication is first reading memory no one touched since the element was parsed.
///               Asking for it ahead turns waiting for one element at a time into overlapping waits.
fn prefetch_publication_ahead(index: usize, count: usize, node_at: impl Fn(usize) -> Option<NodeRef>) {
    if index + 2 * NODES_AHEAD < count
        && let Some(ahead) = node_at(index + 2 * NODES_AHEAD)
    {
        prefetch_node(ahead);
    }
    if index + NODES_AHEAD < count
        && let Some(ahead) = node_at(index + NODES_AHEAD)
        && let Some(core) = ahead.element_core()
    {
        prefetch(core.attributes().as_ptr());
    }
}

/// Publishes what the boxes of `nodes`, which arrived in `document`, paint that the DOM decides.
fn publish_painting_facts_of_arrivals(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
    nodes: &[NodeRef],
) {
    let focused_text_control = document.document_core().focused_area().filter(is_text_control);
    for (index, &node) in nodes.iter().enumerate() {
        if let Some(&ahead) = nodes.get(index + NODES_AHEAD) {
            prefetch_node(ahead);
        }
        // A node arriving with a fresh identity has no paint facts yet and no box to mark. Publish
        // only non-default facts for the layout tree builder to pick up when it creates a box.
        let facts = dom_paint_facts(main_thread, node);
        if facts != 0
            && let Some(style_node) = node.style_node_id()
        {
            record_dom_paint_facts(host, style_node, facts);
        }
        // The node may also be in the shadow tree of the focused text control.
        if focused_text_control.is_some_and(|control| node.root().host() == Some(control)) {
            publish_is_in_focused_text_control(main_thread, node, true);
        }
    }
}

/// Marks `roots`, which arrived, for the layout tree build. The insertion that connected them had no identity to mark
/// them under yet.
fn mark_arrived_roots_for_layout(main_thread: &mut MainThread<'_>, roots: &[NodeRef]) {
    for &root in roots {
        if root
            .parent()
            .is_some_and(|parent| is_style_element_class(parent.class_id()) && !may_have_layout_box(parent))
        {
            continue;
        }
        set_needs_layout_tree_update(main_thread, root, LayoutTreeUpdateReason::NodeInsertBefore);
    }
}

/// The facts an element takes from its parent where it has none of its own.
#[derive(Clone, Copy)]
struct Inherited {
    directionality: u8,
    language_atom: StyleAtomID,
}

const ROWS_PER_BLOCK: usize = 256;

/// One run of elements publishing their initial features. Nothing but the run changes the DOM or what the engine reads
/// while it lives. Write each row as its facts become available. Publish the extra inputs after each block.
struct ElementPublication<'r, 'a, 'b, 'c> {
    host: &'r DocumentHost,
    document: NodeRef,
    /// NB: The document holds the hovered node for as long as the publication lives, as nothing moves the hover.
    hovered_element: Option<NodeRef>,
    focused_elements: smallvec::SmallVec<[NodePointer; 2]>,
    ltr_atom: StyleAtomID,
    rtl_atom: StyleAtomID,
    engine_reads_style_attribute: bool,
    ancestors: &'r mut RootedNodes<'a>,
    inherited: Vec<Inherited>,
    asked_their_language: &'r mut RootedNodes<'b>,
    arrivals: ElementArrivals<'r>,
    rows_in_block: usize,
    /// Rows with something more to publish once the block is written, in arrival order.
    beside_row: Vec<u8>,
    custom_states: Vec<u32>,
    elements: &'r mut RootedNodes<'c>,
}

/// The atom of the constant fly string whose raw word is `name`.
fn intern_constant(host: &DocumentHost, name: usize) -> StyleAtomID {
    // SAFETY: A constant fly string is always live.
    unsafe { host_atoms::intern(host, name) }
}

/// OPTIMIZATION: Elements arrive in tree order, and most of them have the language of the one before, which the engine
///               was given the tag of already, unless the atom was reclaimed since.
pub(super) fn intern_language_atom(host: &DocumentHost, text: FfiUtf16View<'_>) -> StyleAtomID {
    let generation = host_atoms::atom_generation(host);
    let memo = &host.engine_memo().initial_features;
    {
        let last = memo.last_language.borrow();
        let same_text = match text.units() {
            Some(TokenizerInput::Latin1(units)) => {
                units.len() == last.0.len() && units.iter().zip(&last.0).all(|(&unit, &last)| u16::from(unit) == last)
            }
            Some(TokenizerInput::Utf16(units)) => units == last.0.as_slice(),
            None => last.0.is_empty(),
        };
        if last.1.0 != 0 && last.2 == generation && same_text {
            return last.1;
        }
    }
    let units = text.to_utf16().unwrap_or_default();
    let lowercase: Vec<u16> = units.iter().copied().map(ascii_lowercase).collect();
    let name = ak::Utf16FlyString::from_utf16(&lowercase);
    // SAFETY: The name is live for the call.
    let atom = unsafe { host_atoms::intern(host, name.raw_identity()) };
    host_atoms::set_element_language(host, 0, atom.0, text);
    *memo.last_language.borrow_mut() = (units, atom, generation);
    atom
}

impl<'r, 'a, 'b, 'c> ElementPublication<'r, 'a, 'b, 'c> {
    fn new(
        host: &'r DocumentHost,
        document: NodeRef,
        ancestors: &'r mut RootedNodes<'a>,
        asked_their_language: &'r mut RootedNodes<'b>,
        elements: &'r mut RootedNodes<'c>,
    ) -> Self {
        let style = ak::fly_string!("style");
        // SAFETY: The name is live for the call.
        let style_name = unsafe { host_atoms::intern_attribute_name(host, style.raw_identity(), 0) };
        Self {
            host,
            document,
            hovered_element: None,
            focused_elements: smallvec::SmallVec::new(),
            ltr_atom: intern_constant(host, ak::fly_string_raw!("ltr")),
            rtl_atom: intern_constant(host, ak::fly_string_raw!("rtl")),
            engine_reads_style_attribute: !host_atoms::attribute_is_known_unread(host, style_name),
            ancestors,
            inherited: Vec::new(),
            asked_their_language,
            arrivals: ElementArrivals::new(host, document.document_core().in_quirks_mode()),
            rows_in_block: 0,
            beside_row: Vec::new(),
            custom_states: Vec::new(),
            elements,
        }
    }

    /// Finds the focused elements, marks the focus-within chain and finds the hover.
    fn begin(&mut self) {
        // The elements `:focus-within` holds on are marked one walk up from the focused area, which nothing moves while
        // the publication lives, and an element asks its mark rather than walking the chain.
        element_states::set_marks_on_focus_within_chain(self.document, true);
        // :focus reaches the shadow hosts of the focused area, even where
        // :focus-within stops at an element in the top layer.
        self.focused_elements =
            element_states::elements_that_have_the_focus(crate::html::focus::focused_area(self.document))
                .map(NodeRef::pointer)
                .collect();
        self.hovered_element = self.document.document_core().hovered_element();
    }

    /// The entry of the element's parent on the stack of the elements just published, which a parent that is not on
    /// it is pushed for. Elements come mostly in tree order, so most parents were just published.
    fn pop_to_parent(&mut self, parent: Option<NodeRef>) -> bool {
        while !self.inherited.is_empty() && Some(self.ancestors.last()) != parent {
            self.inherited.pop();
            self.ancestors.truncate(self.inherited.len());
        }
        parent.is_some() && self.inherited.is_empty()
    }

    fn published(&mut self, element: NodeRef, inherited: Inherited) {
        self.ancestors.push(element);
        self.inherited.push(inherited);
    }

    /// NB: A tag read now may not be final, as an XML parser sets attributes after insertion, so none is left cached.
    fn drop_languages_read(&self, main_thread: &mut MainThread<'_>) {
        for &element in self.asked_their_language.as_slice() {
            language::invalidate_inclusive_ancestors(main_thread, element);
        }
    }

    fn language_atom(&self, main_thread: &MainThread<'_>, element: NodeRef) -> StyleAtomID {
        language::language(main_thread, element).map_or(StyleAtomID(0), |language| {
            intern_language_atom(self.host, FfiUtf16View::from_units(language.units()))
        })
    }

    fn directionality_atom(&self, directionality: u8) -> StyleAtomID {
        if directionality == DIRECTIONALITY_RTL {
            self.rtl_atom
        } else {
            self.ltr_atom
        }
    }

    /// Publishes every selector-visible fact intrinsic to one element, as one row the engine writes in one go, reading
    /// the element's name, ID, classes and attributes, and whether a text child keeps it from being `:empty`, itself.
    fn publish_selector_features(
        &mut self,
        main_thread: &mut MainThread<'_>,
        element: NodeRef,
        arriving: Option<(u64, u32)>,
    ) {
        let node = element.style_node_id().expect("a published element has an identity");

        let core = element.element_core().expect("the node is an element");
        let has_own_language = core.may_have_lang_attribute()
            && core
                .attributes()
                .iter()
                .any(|attribute| attribute.name().local_name().raw_identity() == ak::fly_string_raw!("lang"));
        let parent_or_host = element.parent_or_shadow_host().filter(|parent| parent.is_element());
        let asks_parent = self.pop_to_parent(parent_or_host);

        // OPTIMIZATION: A style attribute whose declarations script changed is written only where something of the
        //               engine reads the attribute, so that the engine reads it as it is. Where nothing does, the
        //               engine leaves the attribute out of the row, and the document writes it for the first style
        //               update that something reads it at (see document_style::synchronize_dirty_style_attributes()).
        synchronize_attribute(main_thread, element, || self.engine_reads_style_attribute);
        let focused = self.focused_elements.contains(&element.pointer());
        let states = element_states::arrival_states(main_thread, element, self.host, focused);
        self.custom_states.clear();
        for_each_matched_custom_state(element, |state| {
            // SAFETY: The state is live for the call.
            self.custom_states
                .push(unsafe { host_atoms::intern(self.host, state.raw_identity()) }.0);
        });

        // NB: The tag is computed afresh. One cached where the element used to be says nothing about where it arrives, as
        //     a subtree that moves while detached is never reached by the walk a `lang` change runs.
        let parent_language_atom = asks_parent.then(|| {
            let parent = parent_or_host.expect("a parent to ask");
            language::invalidate(main_thread, parent);
            self.language_atom(main_thread, parent)
        });
        let own_language_atom = (parent_or_host.is_none() || has_own_language).then(|| {
            language::invalidate(main_thread, element);
            self.language_atom(main_thread, element)
        });
        if let Some(language_atom) = parent_language_atom {
            let parent = parent_or_host.expect("a parent to ask");
            self.asked_their_language.push(parent);
            let directionality = directionality::directionality(main_thread, parent);
            self.published(
                parent,
                Inherited {
                    directionality,
                    language_atom,
                },
            );
        }
        let inherited = parent_or_host.map(|_| *self.inherited.last().expect("the parent's entry"));
        let language_atom = match inherited {
            Some(inherited) if !has_own_language => inherited.language_atom,
            _ => {
                self.asked_their_language.push(element);
                own_language_atom.unwrap_or_default()
            }
        };
        let directionality = match inherited {
            Some(inherited) => directionality::directionality_unless_from_parent(main_thread, element)
                .unwrap_or(inherited.directionality),
            None => directionality::directionality(main_thread, element),
        };
        self.published(
            element,
            Inherited {
                directionality,
                language_atom,
            },
        );

        let heading_level = if element_facts::is_heading(element) {
            html_element::computed_heading_level(main_thread, element).min(255) as u8
        } else {
            0
        };
        let associated_pseudo_kind_plus_one = element_facts::associated_pseudo_kind_plus_one(element);
        let is_view_transition_image = associated_pseudo_kind_plus_one
            .checked_sub(1)
            .is_some_and(super::publication::pseudo_kind::is_view_transition_image);
        let box_kind = element_facts::box_kind_for_layout(main_thread, element);
        let adjustment_facts =
            element_facts::open_style_adjustment_facts(main_thread, element, associated_pseudo_kind_plus_one);
        let construction_facts = element_facts::open_construction_facts(main_thread, element);

        let mut beside_row = 0;
        if has_presentational_hints_from_context(main_thread, element)
            || crate::dom::element_steps::has_presentational_hint_attribute(main_thread, element)
        {
            beside_row |= BESIDE_ROW_HINTS;
        }
        if element_facts::needs_replaced_content_input(element, box_kind) {
            beside_row |= BESIDE_ROW_REPLACED_CONTENT;
        }
        if is_view_transition_image {
            beside_row |= BESIDE_ROW_VIEW_TRANSITION_IMAGE;
        }
        if !super::element_parts::with_part_names(element, <[ak::Utf16FlyString]>::is_empty) {
            beside_row |= BESIDE_ROW_PARTS;
        }
        if inline_style_declarations(main_thread, element).is_some_and(|declarations| !declarations.is_empty()) {
            beside_row |= BESIDE_ROW_INLINE_STYLE;
        }

        if self.rows_in_block == 0 {
            request_frame_for_first_non_replayable_input(self.host, self.document);
        }
        self.arrivals.publish(
            element
                .read(main_thread)
                .as_element()
                .expect("an arriving element is an element"),
            node,
            FfiElementArrival {
                states,
                node: node.raw(),
                language_atom: language_atom.0,
                directionality_atom: self.directionality_atom(directionality).0,
                custom_state_count: self.custom_states.len() as u32,
                heading_level,
                is_slot: element.class_id().is_a(NodeClassId::HTMLSlotElement),
                associated_pseudo_kind_plus_one,
                box_kind,
                adjustment_facts,
                construction_facts,
            },
            &self.custom_states,
            arriving,
        );
        self.rows_in_block += 1;
        if beside_row != 0 || Some(element) == self.hovered_element {
            self.beside_row.push(beside_row);
            self.elements.push(element);
        }
    }

    /// Publish the unique IDs and anything that accompanies the rows in this block.
    fn finish_block(&mut self, main_thread: &mut MainThread<'_>) {
        self.arrivals.finish_block();
        self.rows_in_block = 0;
        for (&element, &beside_row) in self.elements.as_slice().iter().zip(&self.beside_row) {
            // The hover follows the element the events hover to where it arrives, the place a move took it to.
            if Some(element) == self.hovered_element {
                record_hover(self.host, self.document, element.style_node_id());
            }
            if beside_row & BESIDE_ROW_PARTS != 0 {
                super::element_parts::record_element_parts_changed(main_thread, element);
            }
            if beside_row & BESIDE_ROW_INLINE_STYLE != 0 {
                publish_inline_style(main_thread, element);
            }
            if beside_row & BESIDE_ROW_HINTS != 0 {
                publish_presentational_hints(main_thread, element);
            }
            if beside_row & BESIDE_ROW_VIEW_TRANSITION_IMAGE != 0 {
                let natural_size = crate::dom::view_transition_tree::view_transition_image_natural_size(element);
                set_view_transition_image_natural_size(self.host, element, natural_size);
            }
            if beside_row & BESIDE_ROW_REPLACED_CONTENT != 0 {
                super::replaced_content::record_replaced_content_input(main_thread, element);
            }
        }
        self.beside_row.clear();
        self.elements.truncate(0);
    }

    fn publish_arrival(&mut self, main_thread: &mut MainThread<'_>, element: NodeRef, arriving: Option<(u64, u32)>) {
        self.publish_selector_features(main_thread, element, arriving);
        if self.rows_in_block >= ROWS_PER_BLOCK {
            self.finish_block(main_thread);
        }
    }
}

pub(crate) fn record_hover(host: &DocumentHost, document: NodeRef, target: Option<StyleNodeID>) {
    if !super::hover_lane::request_hover(host, target) {
        return;
    }
    request_frame_for_first_recorded_input(host, document);
}

/// Script may change the control's value several times before anything needs to
/// display it. Keep the host in the existing preparation queue once, and let the
/// next style update read the final value.
pub(crate) fn defer_placeholder_style(input: NodeRef) -> bool {
    let Some(host) = identified_host(&input) else {
        return false;
    };
    let memo = host.engine_memo();
    if !memo.initial_features.pending_placeholder_styles.get() {
        request_frame_for_first_recorded_input(host, input.document());
        memo.initial_features.pending_placeholder_styles.set(true);
    }
    memo.initial_features
        .note_awaiting_preparation(input.style_node_id().expect("the element has an identity"));
    true
}

pub(crate) fn defer_list_box_update(main_thread: &MainThread<'_>, element: NodeRef) {
    if let Some(host) = identified_host(&element) {
        let memo = host.engine_memo();
        request_frame_for_first_non_replayable_input(host, element.document());
        memo.initial_features.pending_list_box_updates.set(true);
        note_element_awaiting_preparation(main_thread, host, element);
    }
}

fn needs_preparation_for_style_computation(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let class = element.class_id();
    if class.is_a(NodeClassId::HTMLSelectElement) {
        return select::has_flag(element, select::SELECT_LIST_BOX_UPDATE_QUEUED);
    }
    if class.is_a(NodeClassId::SVGUseElement) {
        return crate::svg::use_element::needs_preparation_for_style_computation(element);
    }
    if class.is_a(NodeClassId::HTMLImageElement) {
        return html_image_element::needs_preparation_for_style_computation(main_thread, element);
    }
    // Departure cancels a queued update. Check an existing placeholder again
    // when the control reconnects, including in another document.
    class.is_a(NodeClassId::HTMLDetailsElement)
        || (class.is_a(NodeClassId::HTMLInputElement) && input_shadow_tree::placeholder_element(element).is_some())
}

fn note_element_awaiting_preparation(main_thread: &MainThread<'_>, host: &DocumentHost, element: NodeRef) {
    if needs_preparation_for_style_computation(main_thread, element)
        && let Some(node) = element.style_node_id()
    {
        host.engine_memo().initial_features.note_awaiting_preparation(node);
    }
}

fn defer_element_initial_features(main_thread: &MainThread<'_>, host: &DocumentHost, element: NodeRef) {
    let core = element.element_core().expect("the node is an element");
    core.set_flag(ELEMENT_INITIAL_STYLE_FEATURES_PENDING, true);
    let node = element.style_node_id().expect("a deferred element has an identity");
    host.engine_memo().initial_features.deferred.borrow_mut().push(node);
    note_element_awaiting_preparation(main_thread, host, element);
}

/// Records the arrival of `elements` in the engine's tree, each standing in no tree before.
fn record_element_arrivals(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
    elements: &[(NodeRef, u64, u32)],
) {
    if elements.is_empty() {
        return;
    }
    request_frame_for_first_non_replayable_input(host, document);
    dom_inputs::stage_element_arrivals(host, main_thread, elements);
}

/// The engine holds the slot a slottable is assigned to, and only relinking updates it. An element without a parent is
/// between the removal and insertion steps of a move, or has left: the move or the departure publishes its relations.
pub(crate) fn record_element_assigned_slot_changed(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    old_slot: Option<NodeRef>,
) {
    let Some(host) = identified_host(&element) else {
        return;
    };
    if element.parent().is_none() {
        return;
    }
    identify_style_tree_parent_of(host, element);
    let assigned_slot = assigned_slot_identity_of(element);
    let old_assigned_slot = style_node_of(old_slot);
    if old_assigned_slot == assigned_slot {
        return;
    }
    request_frame_for_first_non_replayable_input(host, element.document());
    let element = element.read(main_thread).as_element().expect("the node is an element");
    dom_inputs::stage_element_relinked(host, element, assigned_slot, old_assigned_slot, None);
}

/// Publishes `natural_size`, a width and a height in CSS pixels, or none before it has a captured image, as the natural
/// size of the replaced content of `element`, which stands for a ::view-transition-old() or a ::view-transition-new()
/// and has an identity.
fn set_view_transition_image_natural_size(host: &DocumentHost, element: NodeRef, natural_size: Option<(f64, f64)>) {
    let Some(node) = element.style_node_id() else {
        return;
    };
    let natural_size = natural_size.map(|(width, height)| {
        (
            CssPixels::nearest_value_for(width).raw_value(),
            CssPixels::nearest_value_for(height).raw_value(),
        )
    });
    let input = ReplacedContentInput::NaturalSize(NaturalSize {
        width: natural_size.map(|(width, _)| width),
        height: natural_size.map(|(_, height)| height),
        aspect_ratio: natural_size.filter(|&(width, height)| width > 0 && height > 0),
    });
    host.queue_change(ArenaChange::Style(StyleChange::SetElementReplacedContentInput {
        node,
        input,
    }));
}

/// Publishes `natural_size`, a width and a height in CSS pixels, as the natural size of the replaced content of
/// `element`, which stands for a ::view-transition-new(), and has its box lay out again.
pub(crate) fn record_view_transition_image_natural_size_changed(element: NodeRef, natural_size: (f64, f64)) {
    let (Some(host), Some(node)) = (element.document_core().style_engine_host(), element.style_node_id()) else {
        return;
    };
    set_view_transition_image_natural_size(host, element, Some(natural_size));
    let marks = crate::layout::tree_update_marks::FfiBoxMarks {
        image_data_changed: true,
        ..Default::default()
    };
    crate::layout::tree_update_marks::render_state_mark_node_box(host, node.raw(), marks);
}

/// Only a connected element in a fully active document enters the top layer. A member still waiting to arrive has no
/// identity yet, and its arrival publishes the top layer again.
pub(crate) fn record_top_layer_changed(document: NodeRef) {
    let Some(host) = document.document_core().style_engine_host() else {
        return;
    };
    let count = top_layer::top_layer_len(document);
    let mut identities = Vec::with_capacity(count);
    let mut members_waiting_to_arrive = Vec::new();
    for index in 0..count {
        let member = top_layer::top_layer_element(document, index);
        if let Some(style_node) = member.style_node_id() {
            identities.push(style_node);
        } else if member.is_connected() {
            members_waiting_to_arrive.push(member);
        }
    }
    // NB: The ::view-transition of the document element renders after every member.
    if let Some(layer) = crate::dom::view_transition_tree::view_transition_layer_element(document) {
        match layer.style_node_id() {
            Some(style_node) => identities.push(style_node),
            None => members_waiting_to_arrive.push(layer),
        }
    }
    // A member is rendered whatever display:none subtree it is in, so the children it waits with arrive.
    for member in members_waiting_to_arrive {
        arrivals::release_waiting_children_holding(host, member);
    }
    host.queue_change(ArenaChange::Style(StyleChange::SetTopLayerElements {
        members: identities.into(),
    }));
}

/// Assignment runs inside the insertion that connects a node, before the subtree it arrived in is named, so both ends
/// of the relation publish again on arrival: a slottable the list it became a member of, a slot the list it owns.
fn republish_assigned_slots_of(main_thread: &mut MainThread<'_>, nodes: &[NodeRef]) {
    with_rooted_nodes(main_thread, |main_thread, slot_list| {
        let mut seen = FastSet::default();
        for &node in nodes {
            if let Some(slot) = node.assigned_slot() {
                slots::assign_slottables_of_slot_if_needed(main_thread, slot);
                if seen.insert(slot.pointer()) {
                    slot_list.push(slot);
                }
            }
            if node.class_id().is_a(NodeClassId::HTMLSlotElement) && seen.insert(node.pointer()) {
                slot_list.push(node);
            }
        }
        for &slot in slot_list.as_slice() {
            super::slot_assignment::record_slot_assignment_changed(main_thread, slot);
        }
    });
}

/// Every node in the subtrees waiting to arrive, in tree order, takes its identity, and every element records its
/// arrival. Each identity is assigned before the first arrival is recorded: an arrival names its parent and siblings,
/// and a sibling that waited in another subtree has arrived by then. With a publication, an element's features arrive
/// with it, in one write of its row. An element not connected yet waits as it would without one, as its insertion
/// steps are still running.
pub(super) fn record_subtree_arrivals(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
    roots: &RootedNodes<'_>,
    children_wait: &[bool],
    publishes: bool,
    read: &BegunRead,
) {
    if publishes {
        host_atoms::document_host_learn_selector_requirements(host, read);
    }
    with_rooted_nodes(main_thread, |main_thread, ancestors| {
        with_rooted_nodes(main_thread, |main_thread, asked| {
            with_rooted_nodes(main_thread, |main_thread, block| {
                let mut publication =
                    publishes.then(|| ElementPublication::new(host, document, ancestors, asked, block));
                let took_in_roots = record_subtree_arrivals_with(
                    main_thread,
                    host,
                    document,
                    roots,
                    children_wait,
                    publication.as_mut(),
                );
                if took_in_roots {
                    mark_arrived_roots_for_layout(main_thread, roots.as_slice());
                }
                // NB: An element shows a highlight only once it has an identity to be named by, which a hidden child can
                //     take without the tree changing.
                document.document_core().add_highlight_flags(
                    DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE
                        | DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STYLE_NEEDS_UPDATE
                        | DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STYLE_NEEDS_UPDATE,
                );
                if publishes {
                    element_states::set_marks_on_focus_within_chain(document, false);
                }
                if let Some(publication) = &publication {
                    publication.drop_languages_read(main_thread);
                }
            });
        });
    });
}

/// Answers whether the roots took their places in the DOM child sequence, which marks them for the layout tree build.
fn record_subtree_arrivals_with(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
    roots: &RootedNodes<'_>,
    children_wait: &[bool],
    mut publication: Option<&mut ElementPublication<'_, '_, '_, '_>>,
) -> bool {
    with_rooted_nodes(main_thread, |main_thread, arrival_list| {
        with_rooted_nodes(main_thread, |main_thread, dom_order| {
            with_rooted_nodes(main_thread, |main_thread, slottables_identified_earlier| {
                let mut collected = Collected {
                    arrivals: arrival_list,
                    dom_order,
                    slottables_identified_earlier,
                    element_count: 0,
                };
                let style_nodes = &host.engine_memo().style_nodes;
                for (index, &children_wait) in children_wait.iter().enumerate() {
                    let root = roots.get(index);
                    ensure_dom_order_parent_identity(host, root.parent());
                    // Number a shadow tree as we enter it. Its root keeps its scope for every element in it.
                    style_nodes.tree_scope_of(root.root());
                    if children_wait {
                        collected.collect(main_thread, style_nodes, root);
                        arrivals::set(root, CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT, true);
                    } else {
                        // Collecting a slot can settle its assignments, but leaves the tree in place.
                        for node in shadow_including_inclusive_descendants(root) {
                            collected.collect(main_thread, style_nodes, node);
                        }
                    }
                }
                let Collected {
                    arrivals: arrival_list,
                    dom_order,
                    slottables_identified_earlier,
                    element_count,
                } = collected;
                let arrival_list = arrival_list.as_slice();
                let dom_order = dom_order.as_slice();

                if let Some(publication) = publication.as_deref_mut() {
                    publication.begin();
                }

                // The DOM order list holds just the elements and text nodes. It roots the texts
                // in the order they arrived in, even across a shadow root.
                let text_count = dom_order.len() - element_count;
                if text_count != 0 {
                    // Text nodes have no selector projection. Their first write can carry
                    // both the identity and everything the engine needs from the text.
                    let mut identities = host.engine_memo().identities.borrow_mut();
                    let reused = identities.reusable_text_count();
                    let mut arrivals = Vec::with_capacity(text_count);
                    let texts = dom_order.iter().filter(|node| !node.is_element());
                    for (index, &text) in texts.enumerate() {
                        let node = identities.mint_text();
                        text.set_style_node_id(Some(node));
                        // An identity never issued before cannot carry marks from a previous holder.
                        if index < reused {
                            host.write_marks(crate::layout::tree_update_marks::LayoutTreeUpdateMarkWrite::Clear(node));
                        }
                        register(host, node, text);
                        arrivals.push(TextArrival {
                            node,
                            data: text.read(main_thread).data().to_utf16_string(),
                            is_in_user_agent_shadow_tree: text.root().is_user_agent_internal_shadow_root(),
                            is_password_input: text.is_password_input_text(),
                        });
                    }
                    drop(identities);
                    host.queue_change(ArenaChange::Engine(EngineWrite::TextArrivals(
                        arrivals.into_boxed_slice(),
                    )));
                }

                if !arrival_list.is_empty() {
                    let identities = mint_elements(host, arrival_list.len());
                    let mut elements = identities.iter();
                    let mut shadows = elements.clone().skip(element_count);
                    for (index, &node) in arrival_list.iter().enumerate() {
                        if let Some(&ahead) = arrival_list.get(index + NODES_AHEAD) {
                            prefetch_node(ahead);
                        }
                        if node.is_element() {
                            let style_node = elements.next().unwrap();
                            // Clear every cached language before publishing the first arrival. Its parent
                            // may arrive later with a language cached from where the subtree stood.
                            language::invalidate(main_thread, node);
                            set_element_style_node_id(main_thread, node, Some(style_node));
                            register(host, style_node, node);
                            if host.may_have_last_remembered_sizes()
                                && let Some(element) = unique_id_if_named(main_thread, node)
                            {
                                let change = LayoutChange::TakeBackLastRememberedSize {
                                    node: style_node,
                                    element,
                                };
                                crate::layout::layout_changes::queue(host, change);
                            }
                            let class = node.class_id();
                            if class.is_a(NodeClassId::SVGElement) {
                                geometry::publish_attribute_facts(main_thread, host, node);
                            } else if class.is_a(NodeClassId::MathMLElement) {
                                mathml::publish_attribute_facts(host, node.read(main_thread));
                            }
                            if class.is_a(NodeClassId::HTMLTableCellElement)
                                || class.is_a(NodeClassId::HTMLTableColElement)
                            {
                                table::publish_spans(main_thread, node);
                            }
                            if class.is_a(NodeClassId::HTMLFrameSetElement) {
                                frameset::publish_layout_data(main_thread, node);
                            }
                            let style_flags = node.element_core().map_or(0, ElementCore::style_flags);
                            let is_queried_container = style_flags & ELEMENT_STYLE_IS_SIZE_QUERY_CONTAINER != 0;
                            let depends_on_container = style_flags & ELEMENT_STYLE_DEPENDS_ON_SIZE_CONTAINER_QUERY != 0;
                            if is_queried_container || depends_on_container {
                                host.queue_change(ArenaChange::Style(StyleChange::SetElementSizeContainerQueryFacts {
                                    node: style_node,
                                    is_queried_container,
                                    depends_on_size_container_query: depends_on_container,
                                }));
                            }
                        } else {
                            let style_node = shadows.next().unwrap();
                            node.set_style_node_id(Some(style_node));
                            register(host, style_node, node);
                            let tree_scope = super::dom_tree_relations::tree_scope_of(node.read(main_thread));
                            set_tree_scope_root(host, tree_scope, style_node);
                        }
                    }

                    // The elements of the subtrees arrive in the engine's tree in one write, each standing in no
                    // tree before.
                    let mut arriving_elements = Vec::new();
                    for (index, &element) in arrival_list.iter().enumerate() {
                        prefetch_publication_ahead(index, arrival_list.len(), |index| Some(arrival_list[index]));
                        if !element.is_element() {
                            continue;
                        }
                        // A shadow root that took its identity before its host had one is still waiting to be
                        // linked to it.
                        if let Some(shadow_root) = element.shadow_root()
                            && let Some(root) = shadow_root.style_node_id()
                        {
                            set_shadow_root(
                                host,
                                element.style_node_id().expect("an arriving element has an identity"),
                                root,
                            );
                        }
                        identify_style_tree_parent_of(host, element);
                        let unique_node_id = node_directory::unique_id(main_thread, element) as u64;
                        let assigned_slot = assigned_slot_identity_of(element);
                        match publication.as_deref_mut() {
                            Some(publication) if element.is_connected() => {
                                note_element_awaiting_preparation(main_thread, host, element);
                                publication.publish_arrival(
                                    main_thread,
                                    element,
                                    Some((unique_node_id, assigned_slot)),
                                );
                            }
                            _ => {
                                arriving_elements.push((element, unique_node_id, assigned_slot));
                                defer_element_initial_features(main_thread, host, element);
                            }
                        }
                    }
                    if let Some(publication) = &mut publication {
                        publication.finish_block(main_thread);
                    }
                    record_element_arrivals(main_thread, host, document, &arriving_elements);
                    for &slottable in slottables_identified_earlier.as_slice() {
                        record_element_assigned_slot_changed(main_thread, slottable, None);
                    }
                }

                if dom_order.is_empty() {
                    return false;
                }
                dom_inputs::link_nodes_in_dom_order(host, main_thread, dom_order);

                republish_assigned_slots_of(main_thread, dom_order);

                // What the insertion steps publish about a node under its identity waited for the identity.
                publish_painting_facts_of_arrivals(main_thread, host, document, dom_order);

                // The top layer is published whole, naming only the members that have arrived.
                // NB: The ::view-transition of the document element renders in the top layer without being in it.
                if (top_layer::top_layer_len(document) != 0
                    || crate::dom::view_transition_tree::view_transition_tree_root(document).is_some())
                    && arrival_list.iter().any(|node| {
                        node.element_core().is_some_and(|core| {
                            core.extra_flags() & (ELEMENT_EXTRA_IN_TOP_LAYER | ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER) != 0
                        })
                    })
                {
                    record_top_layer_changed(document);
                }
                true
            })
        })
    })
}

/// Publishes the initial features of the elements whose arrivals were submitted without them. An inserted subtree takes
/// its identities before its insertion steps mark its nodes connected, so a step that submits the recorded input on
/// the way finds the elements after it unconnected: their features wait for the next submit.
pub(super) fn publish_pending_element_features(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
    read: &BegunRead,
) {
    let nodes = std::mem::take(&mut *host.engine_memo().initial_features.deferred.borrow_mut());
    if nodes.is_empty() {
        return;
    }
    host_atoms::document_host_learn_selector_requirements(host, read);
    with_rooted_nodes(main_thread, |main_thread, ancestors| {
        with_rooted_nodes(main_thread, |main_thread, asked| {
            with_rooted_nodes(main_thread, |main_thread, block| {
                let mut publication = ElementPublication::new(host, document, ancestors, asked, block);
                publication.begin();
                let style_nodes = &host.engine_memo().style_nodes;
                for (index, &node) in nodes.iter().enumerate() {
                    prefetch_publication_ahead(index, nodes.len(), |index| style_nodes.node(nodes[index]));
                    // NB: An element that left the tree gave up its mark. Its identity may have gone to an element
                    //     since, which is then listed twice and published at the first.
                    let Some(element) = style_nodes.node(node).filter(|node| node.is_element()) else {
                        continue;
                    };
                    let core = element.element_core().expect("the node is an element");
                    if core.flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING == 0 {
                        continue;
                    }
                    if !element.is_connected() {
                        defer_element_initial_features(main_thread, host, element);
                        continue;
                    }
                    core.set_flag(ELEMENT_INITIAL_STYLE_FEATURES_PENDING, false);
                    if identified_host(&element).is_some() {
                        publication.publish_arrival(main_thread, element, None);
                    }
                }
                publication.finish_block(main_thread);
                element_states::set_marks_on_focus_within_chain(document, false);
                publication.drop_languages_read(main_thread);
            });
        });
    });
}

crate::stage::main_thread_ffi_entries!(without_host);

/// Whether elements of the document of `host` wait for their initial features or to be prepared for their style
/// computation.
pub(super) fn has_elements_awaiting_initial_style_work(host: &DocumentHost) -> bool {
    !host.engine_memo().initial_features.is_empty()
}

/// Whether the next style update of the document of `host` builds the rows of a list box again.
pub(crate) fn has_pending_list_box_updates(host: &DocumentHost) -> bool {
    host.engine_memo().initial_features.pending_list_box_updates.get()
}

pub(crate) fn note_awaiting_preparation_for_style_computation(main_thread: &MainThread<'_>, element: NodeRef) {
    // NB: An element that has not arrived in the style engine yet is prepared for style computation as it arrives.
    if let Some(host) = host_of(main_thread, element)
        && let Some(style_node) = element.style_node_id()
    {
        host.engine_memo()
            .initial_features
            .note_awaiting_preparation(style_node);
    }
}

/// Prepares each element of the document of `host` that waits for it for its style computation, which makes its
/// rendering-only descendants. Preparing one may have others wait.
pub(super) fn prepare_elements_for_style_computation(main_thread: &mut MayRunScript<'_>, host: &DocumentHost) {
    let memo = host.engine_memo();
    without_script(main_thread, |main_thread| {
        loop {
            memo.initial_features.pending_placeholder_styles.set(false);
            memo.initial_features.pending_list_box_updates.set(false);
            let awaiting = memo.initial_features.take_awaiting_preparation();
            if awaiting.is_empty() {
                break;
            }
            for style_node in awaiting {
                let Some(element) = memo.style_nodes.node(style_node).filter(|node| node.is_connected()) else {
                    continue;
                };
                match element.class_id() {
                    NodeClassId::HTMLInputElement => {
                        input_shadow_tree::prepare_placeholder_for_style(main_thread, element);
                    }
                    NodeClassId::HTMLSelectElement => select_rendering::update_list_box_if_needed(main_thread, element),
                    NodeClassId::HTMLDetailsElement => details::create_default_summary_if_needed(main_thread, element),
                    NodeClassId::HTMLImageElement => {
                        html_image_element::create_alt_text_shadow_tree_if_needed(main_thread, element);
                    }
                    NodeClassId::SVGUseElement => use_element::prepare_for_style_computation(main_thread, element),
                    _ => {}
                }
            }
        }
    });
}

/// Forgets that `element` waits for its initial features, as it departs.
pub(super) fn cancel_deferred_element_initial_features(host: &DocumentHost, element: NodeRef) {
    element
        .element_core()
        .expect("the node is an element")
        .set_flag(ELEMENT_INITIAL_STYLE_FEATURES_PENDING, false);
    if let Some(node) = element.style_node_id() {
        host.engine_memo().initial_features.cancel(node);
    }
}

/// Has `shadow_root`, which connected, retake its place: a scope's root bounds a sheet attached to the scope, and an
/// empty shadow tree has no child whose relations would ask for it. Its host's shadow tree takes the place of the
/// host's children in the flat tree, so children that waited below the host arrive.
pub(crate) fn record_shadow_root_connected(shadow_root: NodeRef) {
    if !shadow_root.is_connected() {
        return;
    }
    let Some(host) = shadow_root.document_core().style_engine_host() else {
        return;
    };
    if let Some(shadow_host) = shadow_root.host() {
        arrivals::record_shadow_host_connected(host, shadow_host);
    }
    identity_of_shadow_root(host, shadow_root);
}

/// Moves the place of `node`, which stayed in the tree and joined the children of `new_parent`, in the DOM child
/// sequence, from under `old_parent`. A character data node also moves whether the parents it left and joined are
/// empty.
pub(crate) fn record_node_moved(main_thread: &MainThread<'_>, node: NodeRef, old_parent: NodeRef, new_parent: NodeRef) {
    record_node_moved_in_dom_order(main_thread, node, old_parent);
    let is_text = match node.node_type() {
        NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE => true,
        NodeType::COMMENT_NODE | NodeType::PROCESSING_INSTRUCTION_NODE => false,
        _ => return,
    };
    let counts_for_emptiness = is_text && !node.read(main_thread).data().is_empty();
    if old_parent.is_element() && old_parent.is_connected() {
        dom_inputs::record_element_emptiness_changed(main_thread, old_parent, node, counts_for_emptiness, false);
    }
    if new_parent.is_element() && new_parent.is_connected() {
        dom_inputs::record_element_emptiness_changed(main_thread, new_parent, node, false, counts_for_emptiness);
    }
}

fn record_node_moved_in_dom_order(main_thread: &MainThread<'_>, node: NodeRef, old_parent: NodeRef) {
    if !node.is_connected() {
        return;
    }
    let (Some(host), Some(style_node)) = (node.document_core().style_engine_host(), node.style_node_id()) else {
        return;
    };
    host.queue_change(ArenaChange::Style(StyleChange::UnlinkStyleNodeFromDomOrder {
        node: style_node,
        parent: old_parent.style_node_id(),
    }));
    ensure_dom_order_parent_identity(host, node.parent());
    dom_inputs::link_nodes_in_dom_order(host, main_thread, &[node]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::style::atoms::ReclaimedStyleAtom;

    #[test]
    fn reclaimed_language_atoms_republish_their_text() {
        let host = DocumentHost::for_test();
        let text: Vec<u16> = "Reclaimed-Language".encode_utf16().collect();
        let atom = intern_language_atom(&host, FfiUtf16View::from_utf16(&text));
        assert!(host.engine_memo().atoms.borrow().language_has_text(atom));

        let lowercase: Vec<u16> = "reclaimed-language".encode_utf16().collect();
        let raw = ak::Utf16FlyString::from_utf16(&lowercase).raw_identity();
        host.engine_memo()
            .atoms
            .borrow_mut()
            .forget(&[ReclaimedStyleAtom { raw, atom }]);

        let atom = intern_language_atom(&host, FfiUtf16View::from_utf16(&text));
        assert!(host.engine_memo().atoms.borrow().language_has_text(atom));
    }
}
