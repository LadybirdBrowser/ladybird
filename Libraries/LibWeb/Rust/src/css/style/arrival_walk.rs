/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The take-in of the subtrees waiting to arrive: every node in them takes its style node identity, every element
//! records its arrival, and a publication writes the features an element arrives with in the same row.

use core::ffi::c_void;
use std::cell::RefCell;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use super::arrivals;
use super::boundary::{self, StyleChange};
use super::bridge::FfiElementArrival;
use super::dom_inputs::{self, ArrivingText, ElementArrivalRow};
use super::engine_calls::EngineWrite;
use super::host_atoms;
use super::index::StyleAtomID;
use super::tree::{StyleNodeID, TreeScopeID};
use crate::css::css_tokenizer::TokenizerInput;
use crate::css::declaration_block::prefetch;
use crate::css::ffi_support::{FfiUtf16View, ascii_lowercase};
use crate::dom::element_core::{ELEMENT_EXTRA_IN_TOP_LAYER, ELEMENT_INITIAL_STYLE_FEATURES_PENDING};
use crate::dom::hooks::DIRECTIONALITY_RTL;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{
    CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, CPP_NODE_STYLE_ARRIVAL_PENDING,
    NodeType,
};
use crate::dom::node_directory;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::strings::units_equal_ascii;
use crate::dom::{slots, top_layer};
use crate::html::{directionality, frameset, html_element, table};
use crate::render_state::{ArenaChange, BegunRead, DocumentHost};
use crate::stage::MainThread;

unsafe extern "C" {
    /// Drops the language each element of `elements` has cached, and where `publishes`, marks the elements the
    /// focus-within chain holds on and answers the element the hover is on or inside of, or null.
    fn web_css_begin_subtree_arrivals(
        document: &NodeCell,
        elements: *const NodeRef,
        count: usize,
        publishes: bool,
    ) -> *const NodeCell;
    /// Gives `node`, an element or text node, the style node identity `style_node`, or none where it is zero, and
    /// answers an element's `SIZE_CONTAINER_*` facts.
    fn web_css_set_style_node_id(node: &NodeCell, style_node: u32) -> u8;
    /// Answers the facts of `element` that live in its C++ state, as `asks` asks for them, interning its custom states
    /// through `push_custom_state`.
    fn web_css_element_arrival_facts(
        element: &NodeCell,
        asks: u8,
        facts: &mut FfiElementArrivalFacts<'_>,
        push_custom_state: unsafe extern "C" fn(context: *mut c_void, raw: usize),
        context: *mut c_void,
    );
    /// Publishes what is published of `element` beside its row: its inline style, and the hints and replaced content
    /// input `publishes` names.
    fn web_css_publish_element_beside_row(element: &NodeCell, publishes: u8);
    /// Publishes the DOM paint facts of each of `nodes`, which arrived in tree order.
    fn web_css_publish_dom_paint_facts_of_arrivals(document: &NodeCell, nodes: *const NodeRef, count: usize);
    /// Marks each of `roots` for the layout tree build, then where `publishes`, takes the marks off the focus-within
    /// chain and drops the languages cached up from each of `asked`, and where `took_in`, has the highlights updated.
    fn web_css_finish_subtree_arrivals(
        document: &NodeCell,
        roots: *const NodeRef,
        root_count: usize,
        asked: *const NodeRef,
        asked_count: usize,
        publishes: bool,
        took_in: bool,
    );
}

pub const SIZE_CONTAINER_IS_QUERIED: u8 = 1 << 0;
pub const SIZE_CONTAINER_DEPENDENT: u8 = 1 << 1;

pub const ARRIVAL_ASKS_NEEDS_PREPARATION_ONLY: u8 = 1 << 0;
pub const ARRIVAL_ASKS_SYNCHRONIZE_ATTRIBUTES: u8 = 1 << 1;
pub const ARRIVAL_ASKS_LOCAL_LINK_IS_KNOWN_UNTESTED: u8 = 1 << 2;
pub const ARRIVAL_ASKS_VALIDITY_IS_KNOWN_UNTESTED: u8 = 1 << 3;
pub const ARRIVAL_ASKS_PARENT_LANGUAGE: u8 = 1 << 4;
pub const ARRIVAL_ASKS_OWN_LANGUAGE: u8 = 1 << 5;
pub const ARRIVAL_ASKS_IS_IN_USER_AGENT_SHADOW_TREE: u8 = 1 << 6;

pub const ARRIVAL_ANSWERS_NEEDS_PREPARATION: u16 = 1 << 0;
pub const ARRIVAL_ANSWERS_NOSCRIPT_WITHOUT_BOX: u16 = 1 << 1;
pub const ARRIVAL_ANSWERS_HINTS_FROM_CONTEXT: u16 = 1 << 2;
pub const ARRIVAL_ANSWERS_HAS_INLINE_STYLE: u16 = 1 << 3;
pub const ARRIVAL_ANSWERS_HEADING: u16 = 1 << 4;
pub const ARRIVAL_ANSWERS_REPLACED_CONTENT: u16 = 1 << 5;
pub const ARRIVAL_ANSWERS_OWN_DIRECTIONALITY: u16 = 1 << 6;
pub const ARRIVAL_ANSWERS_PARENT_LANGUAGE: u16 = 1 << 7;
pub const ARRIVAL_ANSWERS_OWN_LANGUAGE: u16 = 1 << 8;

pub const BESIDE_ROW_HINTS: u8 = 1 << 0;
pub const BESIDE_ROW_REPLACED_CONTENT: u8 = 1 << 1;
pub const BESIDE_ROW_PARTS_AND_INLINE_STYLE: u8 = 1 << 2;

/// The facts of an arriving element that C++ answers. A language is read only where the answers say it is present.
#[repr(C)]
#[derive(Default)]
pub struct FfiElementArrivalFacts<'a> {
    pub states: u64,
    pub parent_language: FfiUtf16View<'a>,
    pub own_language: FfiUtf16View<'a>,
    pub open_adjustment_facts: u32,
    pub open_construction_facts: u32,
    pub associated_pseudo_kind_plus_one: u8,
    pub answers: u16,
}

/// The elements whose initial features wait for the next submit, and those waiting to be prepared for their style
/// computation, of a document.
#[derive(Default)]
pub(crate) struct InitialFeatures {
    deferred: RefCell<Vec<StyleNodeID>>,
    /// The queue of those waiting to be prepared, in the order noted, with the slot of a canceled one cleared.
    awaiting_preparation: RefCell<Vec<Option<StyleNodeID>>>,
    awaiting_preparation_slots: RefCell<HashMap<StyleNodeID, usize>>,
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
pub(super) fn identified_host(element: &NodeRef) -> Option<&DocumentHost> {
    if !element.is_connected() || element.style_node_id().is_none() {
        return None;
    }
    element.document_core().style_engine_host()
}

fn mint(host: &DocumentHost, text: bool, count: usize) -> Vec<u32> {
    let mut nodes = vec![0; count];
    if count != 0 {
        super::engine_calls::mint_style_nodes(host, text, &mut nodes);
    }
    nodes
}

/// Gives `text`, which has no identity, its first one.
fn set_text_style_node_id(host: &DocumentHost, text: NodeRef, style_node: StyleNodeID) {
    text.set_style_node_id(Some(style_node));
    if host.host_tables().has_layout_arena() {
        crate::layout::layout_changes::style_node_changed(host, None, Some(style_node), &[]);
    }
}

fn set_shadow_root_style_node_id(host: &DocumentHost, shadow_root: NodeRef, style_node: StyleNodeID) {
    shadow_root.set_style_node_id(Some(style_node));
    if host.host_tables().has_layout_arena() {
        crate::layout::tree_update_marks::render_state_clear_layout_tree_update_marks(host, style_node.raw());
    }
}

fn set_element_style_node_id(element: NodeRef, style_node: StyleNodeID) -> u8 {
    // SAFETY: The element is live.
    unsafe { web_css_set_style_node_id(element.cell(), style_node.raw()) }
}

/// Takes the identity off `node`, an element or text node that held one.
pub(super) fn clear_style_node_id(node: NodeRef) {
    // SAFETY: The node is live.
    unsafe { web_css_set_style_node_id(node.cell(), 0) };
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
        let style_node = StyleNodeID::from_raw(mint(host, false, 1)[0]).expect("a minted identity");
        set_shadow_root_style_node_id(host, shadow_root, style_node);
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
        && let Some(shadow_host) = shadow_host.style_node_id()
    {
        set_shadow_root(host, shadow_host, root);
    }
    root.raw()
}

fn set_shadow_root(host: &DocumentHost, shadow_host: StyleNodeID, shadow_root: StyleNodeID) {
    let attached = host
        .engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .set_shadow_root(shadow_host, shadow_root);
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

pub(super) fn assign_slottables_if_needed(main_thread: &mut MainThread<'_>, slot: NodeRef) {
    let root = slot.root();
    if root.is_shadow_root() {
        slots::assign_slottables_if_needed(main_thread, root);
    }
}

/// The elements and shadow roots taking their identities, with the scope of each, the text nodes, and the elements
/// and text nodes in tree order, which is the order their places in the DOM child sequence can be taken in.
struct Collected<'r, 'a, 'b, 'c, 'd> {
    arrivals: &'r mut RootedNodes<'a>,
    tree_scopes: Vec<TreeScopeID>,
    texts: &'r mut RootedNodes<'b>,
    dom_order: &'r mut RootedNodes<'c>,
    /// The slottables that had an identity before this take-in, which a slot taking its identity now was published to
    /// as no slot at all.
    slottables_identified_earlier: &'r mut RootedNodes<'d>,
    element_count: usize,
}

impl Collected<'_, '_, '_, '_, '_> {
    fn collect(&mut self, main_thread: &mut MainThread<'_>, node: NodeRef, tree_scope: TreeScopeID) {
        arrivals::set(node, CPP_NODE_STYLE_ARRIVAL_PENDING, false);
        arrivals::set(node, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, false);
        if node.style_node_id().is_some() {
            return;
        }
        if node.is_element() {
            self.arrivals.push(node);
            self.tree_scopes.push(tree_scope);
            self.dom_order.push(node);
            self.element_count += 1;
            if node.class_id().is_a(NodeClassId::HTMLSlotElement) {
                assign_slottables_if_needed(main_thread, node);
                for index in 0..slots::assigned_node_count(node) {
                    let assigned = slots::assigned_node(node, index);
                    if assigned.is_element() && assigned.style_node_id().is_some() {
                        self.slottables_identified_earlier.push(assigned);
                    }
                }
            }
        } else if node.is_shadow_root() {
            self.arrivals.push(node);
            self.tree_scopes.push(tree_scope);
        } else if node.class_id().is_a(NodeClassId::Text) {
            self.texts.push(node);
            self.dom_order.push(node);
        }
    }

    /// Collects each shadow-including inclusive descendant of `root` in shadow-including tree order, numbering the scope
    /// of each shadow tree as the walk enters it.
    fn collect_subtree(
        &mut self,
        main_thread: &mut MainThread<'_>,
        host: &DocumentHost,
        root: NodeRef,
        scope: TreeScopeID,
    ) {
        let mut stack = vec![(root, scope)];
        while let Some((node, scope)) = stack.pop() {
            self.collect(main_thread, node, scope);
            let mut child = node.last_child();
            while let Some(current) = child {
                stack.push((current, scope));
                child = current.previous_sibling();
            }
            if node.is_element()
                && let Some(shadow_root) = node.shadow_root()
            {
                let shadow_scope = host.engine_memo().style_nodes.tree_scope_of(shadow_root);
                stack.push((shadow_root, shadow_scope));
            }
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

/// What an element's qualified name settles, which holds for every element of the name, as the name picks the class.
#[derive(Clone, Copy)]
struct ElementKind {
    name: *const crate::dom::qualified_name::QualifiedNameImpl,
    adjustment_facts: u32,
    construction_facts: u32,
    is_slot: bool,
}

impl Default for ElementKind {
    fn default() -> Self {
        Self {
            name: core::ptr::null(),
            adjustment_facts: 0,
            construction_facts: 0,
            is_slot: false,
        }
    }
}

const KIND_SLOTS: usize = 64;

/// The facts an element takes from its parent where it has none of its own.
#[derive(Clone, Copy)]
struct Inherited {
    directionality: u8,
    language_atom: StyleAtomID,
    is_in_user_agent_shadow_tree: bool,
}

const ROWS_PER_BLOCK: usize = 256;

/// One run of elements publishing their initial features. Nothing but the run changes the DOM or what the engine reads
/// while it lives, so what one element answers holds for the next one asking. The elements cross to the engine in
/// blocks: their rows are written in one go, and what is published of them beside their rows follows.
struct ElementPublication<'r, 'a, 'b, 'c> {
    host: &'r DocumentHost,
    document: NodeRef,
    folds_ids_and_classes: bool,
    /// NB: The document holds the hovered node for as long as the publication lives, as nothing moves the hover.
    hovered_element: Option<NodeRef>,
    ltr_atom: StyleAtomID,
    rtl_atom: StyleAtomID,
    engine_reads_style_attribute: bool,
    kinds: [ElementKind; KIND_SLOTS],
    ancestors: &'r mut RootedNodes<'a>,
    inherited: Vec<Inherited>,
    asked_their_language: &'r mut RootedNodes<'b>,
    rows: Vec<ElementArrivalRow>,
    beside_row: Vec<u8>,
    custom_states: Vec<u32>,
    elements: &'r mut RootedNodes<'c>,
}

/// Interns the custom state whose raw identity is `raw` for the publication `context` points at.
///
/// # Safety
///
/// `context` must point at the `(&DocumentHost, &mut Vec<u32>)` of the call, and `raw` be the raw identity of a live
/// `AK::Utf16FlyString`.
unsafe extern "C" fn push_custom_state(context: *mut c_void, raw: usize) {
    // SAFETY: Guaranteed by the caller.
    let (host, states) = unsafe { &mut *context.cast::<(&DocumentHost, &mut Vec<u32>)>() };
    // SAFETY: Guaranteed by the caller.
    states.push(unsafe { host_atoms::intern(host, raw) }.0);
}

fn intern_ascii(host: &DocumentHost, text: &str) -> StyleAtomID {
    let name = ak::Utf16FlyString::from_utf8(text);
    // SAFETY: The name is live for the call.
    unsafe { host_atoms::intern(host, name.raw_identity()) }
}

/// OPTIMIZATION: Elements arrive in tree order, and most of them have the language of the one before, which the engine
///               was given the tag of already, unless the atom was reclaimed since.
fn intern_language_atom(host: &DocumentHost, text: FfiUtf16View<'_>) -> StyleAtomID {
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
    host_atoms::style_engine_set_element_language(host, 0, atom.0, text);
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
        let style = ak::Utf16FlyString::from_utf8("style");
        // SAFETY: The name is live for the call.
        let style_name = unsafe { host_atoms::intern_attribute_name(host, style.raw_identity(), 0) };
        Self {
            host,
            document,
            folds_ids_and_classes: document.document_core().in_quirks_mode(),
            hovered_element: None,
            ltr_atom: intern_ascii(host, "ltr"),
            rtl_atom: intern_ascii(host, "rtl"),
            engine_reads_style_attribute: !host_atoms::attribute_is_known_unread(host, style_name),
            kinds: [ElementKind::default(); KIND_SLOTS],
            ancestors,
            inherited: Vec::new(),
            asked_their_language,
            rows: Vec::new(),
            beside_row: Vec::new(),
            custom_states: Vec::new(),
            elements,
        }
    }

    /// Marks the focus-within chain and finds the hover, once the arriving elements dropped their cached languages.
    fn begin(&mut self, arriving: &[NodeRef]) {
        // SAFETY: The document is live, and the caller roots the elements.
        let hovered =
            unsafe { web_css_begin_subtree_arrivals(self.document.cell(), arriving.as_ptr(), arriving.len(), true) };
        // SAFETY: The document holds the hovered node.
        self.hovered_element =
            core::ptr::NonNull::new(hovered.cast_mut()).map(|cell| unsafe { NodeRef::from_cell_unchecked(cell) });
    }

    fn kind_of(&mut self, main_thread: &MainThread<'_>, element: NodeRef) -> ElementKind {
        let view = element.read(main_thread).as_element().expect("the node is an element");
        let name = core::ptr::from_ref(view.core().qualified_name().parts());
        // Fibonacci hashing: the high bits of the product depend on all of an allocation's address.
        let slot =
            ((name as usize as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - KIND_SLOTS.trailing_zeros())) as usize;
        if self.kinds[slot].name != name {
            let facts = crate::dom::element_kind_facts::kind_facts(view);
            self.kinds[slot] = ElementKind {
                name,
                adjustment_facts: facts.adjustment,
                construction_facts: facts.construction,
                is_slot: element.class_id().is_a(NodeClassId::HTMLSlotElement),
            };
        }
        self.kinds[slot]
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
        let kind = self.kind_of(main_thread, element);

        let mut has_own_language = false;
        let mut has_dir_attribute = false;
        for attribute in element.element_core().expect("the node is an element").attributes() {
            let local_name = attribute.name().local_name();
            has_own_language |= units_equal_ascii(local_name.units(), "lang");
            has_dir_attribute |= units_equal_ascii(local_name.units(), "dir");
        }

        let parent_or_host = element.parent_or_shadow_host().filter(|parent| parent.is_element());
        let parent = element.parent();
        let asks_parent = self.pop_to_parent(parent_or_host);
        let parent_is_in_user_agent_shadow_tree = asks_parent
            && parent_or_host.is_some_and(|parent| {
                let root = parent.root();
                root.is_shadow_root() && root.is_user_agent_internal_shadow_root()
            });
        let is_in_user_agent_shadow_tree = if let Some(shadow_root) = parent.filter(|parent| parent.is_shadow_root()) {
            shadow_root.is_user_agent_internal_shadow_root()
        } else if parent_or_host.is_some() {
            if asks_parent {
                parent_is_in_user_agent_shadow_tree
            } else {
                self.inherited
                    .last()
                    .expect("the parent's entry")
                    .is_in_user_agent_shadow_tree
            }
        } else {
            let root = element.root();
            root.is_shadow_root() && root.is_user_agent_internal_shadow_root()
        };

        let mut asks = 0;
        if self.engine_reads_style_attribute {
            asks |= ARRIVAL_ASKS_SYNCHRONIZE_ATTRIBUTES;
        }
        if self.host.known_selectors_test_local_link() == Some(false) {
            asks |= ARRIVAL_ASKS_LOCAL_LINK_IS_KNOWN_UNTESTED;
        }
        if self.host.known_selectors_test_validity() == Some(false) {
            asks |= ARRIVAL_ASKS_VALIDITY_IS_KNOWN_UNTESTED;
        }
        if asks_parent {
            asks |= ARRIVAL_ASKS_PARENT_LANGUAGE;
        }
        if parent_or_host.is_none() || has_own_language {
            asks |= ARRIVAL_ASKS_OWN_LANGUAGE;
        }
        if is_in_user_agent_shadow_tree {
            asks |= ARRIVAL_ASKS_IS_IN_USER_AGENT_SHADOW_TREE;
        }
        let custom_states_before = self.custom_states.len();
        let mut facts = FfiElementArrivalFacts::default();
        let mut context = (self.host, &mut self.custom_states);
        // SAFETY: The element is live, the caller roots it, and the context is what push_custom_state() reads.
        unsafe {
            web_css_element_arrival_facts(
                element.cell(),
                asks,
                &mut facts,
                push_custom_state,
                (&raw mut context).cast(),
            );
        }
        let custom_state_count = self.custom_states.len() - custom_states_before;

        if asks_parent {
            let parent = parent_or_host.expect("a parent to ask");
            let language_atom = if facts.answers & ARRIVAL_ANSWERS_PARENT_LANGUAGE != 0 {
                intern_language_atom(self.host, facts.parent_language)
            } else {
                StyleAtomID(0)
            };
            self.asked_their_language.push(parent);
            let directionality = directionality::directionality(main_thread, parent);
            self.published(
                parent,
                Inherited {
                    directionality,
                    language_atom,
                    is_in_user_agent_shadow_tree: parent_is_in_user_agent_shadow_tree,
                },
            );
        }
        let inherited = parent_or_host.map(|_| *self.inherited.last().expect("the parent's entry"));
        let language_atom = match inherited {
            Some(inherited) if !has_own_language => inherited.language_atom,
            _ => {
                self.asked_their_language.push(element);
                if facts.answers & ARRIVAL_ANSWERS_OWN_LANGUAGE != 0 {
                    intern_language_atom(self.host, facts.own_language)
                } else {
                    StyleAtomID(0)
                }
            }
        };
        let has_own_directionality = facts.answers & ARRIVAL_ANSWERS_OWN_DIRECTIONALITY != 0 || has_dir_attribute;
        let own_directionality = if has_own_directionality {
            directionality::directionality_unless_from_parent(main_thread, element)
        } else {
            None
        };
        let directionality = own_directionality.unwrap_or_else(|| match inherited {
            Some(inherited) => inherited.directionality,
            None => directionality::directionality(main_thread, element),
        });
        self.published(
            element,
            Inherited {
                directionality,
                language_atom,
                is_in_user_agent_shadow_tree,
            },
        );

        let heading_level = if facts.answers & ARRIVAL_ANSWERS_HEADING != 0 {
            html_element::computed_heading_level(main_thread, element).min(255) as u8
        } else {
            0
        };
        let box_kind = if facts.answers & ARRIVAL_ANSWERS_NOSCRIPT_WITHOUT_BOX != 0 {
            super::bridge::ElementBoxKind::NoBox
        } else {
            crate::dom::element_steps::element_box_kind(main_thread, element)
        };

        let mut beside_row = 0;
        if facts.answers & ARRIVAL_ANSWERS_HINTS_FROM_CONTEXT != 0
            || crate::dom::element_steps::has_presentational_hint_attribute(main_thread, element)
        {
            beside_row |= BESIDE_ROW_HINTS;
        }
        if facts.answers & ARRIVAL_ANSWERS_REPLACED_CONTENT != 0 {
            beside_row |= BESIDE_ROW_REPLACED_CONTENT;
        }
        if facts.answers & ARRIVAL_ANSWERS_HAS_INLINE_STYLE != 0
            || !super::element_parts::with_part_names(element, <[ak::Utf16FlyString]>::is_empty)
        {
            beside_row |= BESIDE_ROW_PARTS_AND_INLINE_STYLE;
        }

        self.rows.push(ElementArrivalRow {
            element,
            arrival: FfiElementArrival {
                states: facts.states,
                node: node.raw(),
                language_atom: language_atom.0,
                directionality_atom: self.directionality_atom(directionality).0,
                custom_state_count: custom_state_count as u32,
                heading_level,
                is_slot: kind.is_slot,
                associated_pseudo_kind_plus_one: facts.associated_pseudo_kind_plus_one,
                box_kind,
                adjustment_facts: kind.adjustment_facts | facts.open_adjustment_facts,
                construction_facts: kind.construction_facts | facts.open_construction_facts,
            },
            unique_node_id: arriving.map_or(0, |(unique_node_id, _)| unique_node_id),
            assigned_slot: arriving.map_or(0, |(_, assigned_slot)| assigned_slot),
            has_relations: arriving.is_some(),
        });
        self.beside_row.push(beside_row);
        self.elements.push(element);
    }

    /// Writes the block of rows gathered, and what is published of their elements beside their rows.
    fn finish_block(&mut self, main_thread: &mut MainThread<'_>) {
        if !self.rows.is_empty() {
            let arrivals = &self.host.engine_memo().arrivals;
            arrivals.request_frame_for_first_recorded_input(self.host, self.document, true);
            dom_inputs::stage_element_arrival_rows(
                self.host,
                main_thread,
                &self.rows,
                &self.custom_states,
                self.folds_ids_and_classes,
            );
            self.rows.clear();
            self.custom_states.clear();
        }
        for index in 0..self.elements.len() {
            let element = self.elements.get(index);
            // The hover follows the element the events hover to where it arrives, the place a move took it to.
            if Some(element) == self.hovered_element {
                record_hover(self.host, self.document, element.style_node_id());
            }
            let beside_row = self.beside_row[index];
            if beside_row & BESIDE_ROW_PARTS_AND_INLINE_STYLE != 0
                && !super::element_parts::with_part_names(element, <[ak::Utf16FlyString]>::is_empty)
            {
                super::element_parts::record_element_parts_changed(main_thread, element);
            }
            if beside_row != 0 {
                // SAFETY: The element is live, and the list roots it.
                unsafe { web_css_publish_element_beside_row(element.cell(), beside_row) };
            }
        }
        self.beside_row.clear();
        self.elements.truncate(0);
    }

    fn publish_arrival(&mut self, main_thread: &mut MainThread<'_>, element: NodeRef, arriving: Option<(u64, u32)>) {
        self.publish_selector_features(main_thread, element, arriving);
        if self.rows.len() >= ROWS_PER_BLOCK {
            self.finish_block(main_thread);
        }
    }
}

pub(super) fn record_hover(host: &DocumentHost, document: NodeRef, target: Option<StyleNodeID>) {
    if !super::hover_lane::style_engine_request_hover(host, target.map_or(0, StyleNodeID::raw)) {
        return;
    }
    host.engine_memo()
        .arrivals
        .request_frame_for_first_recorded_input(host, document, false);
}

fn needs_preparation_for_style_computation(element: NodeRef) -> bool {
    let class = element.class_id();
    if class.is_a(NodeClassId::HTMLImageElement) || class.is_a(NodeClassId::SVGUseElement) {
        let mut facts = FfiElementArrivalFacts::default();
        // SAFETY: The element is live, and the call interns no custom state.
        unsafe {
            web_css_element_arrival_facts(
                element.cell(),
                ARRIVAL_ASKS_NEEDS_PREPARATION_ONLY,
                &mut facts,
                push_custom_state,
                core::ptr::null_mut(),
            );
        }
        return facts.answers & ARRIVAL_ANSWERS_NEEDS_PREPARATION != 0;
    }
    class.is_a(NodeClassId::HTMLDetailsElement)
}

fn note_element_awaiting_preparation(host: &DocumentHost, element: NodeRef) {
    if needs_preparation_for_style_computation(element)
        && let Some(node) = element.style_node_id()
    {
        host.engine_memo().initial_features.note_awaiting_preparation(node);
    }
}

fn defer_element_initial_features(host: &DocumentHost, element: NodeRef) {
    let core = element.element_core().expect("the node is an element");
    core.set_flag(ELEMENT_INITIAL_STYLE_FEATURES_PENDING, true);
    let node = element.style_node_id().expect("a deferred element has an identity");
    host.engine_memo().initial_features.deferred.borrow_mut().push(node);
    note_element_awaiting_preparation(host, element);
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
    host.engine_memo()
        .arrivals
        .request_frame_for_first_recorded_input(host, document, true);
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
    host.engine_memo()
        .arrivals
        .request_frame_for_first_recorded_input(host, element.document(), true);
    let element = element.read(main_thread).as_element().expect("the node is an element");
    dom_inputs::stage_element_relinked(host, element, assigned_slot, old_assigned_slot, None);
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
fn republish_assigned_slots_of(main_thread: &mut MainThread<'_>, nodes: &RootedNodes<'_>) {
    with_rooted_nodes(main_thread, |main_thread, slot_list| {
        let mut seen = HashSet::new();
        for index in 0..nodes.len() {
            let node = nodes.get(index);
            if let Some(slot) = node.assigned_slot() {
                assign_slottables_if_needed(main_thread, slot);
                if seen.insert(slot.pointer()) {
                    slot_list.push(slot);
                }
            }
            if node.class_id().is_a(NodeClassId::HTMLSlotElement) && seen.insert(node.pointer()) {
                slot_list.push(node);
            }
        }
        for index in 0..slot_list.len() {
            super::slot_assignment::record_slot_assignment_changed(main_thread, slot_list.get(index));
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
                let (asked_nodes, asked_count) = match &publication {
                    Some(publication) => (
                        publication.asked_their_language.as_slice().as_ptr(),
                        publication.asked_their_language.len(),
                    ),
                    None => (core::ptr::null(), 0),
                };
                let finished_roots = if took_in_roots { roots.as_slice() } else { &[] };
                // SAFETY: The document is live, and the lists root the nodes.
                unsafe {
                    web_css_finish_subtree_arrivals(
                        document.cell(),
                        finished_roots.as_ptr(),
                        finished_roots.len(),
                        asked_nodes,
                        asked_count,
                        publishes,
                        true,
                    );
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
        with_rooted_nodes(main_thread, |main_thread, texts| {
            with_rooted_nodes(main_thread, |main_thread, dom_order| {
                with_rooted_nodes(main_thread, |main_thread, slottables_identified_earlier| {
                    let mut collected = Collected {
                        arrivals: arrival_list,
                        tree_scopes: Vec::new(),
                        texts,
                        dom_order,
                        slottables_identified_earlier,
                        element_count: 0,
                    };
                    for (index, &children_wait) in children_wait.iter().enumerate() {
                        let root = roots.get(index);
                        ensure_dom_order_parent_identity(host, root.parent());
                        let scope = host.engine_memo().style_nodes.tree_scope_of(root.root());
                        if children_wait {
                            collected.collect(main_thread, root, scope);
                            arrivals::set(root, CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT, true);
                        } else {
                            collected.collect_subtree(main_thread, host, root, scope);
                        }
                    }
                    let Collected {
                        arrivals: arrival_list,
                        tree_scopes,
                        texts,
                        dom_order,
                        slottables_identified_earlier,
                        element_count,
                    } = collected;

                    match publication.as_deref_mut() {
                        Some(publication) => publication.begin(arrival_list.as_slice()),
                        // SAFETY: The document is live, and the list roots the nodes.
                        None => unsafe {
                            web_css_begin_subtree_arrivals(
                                document.cell(),
                                arrival_list.as_slice().as_ptr(),
                                arrival_list.len(),
                                false,
                            );
                        },
                    }

                    if !texts.is_empty() {
                        let identities = mint(host, true, texts.len());
                        let mut text_arrivals = Vec::with_capacity(texts.len());
                        for (index, &raw) in identities.iter().enumerate() {
                            let text = texts.get(index);
                            let style_node = StyleNodeID::from_raw(raw).expect("a minted identity");
                            set_text_style_node_id(host, text, style_node);
                            register(host, style_node, text);
                            let root = text.root();
                            text_arrivals.push(ArrivingText {
                                text,
                                node: style_node,
                                is_in_user_agent_shadow_tree: root.is_shadow_root()
                                    && root.is_user_agent_internal_shadow_root(),
                                is_password_input: text.is_password_input_text(),
                            });
                        }
                        // The text nodes of the subtrees take their places in the engine in one write.
                        dom_inputs::stage_text_arrivals(host, main_thread, &text_arrivals);
                    }

                    if !arrival_list.is_empty() {
                        let identities = mint(host, false, arrival_list.len());
                        let mut next_element_identity = 0;
                        let mut next_shadow_root_identity = element_count;
                        for (index, &tree_scope) in tree_scopes.iter().enumerate() {
                            if index + NODES_AHEAD < arrival_list.len() {
                                prefetch_node(arrival_list.get(index + NODES_AHEAD));
                            }
                            let node = arrival_list.get(index);
                            if node.is_element() {
                                let style_node = StyleNodeID::from_raw(identities[next_element_identity])
                                    .expect("a minted identity");
                                next_element_identity += 1;
                                let size_container_facts = set_element_style_node_id(node, style_node);
                                register(host, style_node, node);
                                let class = node.class_id();
                                if class.is_a(NodeClassId::HTMLTableCellElement)
                                    || class.is_a(NodeClassId::HTMLTableColElement)
                                {
                                    table::publish_spans(main_thread, node);
                                }
                                if class.is_a(NodeClassId::HTMLFrameSetElement) {
                                    frameset::publish_layout_data(main_thread, node);
                                }
                                if size_container_facts != 0 {
                                    // SAFETY: The values are plain.
                                    unsafe {
                                        boundary::set_element_size_container_query_facts(
                                            host,
                                            style_node.raw(),
                                            size_container_facts & SIZE_CONTAINER_IS_QUERIED != 0,
                                            size_container_facts & SIZE_CONTAINER_DEPENDENT != 0,
                                        );
                                    }
                                }
                            } else {
                                let style_node = StyleNodeID::from_raw(identities[next_shadow_root_identity])
                                    .expect("a minted identity");
                                next_shadow_root_identity += 1;
                                set_shadow_root_style_node_id(host, node, style_node);
                                register(host, style_node, node);
                                set_tree_scope_root(host, tree_scope, style_node);
                            }
                        }

                        // The elements of the subtrees arrive in the engine's tree in one write, each standing in no
                        // tree before.
                        let mut arriving_elements = Vec::new();
                        for index in 0..arrival_list.len() {
                            prefetch_publication_ahead(index, arrival_list.len(), |index| {
                                Some(arrival_list.get(index))
                            });
                            let element = arrival_list.get(index);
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
                                    note_element_awaiting_preparation(host, element);
                                    publication.publish_arrival(
                                        main_thread,
                                        element,
                                        Some((unique_node_id, assigned_slot)),
                                    );
                                }
                                _ => {
                                    arriving_elements.push((element, unique_node_id, assigned_slot));
                                    defer_element_initial_features(host, element);
                                }
                            }
                        }
                        if let Some(publication) = &mut publication {
                            publication.finish_block(main_thread);
                        }
                        record_element_arrivals(main_thread, host, document, &arriving_elements);
                        for index in 0..slottables_identified_earlier.len() {
                            record_element_assigned_slot_changed(
                                main_thread,
                                slottables_identified_earlier.get(index),
                                None,
                            );
                        }
                    }

                    if dom_order.is_empty() {
                        return false;
                    }
                    dom_inputs::link_nodes_in_dom_order(host, main_thread, dom_order.as_slice());

                    republish_assigned_slots_of(main_thread, dom_order);

                    // What the insertion steps publish about a node under its identity waited for the identity.
                    // SAFETY: The document is live, and the list roots the nodes.
                    unsafe {
                        web_css_publish_dom_paint_facts_of_arrivals(
                            document.cell(),
                            dom_order.as_slice().as_ptr(),
                            dom_order.len(),
                        );
                    }

                    // The top layer is published whole, naming only the members that have arrived.
                    if arrival_list.as_slice().iter().any(|node| {
                        node.element_core()
                            .is_some_and(|core| core.extra_flags() & ELEMENT_EXTRA_IN_TOP_LAYER != 0)
                    }) {
                        record_top_layer_changed(document);
                    }
                    true
                })
            })
        })
    })
}

/// Publishes the initial features of the elements whose arrivals were submitted without them. An inserted subtree takes
/// its identities before its insertion steps mark its nodes connected, so a step that submits the recorded input on
/// the way finds the elements after it unconnected: their features wait for the next submit.
fn publish_pending_element_features(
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
                publication.begin(&[]);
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
                        defer_element_initial_features(host, element);
                        continue;
                    }
                    core.set_flag(ELEMENT_INITIAL_STYLE_FEATURES_PENDING, false);
                    if identified_host(&element).is_some() {
                        publication.publish_arrival(main_thread, element, None);
                    }
                }
                publication.finish_block(main_thread);
                // SAFETY: The document is live, and the list roots the nodes.
                unsafe {
                    web_css_finish_subtree_arrivals(
                        document.cell(),
                        core::ptr::null(),
                        0,
                        publication.asked_their_language.as_slice().as_ptr(),
                        publication.asked_their_language.len(),
                        true,
                        false,
                    );
                }
            });
        });
    });
}

crate::stage::main_thread_ffi_entries!(without_host);

/// Publishes the initial features of the elements of `document`, the document of `host`, whose arrivals were submitted
/// without them, under `read`.
///
/// # Safety
///
/// `host` must be the live host of `document`, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_publish_pending_element_features(
    host: &DocumentHost,
    document: &NodeCell,
    read: &BegunRead,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    publish_pending_element_features(&mut main_thread, host, document, read);
}

/// Whether elements of the document of `host` wait for their initial features or to be prepared for their style
/// computation.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_has_elements_awaiting_initial_style_work(host: &DocumentHost) -> bool {
    !host.engine_memo().initial_features.is_empty()
}

/// Has the element whose identity is `style_node`, which needs it, prepared for its style computation.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_note_element_awaiting_preparation(host: &DocumentHost, style_node: u32) {
    if let Some(style_node) = StyleNodeID::from_raw(style_node) {
        host.engine_memo()
            .initial_features
            .note_awaiting_preparation(style_node);
    }
}

/// Hands `append` each identity of an element of the document of `host` that waits to be prepared for its style
/// computation, and forgets them.
///
/// # Safety
///
/// `append` must be callable with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_take_elements_awaiting_preparation(
    host: &DocumentHost,
    context: *mut c_void,
    append: unsafe extern "C" fn(context: *mut c_void, style_node: u32),
) {
    for node in host.engine_memo().initial_features.take_awaiting_preparation() {
        // SAFETY: Guaranteed by the caller.
        unsafe { append(context, node.raw()) };
    }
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
///
/// # Safety
///
/// `shadow_root` must be a live shadow root.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_shadow_root_connected(shadow_root: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (_, shadow_root) = unsafe { main_thread_and_node(shadow_root) };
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

/// See [`identity_of_shadow_root`].
///
/// # Safety
///
/// `shadow_root` must be a live shadow root of the document of `host`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_identify_shadow_root(host: &DocumentHost, shadow_root: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let (_, shadow_root) = unsafe { main_thread_and_node(shadow_root) };
    identity_of_shadow_root(host, shadow_root)
}

/// See [`record_element_assigned_slot_changed`].
///
/// # Safety
///
/// `element` must be a live element, and `old_slot` a live slot or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_element_assigned_slot_changed(
    element: &NodeCell,
    old_slot: Option<&NodeCell>,
) {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: Guaranteed by the caller.
    let old_slot = old_slot.map(|slot| unsafe { NodeRef::from_cell(slot, &main_thread) });
    record_element_assigned_slot_changed(&main_thread, element, old_slot);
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
