/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The nodes that connected to a document without taking a style node identity yet, which the document host keeps
//! track of until a take-in gives them their identities.
//!
//! A node that connects takes no identity at once. Script often inserts markup and replaces it again before anything
//! reads style, and a node nothing observes then costs the engine nothing: its subtree is marked as waiting to arrive,
//! and the take-in gives it its identity once something observes the engine. Every connected node without an identity
//! has a shadow-including inclusive ancestor marked as waiting, and every ancestor above that one is marked as having a
//! waiting descendant, which is the path the take-in walks down.
//!
//! An element in a display:none subtree can arrive alone, its children waiting below it, for as long as nothing they
//! could carry reaches the anchor of a `:has()` argument. What an arrival has to carry for that is the document's
//! relational arrival keys.

use crate::dom::entry_node::EntryNode;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

use super::RelationalArrivalKeys;
use super::boundary::StyleChange;
use super::document_style::is_in_style_stabilization_epoch;
use super::engine_calls::{mint_style_nodes, style_engine_has_recorded_input, with_engine};
use super::host_atoms;
use super::input_types::StateFact;
use super::pipeline::projection::StructuralFlags;
use super::sheet_input::{host_of, join_deferred_style_change_event_to_next_update};
use super::style_computer::record_published_style_to_recompute;
use super::{element_parts, language_inputs};
use crate::css::selector::PseudoElementType;
use crate::dom::element_core::ELEMENT_EXTRA_IN_TOP_LAYER;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{
    CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, CPP_NODE_STYLE_ARRIVAL_PENDING,
    DOCUMENT_STYLE_NOTES_ARRIVALS_WITHOUT_WAITING_CHILDREN,
};
use crate::dom::node_directory::unique_id;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_before;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::weak_node::WeakNode;
use crate::html::directionality::has_auto_directionality;
use crate::layout::tree_update_marks::render_state_clear_layout_tree_update_marks;
use crate::render_state::{ArenaChange, BegunRead, DocumentHost};
use crate::stage::MainThread;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Has the page of `document` render a frame that updates it.
    fn web_css_request_frame(document: &NodeCell);
}

fn request_frame(document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_css_request_frame(document.cell()) };
}

/// Asks for a frame where `document`, the document of `host`, records its first input since its last style update.
///
/// Recording input gives the next rendering update style work to do, but touches no layout tree and no paintable, so
/// nothing else asks the page for a frame. On a quiet document a change made from a timer would otherwise sit unflushed
/// indefinitely, and a transition it should start would not run until something unrelated woke the rendering loop. Only
/// the first input needs the poke: the frame it schedules flushes everything recorded before it runs.
pub(crate) fn request_frame_for_first_recorded_input(host: &DocumentHost, document: NodeRef) {
    if !style_engine_has_recorded_input(host) {
        request_frame(document);
    }
}

/// As [`request_frame_for_first_recorded_input`], for input that the transaction a geometry read deferred cannot be told
/// apart from once it is recorded.
/// NB: Recording input does not run that transaction, as this can be in the middle of a change to a tree, and its style
///     update can run script. Code about to make a change runs flush_deferred_style_change_event() first. Where none did,
///     the next style update takes the transaction in together with this input.
pub(crate) fn request_frame_for_first_non_replayable_input(host: &DocumentHost, document: NodeRef) {
    join_deferred_style_change_event_to_next_update(document);
    request_frame_for_first_recorded_input(host, document);
}

/// As [`request_frame_for_first_recorded_input`], once `document` staged its first input since its last style update.
/// An arrival that waits has asked for a frame already.
pub(crate) fn request_frame_for_staged_first_input(document: NodeRef) {
    if !host_of(document).engine_memo().arrivals.has_pending() {
        request_frame(document);
    }
}

/// How a take-in treats the children of an element that arrives in a display:none subtree. They have no boxes, and their
/// styles serve only a read of them or the subtree's reveal. Where nothing outside the subtree can observe them either,
/// the element may arrive alone and leave its children waiting, until the subtree is revealed, a `:has()` argument could
/// reach them, or the caller is one that names them.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HiddenChildArrivals {
    /// They arrive with the element.
    TakeIn,
    /// They wait below it where nothing they carry could reach the anchor of a `:has()` argument.
    MayWait,
}

/// When more than this many nodes are pending, their parents are listed in their place. Sorting the nodes in tree order
/// takes comparisons that can each walk an entire sibling list.
const MAX_SORTED_ARRIVALS: usize = 4;

/// When the parents listed are more than this many, follow the marks from the document.
const MAX_LISTED_PARENTS: usize = 4096;

/// Where the nodes marked since the last take-in are.
enum ListedArrivals {
    /// The nodes marked, at most [`MAX_SORTED_ARRIVALS`].
    Nodes(Vec<WeakNode>),
    /// The parents of the nodes marked, each listed once for the nodes marked under it in a row.
    ///
    /// NB: A node keeps its parent while it is pending: a move takes in the pending arrivals before it, and a node that
    ///     left is marked anew where it is inserted again.
    Parents(Vec<WeakNode>),
    /// A mark is missing, so the marks have to be followed from the document.
    Unlisted,
}

impl Default for ListedArrivals {
    fn default() -> Self {
        Self::Nodes(Vec::new())
    }
}

impl ListedArrivals {
    fn list(&mut self, node: NodeRef) {
        if let Self::Nodes(nodes) = self {
            if nodes.len() == MAX_SORTED_ARRIVALS {
                nodes.retain(|listed| listed.get().is_some_and(is_pending));
            }
            if nodes.len() < MAX_SORTED_ARRIVALS {
                nodes.push(WeakNode::new(node));
                return;
            }
            let nodes = std::mem::replace(self, Self::Parents(Vec::new()));
            for node in nodes.pending_nodes() {
                self.list_parent_of(node);
            }
        }
        self.list_parent_of(node);
    }

    fn list_parent_of(&mut self, node: NodeRef) {
        let Self::Parents(parents) = self else {
            return;
        };
        let Some(parent) = node.parent() else {
            *self = Self::Unlisted;
            return;
        };
        if parents.last().and_then(WeakNode::get) == Some(parent) {
            return;
        }
        if parents.len() == MAX_LISTED_PARENTS {
            *self = Self::Unlisted;
            return;
        }
        parents.push(WeakNode::new(parent));
    }

    /// The nodes listed themselves that are still pending.
    fn pending_nodes(&self) -> impl Iterator<Item = NodeRef> + '_ {
        let nodes = match self {
            Self::Nodes(nodes) => nodes.as_slice(),
            Self::Parents(_) | Self::Unlisted => &[],
        };
        nodes.iter().filter_map(WeakNode::get).filter(|&node| is_pending(node))
    }

    /// The parents listed that are still connected. The nodes marked under one may have left it since.
    fn connected_parents(&self) -> impl Iterator<Item = NodeRef> + '_ {
        let parents = match self {
            Self::Parents(parents) => parents.as_slice(),
            Self::Nodes(_) | Self::Unlisted => &[],
        };
        parents
            .iter()
            .filter_map(WeakNode::get)
            .filter(|parent| parent.is_connected())
    }
}

fn is_pending(node: NodeRef) -> bool {
    node.is_connected() && has(node, CPP_NODE_STYLE_ARRIVAL_PENDING)
}

#[derive(Default)]
pub(crate) struct Arrivals {
    /// The arrivals noted since the last take-in. Nodes that waited and left the tree again are counted too.
    pending: Cell<usize>,
    /// The nodes marked since the last take-in. Also lets reads in other parts of the tree leave the
    /// arrivals pending.
    listed: RefCell<ListedArrivals>,
    /// The keys as the engine last said, which may have moved since.
    keys_version: Cell<u64>,
    keys: RefCell<Arc<RelationalArrivalKeys>>,
    /// The keys the children waiting in display:none subtrees were last found to carry none of.
    waiting_children_checked_against_keys_version: Cell<Option<u64>>,
    /// Whether children waited in a display:none subtree as of the last take-in that looked at them, or were released
    /// since.
    may_have_waiting_children: Cell<bool>,
    /// NB: Publication can bring another document up to date, as an SVG image's for its natural size, whose own take-in
    ///     this says nothing about.
    taking_in: Cell<bool>,
}

impl Arrivals {
    /// libweb_rust reads from the document whether a connecting node that waits to arrive with its parent element needs
    /// an arrival of its own recorded, see dom::node::insertion_steps().
    fn publish(&self, document: NodeRef) {
        document.document_core().set_rust_style_flag(
            DOCUMENT_STYLE_NOTES_ARRIVALS_WITHOUT_WAITING_CHILDREN,
            self.pending.get() > 0 && !self.may_have_waiting_children.get(),
        );
    }

    /// Nodes that connected without taking an identity yet count as recorded input: they arrive when the input is next
    /// submitted, where the transaction a geometry read deferred must not be waiting.
    fn note_pending(&self, host: &DocumentHost, document: NodeRef) {
        request_frame_for_first_non_replayable_input(host, document);
        self.pending.set(self.pending.get() + 1);
        self.publish(document);
    }

    /// Children that wait to arrive in a display:none subtree may have to arrive now. Nothing is recorded until the
    /// input is next submitted, so this can be noted while a style update applies its reactions.
    fn note_waiting_arrivals_may_arrive(&self, host: &DocumentHost, document: NodeRef) {
        request_frame_for_first_recorded_input(host, document);
        self.pending.set(self.pending.get() + 1);
        self.publish(document);
    }

    fn set_may_have_waiting_children(&self, document: NodeRef, value: bool) {
        self.may_have_waiting_children.set(value);
        self.publish(document);
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.pending.get() > 0
    }

    fn last_keys(&self) -> Arc<RelationalArrivalKeys> {
        Arc::clone(&self.keys.borrow())
    }

    /// The version of the keys the engine says now, which it remembers as the last keys.
    fn current_keys_version(&self, host: &DocumentHost, read: &BegunRead) -> u64 {
        let (version, keys) = host.known_relational_arrival_keys().unwrap_or_else(|| {
            with_engine(read, host, |engine| {
                engine.resolve_relational_arrival_keys();
                (
                    engine.relational_arrival_keys_version(),
                    Arc::clone(engine.relational_arrival_keys()),
                )
            })
        });
        if version != self.keys_version.get() {
            self.keys_version.set(version);
            *self.keys.borrow_mut() = keys;
        }
        version
    }
}

/// Queues `change`, an input that the DOM of `document` alone does not give again, for the style engine behind `host`, and
/// asks for a frame that takes it in.
pub(crate) fn queue_change_of_document(host: &DocumentHost, document: NodeRef, change: StyleChange) {
    request_frame_for_first_non_replayable_input(host, document);
    host.queue_change(ArenaChange::Style(change));
}

/// The host of the document whose style engine tracks `node`, where it does.
fn tracking_host(node: &NodeRef) -> Option<&DocumentHost> {
    if !node.is_connected() {
        return None;
    }
    node.document_core().style_engine_host()
}

fn has(node: NodeRef, flag: u8) -> bool {
    node.cpp_flags().has(flag)
}

pub(super) fn set(node: NodeRef, flag: u8, value: bool) {
    node.cpp_flags().set(flag, value);
}

pub(crate) fn has_associated_animations(element: NodeRef) -> bool {
    element
        .element_animations()
        .is_some_and(|animations| !animations.associated().is_empty())
}

/// NB: The path is marked all the way up: a take-in that finds the subtrees among the nodes listed clears only the
///     paths to them, and may leave the mark of a subtree that left on an element below a path it cleared.
fn mark_style_arrival_pending(host: &DocumentHost, node: NodeRef) {
    let arrivals = &host.engine_memo().arrivals;
    arrivals.note_pending(host, node.document());
    arrivals.listed.borrow_mut().list(node);
    set(node, CPP_NODE_STYLE_ARRIVAL_PENDING, true);
    let mut ancestor = node.parent_or_shadow_host();
    while let Some(current) = ancestor {
        if has(current, CPP_NODE_STYLE_ARRIVAL_PENDING) {
            break;
        }
        set(current, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, true);
        ancestor = current.parent_or_shadow_host();
    }
}

/// Whether a subtree already waiting to arrive holds the node, or the children of an element in a display:none subtree
/// that wait do. An element without an identity is always in one or the other. Where `find_holder`, the walk goes on to
/// the nearest element with an identity, and answers it too if that element's children wait.
fn waits_to_arrive_with_an_ancestor(node: NodeRef, find_holder: bool) -> (bool, Option<NodeRef>) {
    let mut waits = false;
    let mut ancestor = node.parent_or_shadow_host();
    while let Some(current) = ancestor {
        let is_element = current.is_element();
        if is_element && current.style_node_id().is_some() {
            if !has(current, CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT) {
                return (waits, None);
            }
            return (true, find_holder.then_some(current));
        }
        if is_element || has(current, CPP_NODE_STYLE_ARRIVAL_PENDING) {
            waits = true;
            if !find_holder {
                return (true, None);
            }
        } else if !current.is_shadow_root() {
            return (waits, None);
        }
        ancestor = current.parent_or_shadow_host();
    }
    (waits, None)
}

/// The element that arrived alone in a display:none subtree whose waiting children the node is, or is inside of.
fn element_whose_waiting_children_hold(node: NodeRef) -> Option<NodeRef> {
    waits_to_arrive_with_an_ancestor(node, true).1
}

/// Whether the name whose raw identity is `raw` answers to one of the keys. Tag and attribute names are keyed folded,
/// as are IDs and classes in quirks mode, and folding a name that is folded already allocates nothing.
fn name_answers_to_keys(raw: usize, folds: bool, keys: &RelationalArrivalKeys) -> bool {
    if keys.has_name(raw) {
        return true;
    }
    if !folds {
        return false;
    }
    // SAFETY: The raw identity is that of a name a live element holds.
    let folded = unsafe { host_atoms::fold_id_or_class(raw, true) };
    folded.is_some_and(|folded| keys.has_name(folded.raw_identity()))
}

/// Whether an element can wait to arrive below one in a display:none subtree. A `:has()` argument could reach its anchor
/// through the element's keys, and an element that is an SVG element, a style sheet's owner, a slot, a shadow host or in
/// the top layer has an effect beyond its subtree, or a place in the engine's tree other than its parent's child, even
/// while it is hidden. An animated element keeps its style while hidden.
fn element_can_wait_to_arrive(main_thread: &MainThread<'_>, element: NodeRef, keys: &RelationalArrivalKeys) -> bool {
    note_unpublished_inline_style_that_may_follow_scrolling(main_thread, element);
    let class = element.class_id();
    if keys.reached_by_any_arrival
        || class.is_a(NodeClassId::SVGElement)
        || class.is_a(NodeClassId::HTMLStyleElement)
        || class.is_a(NodeClassId::HTMLLinkElement)
        || class.is_a(NodeClassId::HTMLSlotElement)
        || element.shadow_root().is_some()
        || element
            .element_core()
            .is_some_and(|core| core.extra_flags() & ELEMENT_EXTRA_IN_TOP_LAYER != 0)
        || has_associated_animations(element)
    {
        return false;
    }
    if !keys.names.is_empty() {
        let folds_ids_and_classes = element.document_core().in_quirks_mode();
        let view = element.read(main_thread).as_element().expect("the node is an element");
        if name_answers_to_keys(view.local_name().raw_identity(), true, keys)
            || view
                .id()
                .is_some_and(|id| name_answers_to_keys(id.raw_identity(), folds_ids_and_classes, keys))
            || view
                .classes()
                .iter()
                .any(|class| name_answers_to_keys(class.raw_identity(), folds_ids_and_classes, keys))
            || view
                .attributes()
                .iter()
                .any(|attribute| name_answers_to_keys(attribute.name().local_name().raw_identity(), true, keys))
        {
            return false;
        }
    }
    !keys.states.iter().any(|&fact| {
        crate::css::element_states::element_matches_state(main_thread, element, StateFact::ALL[usize::from(fact)])
    })
}

/// The children that waited become subtrees waiting to arrive like any other. Whoever releases them outside of a take-in
/// notes that they arrive as the input is next submitted.
fn release_waiting_children(arrivals: &Arrivals, element: NodeRef) {
    *arrivals.listed.borrow_mut() = ListedArrivals::Unlisted;
    set(element, CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT, false);
    set(element, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, true);
    if let Some(shadow_root) = element.shadow_root() {
        set(shadow_root, CPP_NODE_STYLE_ARRIVAL_PENDING, true);
    }
    let mut child = element.first_child();
    while let Some(current) = child {
        if current.is_element() || current.class_id().is_a(NodeClassId::Text) {
            set(current, CPP_NODE_STYLE_ARRIVAL_PENDING, true);
        }
        child = current.next_sibling();
    }
}

/// Children that waited may have to arrive as the input is next submitted. A style update or a take-in only notes it.
/// Script records it as it records an insertion, which the transaction a geometry read deferred must not be waiting for.
fn note_waiting_children_may_arrive(host: &DocumentHost, document: NodeRef) {
    let arrivals = &host.engine_memo().arrivals;
    if arrivals.taking_in.get() || is_in_style_stabilization_epoch(document) {
        arrivals.note_waiting_arrivals_may_arrive(host, document);
    } else {
        arrivals.note_pending(host, document);
    }
}

/// Releases the waiting children outside of a take-in, which they arrive at as the input is next submitted.
fn release_waiting_children_until_submitted(host: &DocumentHost, element: NodeRef) {
    release_waiting_children(&host.engine_memo().arrivals, element);
    note_waiting_children_may_arrive(host, element.document());
}

pub(super) fn release_waiting_children_holding(host: &DocumentHost, node: NodeRef) {
    if let Some(holder) = element_whose_waiting_children_hold(node) {
        release_waiting_children_until_submitted(host, holder);
    }
}

/// What joins children that wait in a display:none subtree is looked at as it connects, against the keys they were last
/// looked at against: keys that moved since have them all looked at again anyway. Only a document where children may
/// wait walks past the nearest node waiting to arrive to look for them.
fn record_node_connected(main_thread: &MainThread<'_>, host: &DocumentHost, node: NodeRef) {
    let arrivals = &host.engine_memo().arrivals;
    let (waits, holder) = waits_to_arrive_with_an_ancestor(node, arrivals.may_have_waiting_children.get());
    if !waits {
        mark_style_arrival_pending(host, node);
        return;
    }
    let Some(holder) = holder else {
        arrivals.note_pending(host, node.document());
        return;
    };
    if node.is_element() && !element_can_wait_to_arrive(main_thread, node, &arrivals.last_keys()) {
        release_waiting_children_until_submitted(host, holder);
    }
}

/// The element's own display does not hide its children from selectors its siblings match,
/// such as `:empty + *`, so start at its parent.
fn has_ancestor_likely_to_stay_hidden(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    use crate::css::display::FfiDisplay;
    use crate::css::property_metadata::property_id;
    use crate::css::style_value::StyleValueData;

    let mut ancestor = element.parent_or_shadow_host();
    while let Some(current) = ancestor {
        if let Some(view) = current.read(main_thread).as_element()
            && let Some(style) = view.installed_style()
            && style.computed_values().display().is_none()
        {
            if has_associated_animations(current) {
                return false;
            }
            // OPTIMIZATION: If an inline display change may reveal this subtree, style the children
            //               while we still know which parents share a style.
            if !style.rare().table_flags.is_important(property_id::DISPLAY)
                && let Some(block) = crate::dom::element::inline_style_declarations(main_thread, current)
            {
                return !block.properties().iter().any(|declaration| {
                    declaration.property_id == property_id::DISPLAY
                        && matches!(&**declaration.value, StyleValueData::Display { raw } if *raw != FfiDisplay::none().encoded())
                });
            }
            return true;
        }
        ancestor = current.parent_or_shadow_host();
    }
    false
}

/// Whether `steps` hold for every shadow-including descendant of `node`, in shadow-including tree order, stopping at
/// the first that they do not hold for.
fn all_shadow_including_descendants(node: NodeRef, steps: &mut impl FnMut(NodeRef) -> bool) -> bool {
    if let Some(shadow_root) = node.shadow_root()
        && !(steps(shadow_root) && all_shadow_including_descendants(shadow_root, steps))
    {
        return false;
    }
    let mut child = node.first_child();
    while let Some(current) = child {
        if !(steps(current) && all_shadow_including_descendants(current, steps)) {
            return false;
        }
        child = current.next_sibling();
    }
    true
}

fn descendants_can_wait_to_arrive(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    keys: &RelationalArrivalKeys,
) -> bool {
    element.associated_animation_count_in_subtree().get() == 0
        && all_shadow_including_descendants(element, &mut |node| {
            !node.is_element() || element_can_wait_to_arrive(main_thread, node, keys)
        })
}

/// Decides, along one take-in, which elements arrive alone in a display:none subtree, their children waiting.
struct HiddenChildArrivalDecision<'a> {
    host: &'a DocumentHost,
    read: &'a BegunRead,
    may_wait: bool,
    keys: Option<(u64, Arc<RelationalArrivalKeys>)>,
}

impl HiddenChildArrivalDecision<'_> {
    fn keys(&mut self) -> &(u64, Arc<RelationalArrivalKeys>) {
        self.keys.get_or_insert_with(|| {
            let arrivals = &self.host.engine_memo().arrivals;
            (
                arrivals.current_keys_version(self.host, self.read),
                arrivals.last_keys(),
            )
        })
    }

    fn finish(self) {
        if let Some((version, _)) = self.keys {
            self.host
                .engine_memo()
                .arrivals
                .waiting_children_checked_against_keys_version
                .set(Some(version));
        }
    }

    fn children_of_arrival_can_wait(&mut self, main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
        if !node.is_element()
            || !self.may_wait
            || node.first_child().is_none()
            || node.shadow_root().is_some()
            || node.class_id().is_a(NodeClassId::HTMLSlotElement)
            || !has_ancestor_likely_to_stay_hidden(main_thread, node)
        {
            return false;
        }
        let keys = Arc::clone(&self.keys().1);
        descendants_can_wait_to_arrive(main_thread, node, &keys)
    }

    fn waiting_children_can_go_on_waiting(&mut self, main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
        if !self.may_wait
            || element.shadow_root().is_some()
            || !has_ancestor_likely_to_stay_hidden(main_thread, element)
        {
            return false;
        }
        // The children were looked at against these keys, as was whatever joined them or changed a name or state of
        // theirs since.
        let (version, keys) = self.keys().clone();
        let arrivals = &self.host.engine_memo().arrivals;
        if arrivals.waiting_children_checked_against_keys_version.get() == Some(version) {
            return true;
        }
        descendants_can_wait_to_arrive(main_thread, element, &keys)
    }
}

/// The subtrees waiting to arrive, in tree order, and whether the children of each wait.
struct PendingArrivalRoots<'a, 'b> {
    nodes: &'a mut RootedNodes<'b>,
    children_wait: Vec<bool>,
}

impl PendingArrivalRoots<'_, '_> {
    fn push(&mut self, node: NodeRef, children_wait: bool) {
        self.nodes.push(node);
        self.children_wait.push(children_wait);
    }
}

/// The subtrees waiting to arrive, in tree order, found along the marks their ancestors carry, and whether anything
/// still waits below the node once they arrive. The marks are cleared on the way, and kept on the path to children
/// that go on waiting in a display:none subtree: a subtree that left the tree before this walk leaves marks behind that
/// nothing waits under.
fn collect_pending_style_arrival_roots(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    roots: &mut PendingArrivalRoots<'_, '_>,
    decision: &mut HiddenChildArrivalDecision<'_>,
) -> bool {
    let mut waits_below = false;
    if let Some(shadow_root) = node.shadow_root() {
        waits_below |= collect_pending_style_arrival_roots_of_child(main_thread, shadow_root, roots, decision);
    }
    let mut child = node.first_child();
    while let Some(current) = child {
        waits_below |= collect_pending_style_arrival_roots_of_child(main_thread, current, roots, decision);
        child = current.next_sibling();
    }
    set(node, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, waits_below);
    waits_below
}

/// The subtrees waiting to arrive at or below `child`, a child or shadow root of a node on the path the walk of
/// [`collect_pending_style_arrival_roots`] follows, and whether anything still waits below it once they arrive.
fn collect_pending_style_arrival_roots_of_child(
    main_thread: &mut MainThread<'_>,
    child: NodeRef,
    roots: &mut PendingArrivalRoots<'_, '_>,
    decision: &mut HiddenChildArrivalDecision<'_>,
) -> bool {
    if child.is_element() && has(child, CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT) {
        if decision.waiting_children_can_go_on_waiting(main_thread, child) {
            return true;
        }
        release_waiting_children(&decision.host.engine_memo().arrivals, child);
    }
    if has(child, CPP_NODE_STYLE_ARRIVAL_PENDING) {
        let children_wait = decision.children_of_arrival_can_wait(main_thread, child);
        roots.push(child, children_wait);
        children_wait
    } else if has(child, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING) {
        collect_pending_style_arrival_roots(main_thread, child, roots, decision)
    } else {
        false
    }
}

/// The closest common ancestor, including either node, of two nodes in one tree.
fn common_ancestor(a: NodeRef, b: NodeRef) -> NodeRef {
    if a == b || a.is_document() {
        return a;
    }
    if b.is_document() {
        return b;
    }
    let depth_a = a.ancestors().count();
    let depth_b = b.ancestors().count();
    a.inclusive_ancestors()
        .skip(depth_a.saturating_sub(depth_b))
        .zip(b.inclusive_ancestors().skip(depth_b.saturating_sub(depth_a)))
        .find_map(|(a, b)| (a == b).then_some(a))
        .expect("the nodes are in the same tree")
}

/// Collect small batches in tree order. For larger batches, return the common
/// ancestor to walk instead. Start at the document for shadow tree order.
fn take_listed_arrival_roots(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    listed: &ListedArrivals,
    roots: &mut PendingArrivalRoots<'_, '_>,
    decision: &mut HiddenChildArrivalDecision<'_>,
) -> Option<NodeRef> {
    let in_document = |node: &NodeRef| node.document() == document;
    match listed {
        ListedArrivals::Nodes(_) => {}
        ListedArrivals::Parents(_) => {
            return listed
                .connected_parents()
                .filter(in_document)
                .map(|parent| {
                    if parent.root().is_shadow_root() {
                        document
                    } else {
                        parent
                    }
                })
                .reduce(common_ancestor);
        }
        ListedArrivals::Unlisted => return Some(document),
    }

    // A NodeRef on the stack keeps the node alive.
    let mut found = [document; MAX_SORTED_ARRIVALS];
    let mut count = 0;
    for node in listed.pending_nodes().filter(in_document) {
        if node.root().is_shadow_root() {
            return Some(document);
        }
        // A node with a waiting ancestor arrives with that ancestor.
        if node
            .ancestors()
            .any(|ancestor| has(ancestor, CPP_NODE_STYLE_ARRIVAL_PENDING))
        {
            continue;
        }
        found[count] = node;
        count += 1;
    }
    let found = &mut found[..count];
    found.sort_unstable_by(|&a, &b| {
        if a == b {
            core::cmp::Ordering::Equal
        } else if is_before(a, b) {
            core::cmp::Ordering::Less
        } else {
            core::cmp::Ordering::Greater
        }
    });
    // The marks on the path to each subtree are cleared, and kept on the path to one whose children go on waiting.
    for equal_nodes in found.chunk_by(|a, b| a == b) {
        let node = equal_nodes[0];
        let children_wait = decision.children_of_arrival_can_wait(main_thread, node);
        roots.push(node, children_wait);
        for ancestor in node.ancestors() {
            if !has(ancestor, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING) {
                break;
            }
            set(ancestor, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, false);
        }
    }
    let mut any_waiting = false;
    for (&node, &waits) in roots.nodes.as_slice().iter().zip(&roots.children_wait) {
        if waits {
            any_waiting = true;
            for ancestor in node.ancestors() {
                set(ancestor, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, true);
            }
        }
    }
    decision
        .host
        .engine_memo()
        .arrivals
        .set_may_have_waiting_children(document, any_waiting);
    None
}

pub(super) fn take_in_pending_style_arrivals(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
    mut hidden_child_arrivals: HiddenChildArrivals,
    read: &BegunRead,
    publishes: bool,
) {
    let arrivals = &host.engine_memo().arrivals;
    if arrivals.taking_in.get() {
        return;
    }
    // Nodes that waited and left the tree again are counted too, and nothing is left of them to take in.
    let arrivals_were_noted = arrivals.pending.get() > 0;
    arrivals.pending.set(0);
    arrivals.publish(document);
    if !has(document, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING) {
        arrivals.listed.take();
        return;
    }
    if host.non_author_sheets().has_text_selectors.get() {
        hidden_child_arrivals = HiddenChildArrivals::TakeIn;
    }
    // Children that wait in a display:none subtree go on waiting until a node connects, something notes they may have
    // to arrive, or the keys they were looked at against move. Until then, the marks on the path to them lead to nothing
    // that has to arrive.
    if !arrivals_were_noted
        && hidden_child_arrivals == HiddenChildArrivals::MayWait
        && arrivals.waiting_children_checked_against_keys_version.get()
            == Some(arrivals.current_keys_version(host, read))
    {
        return;
    }
    // Only the arrivals of a tracked tree record which children wait.
    let tracks_tree = document.document_core().style_engine_host().is_some();
    if !tracks_tree {
        hidden_child_arrivals = HiddenChildArrivals::TakeIn;
    }
    arrivals.taking_in.set(true);
    with_rooted_nodes(main_thread, |main_thread, nodes| {
        let mut roots = PendingArrivalRoots {
            nodes,
            children_wait: Vec::new(),
        };
        let mut decision = HiddenChildArrivalDecision {
            host,
            read,
            may_wait: hidden_child_arrivals == HiddenChildArrivals::MayWait,
            keys: None,
        };
        let listed = arrivals.listed.take();
        let walk_from = if arrivals.may_have_waiting_children.get() {
            Some(document)
        } else {
            take_listed_arrival_roots(main_thread, document, &listed, &mut roots, &mut decision)
        };
        if let Some(root) = walk_from {
            let mut waits_below = collect_pending_style_arrival_roots(main_thread, root, &mut roots, &mut decision);
            // NB: The view transition tree hangs off the document element, but is no shadow-including descendant of
            //     it, and arrives after it. A node that waits in it starts the walk at the document, as a node of a
            //     shadow tree does.
            if root == document
                && let Some(tree_root) = crate::dom::view_transition_tree::view_transition_tree_root(document)
                && collect_pending_style_arrival_roots_of_child(main_thread, tree_root, &mut roots, &mut decision)
            {
                waits_below = true;
                set(document, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, true);
            }
            for ancestor in root.ancestors() {
                set(ancestor, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, waits_below);
            }
            arrivals.set_may_have_waiting_children(document, waits_below);
        }
        decision.finish();
        if !roots.children_wait.is_empty() && document.document_core().style_engine_host().is_some() {
            super::arrival_walk::record_subtree_arrivals(
                main_thread,
                host,
                document,
                roots.nodes,
                &roots.children_wait,
                publishes,
                read,
            );
        }
    });
    arrivals.taking_in.set(false);
}

/// Whether a take-in may find a subtree to take in: one connected since, or children waiting in a display:none subtree
/// that the keys they were looked at against moved for.
pub(super) fn subtree_arrivals_may_be_due(host: &DocumentHost, document: NodeRef, read: &BegunRead) -> bool {
    if !has(document, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING) {
        return false;
    }
    let arrivals = &host.engine_memo().arrivals;
    arrivals.pending.get() > 0
        || arrivals.waiting_children_checked_against_keys_version.get()
            != Some(arrivals.current_keys_version(host, read))
}

/// A rule a style update compiled can move the keys the waiting children were looked at against, and the children have
/// to be looked at again before the update ends.
pub(super) fn note_waiting_arrivals_if_keys_moved(host: &DocumentHost, document: NodeRef, read: &BegunRead) {
    let arrivals = &host.engine_memo().arrivals;
    if arrivals.may_have_waiting_children.get()
        && arrivals.waiting_children_checked_against_keys_version.get()
            != Some(arrivals.current_keys_version(host, read))
    {
        arrivals.note_waiting_arrivals_may_arrive(host, document);
    }
}

/// Whether no pending arrival in the document of `host` can affect the style of an element in the chain, given by its
/// elements' style nodes, nor an element waiting for its initial features or its preparation for style computation.
pub(super) fn pending_arrivals_cannot_affect_chain(host: &DocumentHost, read: &BegunRead, chain: &[u32]) -> bool {
    let arrivals = &host.engine_memo().arrivals;
    if host.non_author_sheets().has_text_selectors.get()
        || !host.engine_memo().initial_features.is_empty()
        || arrivals.may_have_waiting_children.get()
    {
        return false;
    }
    let chain_contains = |node: NodeRef| node.style_node_id().is_some_and(|id| chain.contains(&id.raw()));
    // NB: An arrival can change whether its parent is :empty, which a sibling combinator reads from the parent's
    //     following siblings and their subtrees.
    let mut parents_whose_emptiness_may_move_the_chain = Vec::new();
    let mut cannot_affect_chain_below = |parent: NodeRef| {
        // NB: The chain ends at the document element, so it does not tell whether that is what arrived.
        if parent.root().is_shadow_root() || !parent.is_element() || chain_contains(parent) {
            return false;
        }
        if parent
            .parent()
            .is_some_and(|grandparent| grandparent.is_element() && chain_contains(grandparent))
        {
            let Some(parent_id) = parent.style_node_id() else {
                return false;
            };
            parents_whose_emptiness_may_move_the_chain.push(parent_id);
        }
        true
    };
    let listed = arrivals.listed.borrow();
    if matches!(*listed, ListedArrivals::Unlisted)
        || !listed
            .pending_nodes()
            .all(|node| !chain_contains(node) && node.parent().is_some_and(&mut cannot_affect_chain_below))
        || !listed.connected_parents().all(&mut cannot_affect_chain_below)
    {
        return false;
    }
    parents_whose_emptiness_may_move_the_chain.is_empty()
        || !with_engine(read, host, |engine| {
            parents_whose_emptiness_may_move_the_chain.iter().any(|&node| {
                engine
                    .retained
                    .projection
                    .structural_flags(node)
                    .contains(StructuralFlags::READ_EMPTINESS)
            })
        })
}

/// Notes that `node`, a connected element or Text node without an identity, waits to arrive.
pub(crate) fn record_connected_node_waits_to_arrive(main_thread: &MainThread<'_>, node: NodeRef) {
    if let Some(host) = tracking_host(&node)
        && node.style_node_id().is_none()
    {
        record_node_connected(main_thread, host, node);
    }
}

/// Has the style engine of `document` track its tree from now on, where it does not already.
///
/// A document without a browsing context never updates style, so its tree is not tracked until the style of an element
/// in it is asked for.
pub(super) fn track_document_tree(main_thread: &mut MainThread<'_>, document: NodeRef) {
    if document.document_core().style_engine_host().is_some() {
        return;
    }
    let host = host_of(document);
    document.document_core().set_style_engine_host(host);
    // NB: No engine was told of a quirks mode that was set before.
    if document.document_core().in_quirks_mode() {
        host.queue_change(ArenaChange::Style(StyleChange::SetFoldIdAndClassNameCase {
            fold: true,
        }));
    }
    // The document is not an element and gets no style, but it is the parent the document element's place in the DOM
    // child sequence names, and so the root the sequence can be walked from. It is deliberately kept out of the
    // element-only relation columns: a selector that reaches for the document element's parent must still find nothing.
    let node = mint_style_nodes(host, 1).only();
    // The identity may have named a node that has since left, and the layout arena keys layout tree update marks by
    // identity alone, so the document starts with none.
    render_state_clear_layout_tree_update_marks(host, node);
    document.set_style_node_id(Some(node));
    host.queue_change(ArenaChange::Style(StyleChange::MarkRelationOnlyStyleNode { node }));
    // The viewport's row answers by the document's name, which the document's identity carries.
    host.queue_change(ArenaChange::Style(StyleChange::SetElementUniqueNodeId {
        node,
        unique_node_id: unique_id(main_thread, document),
    }));
    for child in document.children() {
        record_subtree_connecting(child);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_track_document_tree(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    track_document_tree(&mut main_thread, document);
}

/// Notes that the subtree under `root`, which connects, waits to arrive.
pub(crate) fn record_subtree_connecting(root: NodeRef) {
    if let Some(parent) = root.parent()
        && let Some(host) = tracking_host(&parent)
    {
        mark_style_arrival_pending(host, root);
    }
}

/// A name or state an element waiting in a display:none subtree takes is not recorded, as the element arrives with what
/// it is then. One that a `:has()` argument may reach it by could let it reach that argument's anchor, so the children
/// waiting with it arrive. The keys the children were last looked at against are the ones to ask: keys that moved since
/// have them all looked at again anyway.
fn record_waiting_element_change(element: NodeRef, reaches_anchor: impl FnOnce(&RelationalArrivalKeys) -> bool) {
    let Some(host) = tracking_host(&element) else {
        return;
    };
    if element.style_node_id().is_some() {
        return;
    }
    if reaches_anchor(&host.engine_memo().arrivals.last_keys()) {
        release_waiting_children_holding(host, element);
    }
}

/// Notes that the ID of `element` changed.
pub(crate) fn record_waiting_element_id_changed(element: NodeRef) {
    if let Some(id) = element.element_core().and_then(|core| core.id()) {
        record_waiting_element_name_changed(element, id.raw_identity(), element.document_core().in_quirks_mode());
    }
}

/// Notes that `element` took the live name whose raw identity is `name`, which is folded where `folds`.
pub(super) fn record_waiting_element_name_changed(element: NodeRef, name: usize, folds: bool) {
    record_waiting_element_change(element, |keys| {
        keys.reached_by_any_arrival || (!keys.names.is_empty() && name_answers_to_keys(name, folds, keys))
    });
}

/// Notes that the classes of `element` changed.
pub(crate) fn record_waiting_element_classes_changed(main_thread: &MainThread<'_>, element: NodeRef) {
    let folds = element.document_core().in_quirks_mode();
    record_waiting_element_change(element, |keys| {
        keys.reached_by_any_arrival
            || (!keys.names.is_empty()
                && element
                    .read(main_thread)
                    .as_element()
                    .expect("the node is an element")
                    .classes()
                    .iter()
                    .any(|class| name_answers_to_keys(class.raw_identity(), folds, keys)))
    });
}

/// The style update that shows a waiting element publishes its inline style only once the event loop has decided which
/// tasks wait for that update, so what the decision needs is noted ahead of it.
pub(crate) fn note_unpublished_inline_style_that_may_follow_scrolling(main_thread: &MainThread<'_>, element: NodeRef) {
    if element.style_node_id().is_none()
        && let Some(host) = tracking_host(&element)
        && !host.engine_memo().style_may_follow_scrolling.get()
        && let Some(declarations) = crate::dom::element::inline_style_declarations(main_thread, element)
    {
        host.engine_memo().note_style_that_may_follow_scrolling(&declarations);
    }
}

/// Notes that `element` took or left the state of the state fact `fact`.
pub(super) fn record_waiting_element_state_changed(element: NodeRef, fact: u8) {
    record_waiting_element_change(element, |keys| {
        keys.reached_by_any_arrival || keys.states.contains(&fact)
    });
}

/// What changed of an element that the style engine publishes facts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ElementInputChange {
    /// The lang or xml:lang attribute of the element.
    Language,
    /// The dir attribute of the element.
    DirAttribute,
    /// The text under the element, which an element with auto directionality above it resolves from.
    TextUnder,
    /// The nodes assigned to the element, a slot.
    SlotAssignment,
    /// The part attribute of the element.
    Part,
    /// The exportparts attribute of the element.
    ExportParts,
}

/// Republishes the facts that `change` to `element` moves.
pub(crate) fn record_element_input_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    change: ElementInputChange,
) {
    match change {
        ElementInputChange::Language => language_inputs::invalidate_style_after_language_change(main_thread, element),
        ElementInputChange::DirAttribute => {
            if element.is_connected() && has_auto_directionality(main_thread, element) {
                element.document_core().set_has_element_with_auto_directionality();
            }
            language_inputs::invalidate_style_after_directionality_change(main_thread, element);
        }
        ElementInputChange::TextUnder => {
            language_inputs::invalidate_style_after_text_change_under(main_thread, element);
        }
        ElementInputChange::SlotAssignment => {
            language_inputs::invalidate_style_after_slot_assignment_change(main_thread, element);
        }
        ElementInputChange::Part => element_parts::record_part_attribute_changed(main_thread, element),
        ElementInputChange::ExportParts => element_parts::record_exportparts_changed(main_thread, element),
    }
}

/// Whether a state that `element`, which waits to arrive, takes may release the children waiting with it.
pub(crate) fn waiting_element_state_change_matters(element: NodeRef) -> bool {
    let Some(host) = tracking_host(&element) else {
        return false;
    };
    let keys = host.engine_memo().arrivals.last_keys();
    (keys.reached_by_any_arrival || !keys.states.is_empty()) && element_whose_waiting_children_hold(element).is_some()
}

/// A host's shadow tree takes the place of its children in the flat tree, so children that waited below it arrive, as
/// do those a host waits with: a shadow host cannot wait to arrive.
pub(super) fn record_shadow_host_connected(host: &DocumentHost, shadow_host: NodeRef) {
    if has(shadow_host, CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT) {
        release_waiting_children_until_submitted(host, shadow_host);
    } else if shadow_host.style_node_id().is_none() {
        release_waiting_children_holding(host, shadow_host);
    }
}

/// An animated element keeps its style while hidden, so it cannot wait to arrive itself, and an animation can hold a
/// display:none element visible, revealing whatever waited to arrive below it.
pub(crate) fn record_element_associated_with_animation(main_thread: &MainThread<'_>, element: NodeRef) {
    let Some(host) = tracking_host(&element) else {
        return;
    };
    if element.style_node_id().is_none() {
        release_waiting_children_holding(host, element);
    }
    if has(element, CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT) || has(element, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING) {
        note_waiting_children_may_arrive(host, element.document());
    }
    // NB: A list item without animations may hold no style for its ::marker, which the animation applies to.
    if has_marker_animation(element) {
        record_published_style_to_recompute(main_thread, element);
    }
}

/// Whether an animation `element` is associated with targets its `::marker`.
fn has_marker_animation(element: NodeRef) -> bool {
    element.element_animations().is_some_and(|animations| {
        animations.associated().iter().any(|animation| {
            animation.borrow().effect().is_some_and(|effect| {
                effect
                    .borrow()
                    .pseudo_element()
                    .is_some_and(|pseudo_element| pseudo_element.kind == PseudoElementType::Marker as u8)
            })
        })
    })
}

/// Notes that whatever waits to arrive below `element` may be revealed.
pub(crate) fn record_waiting_children_may_be_revealed(element: NodeRef) {
    if let Some(host) = tracking_host(&element) {
        note_waiting_children_may_arrive(host, element.document());
    }
}
