/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The host's writes of a document's style engine that read what they write from the DOM in place: C++, or the DOM
//! algorithms in Rust, hand over the nodes, and the entries read the nodes' cores on the main thread, as they write the
//! host's side of the mirror.

use super::bridge::{
    FfiElementArrival, FfiFeatureKind, FfiFeatureValueKind, FfiLocalFeatureDelta, FfiTreeDelta, FfiTreeRelations,
};
use super::dom_tree_relations::{
    PreviousSiblings, arrived_element_at_or_after, arrived_element_at_or_before, dom_order_link_of, relations_of,
    tree_scope_of,
};
use super::engine_calls::EngineWrite;
use super::host_atoms;
use super::index::{AttributeFact, StyleAtomID};
use super::input_types::StateFact;
use super::presentational_hints::{is_table_part, republish_presentational_hints};
use super::projection_writes::ElementArrivalFacts;
use super::tree::StyleNodeID;
use super::{arrival_walk, arrivals, departure_walk, element_facts};
use crate::css::style::arrivals::{
    request_frame_for_first_non_replayable_input, request_frame_for_first_recorded_input,
    request_frame_for_staged_first_input,
};
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::dom::attributes::fly_string_of;
use crate::dom::element::Element;
use crate::dom::element_core::ELEMENT_INITIAL_STYLE_FEATURES_PENDING;
use crate::dom::element_kind_facts;
use crate::dom::hooks::DIRECTIONALITY_RTL;
use crate::dom::node::Node;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::{BorrowedString, FlyStringField};
use crate::html::custom_states;
use crate::html::directionality;
use crate::render_state::{ArenaChange, DocumentHost};
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// The host of the style engine that tracks the tree `node` is connected in, and the identity the engine gave the node,
/// where it gave it one.
fn identified(node: Node<'_>) -> Option<(&DocumentHost, StyleNodeID)> {
    if !node.core().is_connected() {
        return None;
    }
    let host = node.document_core().style_engine_host()?;
    Some((host, node.core().style_node_id()?))
}

/// Records the characters the text node `text` holds, where the style engine of its document has identified it. They
/// only ever arrive with the node or are replaced whole, so this and the node's arrival publish them.
pub(crate) fn record_text_data_change(main_thread: &mut MayRunScript<'_>, reference: NodeRef) {
    let Some((host, _)) = identified(reference.read(main_thread)) else {
        return;
    };
    let restyle = host.non_author_sheets().has_text_selectors.get();
    if restyle {
        flush_deferred_style_change_event(main_thread, reference.document());
    }
    let text = reference.read(main_thread);
    let Some((host, node)) = identified(text) else {
        return;
    };
    let data = text.data().to_utf16_string();
    if restyle {
        request_frame_for_first_non_replayable_input(host, reference.document());
    }
    host.queue_change(ArenaChange::Engine(EngineWrite::TextData(node.raw(), data, restyle)));
}

/// The relations an element stands in before it stands in none.
const DETACHED: FfiTreeRelations = FfiTreeRelations {
    parent: 0,
    previous_element_sibling: 0,
    next_element_sibling: 0,
    tree_scope: 0,
    assigned_slot: 0,
};

/// Writes the arrival of each element of an arriving subtree into the host's projection rows in one call, as a tree
/// delta from standing in no tree, and the unique node ids the document names them by: each element, which has taken
/// its identity, with its unique node id and the identity of the slot it is assigned to, or zero. The DOM must not
/// change for the call.
pub(crate) fn stage_element_arrivals(
    host: &DocumentHost,
    main_thread: &MainThread<'_>,
    elements: &[(NodeRef, u64, u32)],
) {
    let mut ids = Vec::with_capacity(elements.len());
    {
        let mut projection = host.engine_memo().projection.borrow_mut();
        let mut writes = projection.writes();
        for &(element, unique_node_id, assigned_slot) in elements {
            let element = element.read(main_thread).as_element().expect("the node is an element");
            let Some(node) = element.node().core().style_node_id() else {
                debug_assert!(false, "an arriving element has no identity");
                continue;
            };
            writes.record_ffi_tree_delta(&FfiTreeDelta {
                node: node.raw(),
                old_connected: false,
                new_connected: true,
                old_relations: DETACHED,
                new_relations: relations_of(element, PreviousSiblings::Arrived, assigned_slot),
            });
            ids.push((node, unique_node_id.cast_signed()));
        }
    }
    if !ids.is_empty() {
        host.queue_change(ArenaChange::Engine(EngineWrite::ElementUniqueNodeIds(ids.into())));
    }
}

/// Links each element and text node of `nodes`, which have taken their identities, into its parent's child sequence of
/// the engine's tree, after the nearest previous sibling that has an identity. The nodes come in tree order, so each
/// previous sibling among them takes its place first.
pub(crate) fn link_nodes_in_dom_order(host: &DocumentHost, main_thread: &MainThread<'_>, nodes: &[NodeRef]) {
    let links = nodes
        .iter()
        .map(|node| dom_order_link_of(node.read(main_thread)))
        .collect();
    host.queue_change(ArenaChange::Engine(EngineWrite::DomOrderLinks(links)));
}

/// Writes the departure of the element `element` from the tree, as a tree delta to standing in no tree from where its
/// core places it, assigned to the slot whose identity is `assigned_slot`, or zero.
pub(super) fn stage_element_departure(
    host: &DocumentHost,
    element: Element<'_>,
    previous_siblings: PreviousSiblings,
    assigned_slot: u32,
) {
    host.engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .record_ffi_tree_delta(&FfiTreeDelta {
            node: element.node().core().style_node_id().map_or(0, StyleNodeID::raw),
            old_connected: true,
            new_connected: false,
            old_relations: relations_of(element, previous_siblings, assigned_slot),
            new_relations: DETACHED,
        });
}

/// Writes the departure of the shadow root `shadow_root` from the tree, as a tree delta to standing in no tree from
/// standing in its own scope.
pub(crate) fn stage_shadow_root_departure(host: &DocumentHost, shadow_root: Node<'_>) {
    host.engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .record_ffi_tree_delta(&FfiTreeDelta {
            node: shadow_root.core().style_node_id().map_or(0, StyleNodeID::raw),
            old_connected: true,
            new_connected: false,
            old_relations: FfiTreeRelations {
                tree_scope: tree_scope_of(shadow_root).0,
                ..DETACHED
            },
            new_relations: DETACHED,
        });
}

/// Writes the relinking of the element `element`, which stays in the tree where its core places it, assigned to the
/// slot whose identity is `assigned_slot`, or zero: before, it was assigned to the slot whose identity is
/// `old_assigned_slot`, and stood in the tree scope `old_tree_scope` where one is given, and otherwise as it does now.
pub(crate) fn stage_element_relinked(
    host: &DocumentHost,
    element: Element<'_>,
    assigned_slot: u32,
    old_assigned_slot: u32,
    old_tree_scope: Option<u32>,
) {
    let new_relations = relations_of(element, PreviousSiblings::Arrived, assigned_slot);
    let old_relations = FfiTreeRelations {
        assigned_slot: old_assigned_slot,
        tree_scope: old_tree_scope.unwrap_or(new_relations.tree_scope),
        ..new_relations
    };
    host.engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .record_ffi_tree_delta(&FfiTreeDelta {
            node: element.node().core().style_node_id().map_or(0, StyleNodeID::raw),
            old_connected: true,
            new_connected: true,
            old_relations,
            new_relations,
        });
}

/// Where an element stood before a move that kept it in the tree: its parent, and its previous and next siblings, each
/// as it is now, and the identity of the slot it was assigned to, or zero.
pub(super) struct OldPlace<'a> {
    pub(super) parent: Option<Node<'a>>,
    pub(super) previous_sibling: Option<Node<'a>>,
    pub(super) next_sibling: Option<Node<'a>>,
    pub(super) assigned_slot: u32,
}

/// The relinking of the element `element`, which moved from `old_place` to where its core places it now, assigned to
/// the slot whose identity is `assigned_slot`, or zero, for the host to stage once it has published what else the move
/// moves. A sibling relation on either side names the nearest sibling that has an identity, starting at the sibling
/// itself.
pub(super) fn element_move(element: Element<'_>, assigned_slot: u32, old_place: &OldPlace<'_>) -> FfiTreeDelta {
    let raw = |node: Option<StyleNodeID>| node.map_or(0, StyleNodeID::raw);
    let new_relations = relations_of(element, PreviousSiblings::Arrived, assigned_slot);
    let old_parent = old_place.parent;
    // NB: The parent the element left is a node of the style tree whether or not it is an element: a shadow root is
    //     one, and reporting no parent at all would say the element crossed out of the tree rather than moved inside
    //     it.
    let old_relations = FfiTreeRelations {
        parent: raw(old_parent
            .filter(|parent| parent.is_element() || parent.is_shadow_root())
            .and_then(|parent| parent.core().style_node_id())),
        previous_element_sibling: raw(arrived_element_at_or_before(old_place.previous_sibling)),
        next_element_sibling: raw(arrived_element_at_or_after(old_place.next_sibling)),
        tree_scope: old_parent.map_or(new_relations.tree_scope, |parent| tree_scope_of(parent.root()).0),
        assigned_slot: old_place.assigned_slot,
    };
    FfiTreeDelta {
        node: raw(element.node().core().style_node_id()),
        old_connected: true,
        new_connected: true,
        old_relations,
        new_relations,
    }
}

/// Stages a change of one local fact of an element, where the element's initial features are published, as they say
/// what it is until they are. Answers whether this staged the host's first input since its last barrier.
fn stage_local_feature(host: &DocumentHost, is_published: bool, delta: &FfiLocalFeatureDelta) -> bool {
    if !is_published {
        return false;
    }
    let memo = host.engine_memo();
    let first = !memo.has_unpublished_element_writes();
    memo.projection.borrow_mut().writes().record_ffi_local_feature(delta);
    first
}

/// The host of the style engine that hears of a change to `element`, with the identity of the element, once its initial
/// features are published. Until they are, they will say what it is.
#[inline(always)]
pub(crate) fn published_host(element: &NodeRef) -> Option<(&DocumentHost, StyleNodeID)> {
    if !element.is_connected() || element.element_core()?.flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING != 0 {
        return None;
    }
    Some((element.document_core().style_engine_host()?, element.style_node_id()?))
}

/// Stages `element` taking the value `new_value` of the state `fact`, where its initial features are published, and
/// otherwise notes it of an element that may wait in a display:none subtree.
pub(crate) fn record_element_state_changed(element: NodeRef, fact: StateFact, new_value: bool) {
    let Some((host, node)) = published_host(&element) else {
        super::arrivals::record_waiting_element_state_changed(element, fact as u8);
        return;
    };
    let memo = host.engine_memo();
    request_frame_for_first_recorded_input(host, element.document());
    memo.projection
        .borrow_mut()
        .writes()
        .record_state(node, fact, new_value);
}

/// Stages whether `element` is now `:empty`, where `changing_child` went from counting towards its text as
/// `counted_before` says to counting as `counts_after` says. The engine reads an element's element children from its
/// tree, so what it holds here is whether the element has text: an element child that comes or goes beside the text
/// leaves it as it is.
pub(crate) fn record_element_emptiness_changed(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    changing_child: NodeRef,
    counted_before: bool,
    counts_after: bool,
) {
    if element.style_node_id().is_none() || counted_before == counts_after {
        return;
    }
    let has_other_text = std::iter::successors(element.first_child(), |child| child.next_sibling()).any(|child| {
        child != changing_child
            && matches!(child.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE)
            && !child.read(main_thread).data().is_empty()
    });
    if !has_other_text {
        record_element_emptiness(element, !counts_after);
    }
}

/// Stages that `element` is now `:empty` as `is_empty` says.
pub(crate) fn record_element_emptiness(element: NodeRef, is_empty: bool) {
    let Some((host, node)) = published_host(&element) else {
        return;
    };
    let memo = host.engine_memo();
    request_frame_for_first_recorded_input(host, element.document());
    memo.projection
        .borrow_mut()
        .writes()
        .record_ffi_local_feature(&FfiLocalFeatureDelta {
            node: node.raw(),
            feature_kind: FfiFeatureKind::Emptiness,
            name_atom: 0,
            new_kind: match is_empty {
                true => FfiFeatureValueKind::Present,
                false => FfiFeatureValueKind::Absent,
            },
            new_atom: 0,
        });
}

/// Publishes and returns the directionality of an element whose initial features are published.
/// Where the caller just published its parent's directionality, inherit that atom directly.
pub(super) fn record_element_directionality(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    parent: Option<StyleAtomID>,
) -> Option<StyleAtomID> {
    let (host, node) = published_host(&element)?;
    let intern = |direction| {
        let name = match direction {
            DIRECTIONALITY_RTL => ak::fly_string_raw!("rtl"),
            _ => ak::fly_string_raw!("ltr"),
        };
        // SAFETY: A constant fly string is always live.
        unsafe { host_atoms::intern(host, name) }
    };
    let atom = match parent {
        Some(parent) => directionality::directionality_unless_from_parent(main_thread, element).map_or(parent, intern),
        None => intern(directionality::directionality(main_thread, element)),
    };
    host.engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .set_element_directionality(node, atom);
    Some(atom)
}

/// Publishes the custom states `element` is now in, where its initial features are published.
pub(crate) fn record_element_custom_states_changed(_: &mut MainThread<'_>, element: NodeRef) {
    let Some((host, node)) = published_host(&element) else {
        return;
    };
    let mut atoms: Vec<StyleAtomID> = Vec::new();
    custom_states::for_each_matched_custom_state(element, |state| {
        // SAFETY: The state is live for the call.
        atoms.push(unsafe { host_atoms::intern(host, state.raw_identity()) });
    });
    host.engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .set_element_custom_states(node, &atoms);
}

/// Whether the initial features of the element are published, as they say what it is until they are.
fn initial_features_are_published(element: Element<'_>) -> bool {
    element.core().flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING == 0
}

/// Stages the element `element` taking the ID its core holds now, where the style engine of its document has identified
/// it: as the fact its selectors test, folded where its document is in quirks mode, where its initial features are
/// published, and as the ID the engine finds it by. Answers whether this staged the host's first input since its last
/// barrier.
pub(crate) fn record_element_id_change(element: Element<'_>) -> bool {
    let Some((host, node)) = identified(element.node()) else {
        return false;
    };
    let fold_ids_and_classes = element.node().document_core().in_quirks_mode();
    let id = element.id().map(|id| {
        // SAFETY: The element's ID lives for the call.
        let name = unsafe { host_atoms::intern(host, id.raw_identity()) };
        let atom = match fold_ids_and_classes {
            // SAFETY: As above.
            true => unsafe { host_atoms::intern_id_or_class(host, id.raw_identity(), true) },
            false => name,
        };
        (atom, name)
    });
    let first = stage_local_feature(
        host,
        initial_features_are_published(element),
        &FfiLocalFeatureDelta {
            node: node.raw(),
            feature_kind: FfiFeatureKind::Id,
            name_atom: 0,
            new_kind: id.map_or(FfiFeatureValueKind::Absent, |_| FfiFeatureValueKind::Atom),
            new_atom: id.map_or(0, |(atom, _)| atom.0),
        },
    );
    // NB: The engine finds an element by its ID as it is written, in every mode.
    host.queue_change(ArenaChange::Engine(EngineWrite::ElementIdName {
        node,
        name: id.map_or(StyleAtomID::NONE, |(_, name)| name),
    }));
    first
}

/// Stages the element `element` taking the classes its core holds now in place of `old_classes`, where the style engine
/// of its document has identified it: one fact per class that joined or left, folded where its document is in quirks
/// mode, where its initial features are published. Answers whether this staged the host's first input since its last
/// barrier.
pub(crate) fn record_element_class_change(element: Element<'_>, old_classes: &[FlyStringField]) -> bool {
    let Some((host, node)) = identified(element.node()) else {
        return false;
    };
    let node = node.raw();
    let is_published = initial_features_are_published(element);
    let fold_ids_and_classes = element.node().document_core().in_quirks_mode();
    let mut first = false;
    let record_membership = |class: usize, is_present: bool| {
        // SAFETY: The class, or its folding, lives for the call.
        let atom = unsafe { host_atoms::intern(host, class) };
        first |= stage_local_feature(
            host,
            is_published,
            &FfiLocalFeatureDelta {
                node,
                feature_kind: FfiFeatureKind::Class,
                name_atom: atom.0,
                new_kind: match is_present {
                    true => FfiFeatureValueKind::Present,
                    false => FfiFeatureValueKind::Absent,
                },
                new_atom: 0,
            },
        );
    };
    if !fold_ids_and_classes {
        for_each_class_membership_change(
            old_classes,
            element.classes(),
            FlyStringField::raw_identity,
            record_membership,
        );
        return first;
    }
    // NB: Two classes that differ only in case are one class where the document folds them, so membership is decided
    //     between the folded names rather than the written ones.
    let fold = |classes: &[FlyStringField]| -> Vec<(usize, Option<ak::Utf16FlyString>)> {
        classes
            .iter()
            .map(|class| {
                // SAFETY: The class lives for the call.
                let folded = unsafe { host_atoms::fold_id_or_class(class.raw_identity(), true) };
                let identity = folded
                    .as_ref()
                    .map_or(class.raw_identity(), ak::Utf16FlyString::raw_identity);
                (identity, folded)
            })
            .collect()
    };
    for_each_class_membership_change(
        &fold(old_classes),
        &fold(element.classes()),
        |&(identity, _)| identity,
        record_membership,
    );
    first
}

/// Calls `changed` with the identity of each class of `old_classes` missing from `new_classes`, and then of each of
/// `new_classes` missing from `old_classes`, with whether it is present now. A class on both sides is no change.
fn for_each_class_membership_change<T>(
    old_classes: &[T],
    new_classes: &[T],
    identity: impl Fn(&T) -> usize,
    mut changed: impl FnMut(usize, bool),
) {
    let contains = |classes: &[T], class: usize| classes.iter().any(|other| identity(other) == class);
    for class in old_classes.iter().map(&identity) {
        if !contains(new_classes, class) {
            changed(class, false);
        }
    }
    for class in new_classes.iter().map(&identity) {
        if !contains(old_classes, class) {
            changed(class, true);
        }
    }
}

/// Has the style engine hear that the attribute of `element` in `namespace` called `local_name` took the value `value`,
/// or left where that is none.
pub(crate) fn record_element_attribute_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    local_name: BorrowedString<'_>,
    namespace: Option<BorrowedString<'_>>,
    had_old_value: bool,
    value: Option<BorrowedString<'_>>,
) {
    let name = local_name.raw();
    let named = |names: &[usize]| names.contains(&name);
    let Some((host, node)) = arrival_walk::identified_host(&element).zip(element.style_node_id()) else {
        if !had_old_value && value.is_some() {
            arrivals::record_waiting_element_name_changed(element, name, true);
        }
        return;
    };

    // These two are what a heading level counts, and they answer for every heading beneath them.
    if named(&[
        ak::fly_string_raw!("headingoffset"),
        ak::fly_string_raw!("headingreset"),
    ]) {
        departure_walk::record_heading_levels_in_subtree(main_thread, host, element);
    }

    // Attribute presence decides whether the element cascades presentational hints. Changing
    // only a value cannot move that fact, except for an input's type, which also decides its
    // box adjustments and whether it supports dimension attributes.
    if had_old_value != value.is_some() || named(&[ak::fly_string_raw!("type")]) {
        element_facts::record_element_facts(main_thread, element, element_facts::ELEMENT_FACTS_ALL);
    }

    // What the replaced content of a form control or a canvas is sized from.
    let sizes_replaced_content = match element.class_id() {
        NodeClassId::HTMLTextAreaElement => named(&[ak::fly_string_raw!("cols"), ak::fly_string_raw!("rows")]),
        NodeClassId::HTMLInputElement => named(&[
            ak::fly_string_raw!("size"),
            ak::fly_string_raw!("type"),
            ak::fly_string_raw!("min"),
            ak::fly_string_raw!("max"),
            ak::fly_string_raw!("step"),
        ]),
        NodeClassId::HTMLCanvasElement => named(&[ak::fly_string_raw!("width"), ak::fly_string_raw!("height")]),
        _ => false,
    };
    if sizes_replaced_content {
        super::replaced_content::record_replaced_content_input(main_thread, element);
    }

    // A table's border, cellpadding and rules attributes move the border and padding hints of its parts.
    if named(&[
        ak::fly_string_raw!("border"),
        ak::fly_string_raw!("cellpadding"),
        ak::fly_string_raw!("rules"),
    ]) && element.class_id() == NodeClassId::HTMLTableElement
    {
        let changes_only_cells = !named(&[ak::fly_string_raw!("rules")]);
        for part in element.descendants() {
            let class = part.class_id();
            if class == NodeClassId::HTMLTableCellElement || (!changes_only_cells && is_table_part(class)) {
                republish_presentational_hints(main_thread, part);
            }
        }
    }

    let namespace = namespace
        .filter(|namespace| !namespace.units().is_empty())
        .map_or(0, BorrowedString::raw);
    if host_atoms::attribute_remains_withheld(host, name, namespace) {
        return;
    }
    // The new value crosses as an atom. Its text is recorded once per distinct value only when a
    // compiled selector for this attribute uses an operator that cannot compare atom identities,
    // or when an attr() can read the name, so the match evaluator reads it without asking the DOM.
    // The same name an arriving attribute publishes, with the same other forms noted alongside it.
    // SAFETY: The names live for the call.
    let atom = unsafe { host_atoms::intern_attribute_name(host, name, namespace) };
    // OPTIMIZATION: Nothing of the engine reads this name, so the element's row need not hear of the change. The name
    //               is noted as an arrival withholding it is, and is published if something comes to read it.
    if host_atoms::attribute_is_known_unread(host, atom) {
        // SAFETY: As above.
        unsafe { host_atoms::note_attribute_withheld(host, name, namespace) };
        return;
    }
    let value = value.map(|value| {
        let value = fly_string_of(value);
        // SAFETY: The value lives for the call.
        unsafe { host_atoms::intern_attribute_value(host, atom, value.raw_identity()) }
    });
    let is_published = published_host(&element).is_some();
    let delta = FfiLocalFeatureDelta {
        node: node.raw(),
        feature_kind: FfiFeatureKind::Attribute,
        name_atom: atom.0,
        new_kind: value.map_or(FfiFeatureValueKind::Absent, |_| FfiFeatureValueKind::Atom),
        new_atom: value.map_or(0, |value| value.0),
    };
    if stage_local_feature(host, is_published, &delta) {
        request_frame_for_staged_first_input(element.document());
    }
}

#[derive(Clone, Copy, Default)]
struct ArrivingAttributeName {
    name: StyleAtomID,
    is_known_unread: bool,
    /// The last value interned under this name. The host's atoms keep the string
    /// alive, and what reads its text cannot change while the block is interned.
    last_value: Option<(usize, StyleAtomID)>,
}

/// The name and the facts that the name alone decides for style and layout.
#[derive(Clone, Copy, Default)]
struct ElementKind {
    tag: StyleAtomID,
    folded_tag: StyleAtomID,
    namespace: StyleAtomID,
    facts: element_kind_facts::Facts,
}

/// Publishes one run of arriving elements. The DOM holds their names throughout
/// the run. Which attributes the engine reads can change between blocks.
pub(super) struct ElementArrivals<'h> {
    host: &'h DocumentHost,
    fold_ids_and_classes: bool,
    kinds: TableByName<ElementKind, 64>,
    attribute_names: TableByName<ArrivingAttributeName, 32>,
    class_names: TableByName<StyleAtomID, 32>,
    classes: Vec<StyleAtomID>,
    attributes: Vec<AttributeFact>,
    /// The unique node IDs assigned to this block, written to the engine in one go.
    ids: Vec<(StyleNodeID, i64)>,
}

impl<'h> ElementArrivals<'h> {
    pub(super) fn new(host: &'h DocumentHost, fold_ids_and_classes: bool) -> Self {
        Self {
            host,
            fold_ids_and_classes,
            kinds: TableByName::default(),
            attribute_names: TableByName::default(),
            class_names: TableByName::default(),
            classes: Vec::new(),
            attributes: Vec::new(),
            ids: Vec::new(),
        }
    }

    /// Write one element's projection row. An element that already took its
    /// place in the tree arrives without its unique ID and assigned slot.
    pub(super) fn publish(
        &mut self,
        element: Element<'_>,
        node: StyleNodeID,
        mut arrival: FfiElementArrival,
        custom_states: &[u32],
        arriving: Option<(u64, u32)>,
    ) {
        let host = self.host;
        let memo = host.engine_memo();
        let relations = arriving.map(|(unique_node_id, assigned_slot)| {
            self.ids.push((node, unique_node_id.cast_signed()));
            relations_of(element, PreviousSiblings::Arrived, assigned_slot).decode()
        });
        // Interning a name can itself write the projection. Borrow it only while
        // writing this row, which consumes the slices before the next element.
        let kind = self.kind_of(element);
        arrival.adjustment_facts |= kind.facts.adjustment;
        arrival.construction_facts |= kind.facts.construction;
        let (facts, id_name) = self.facts_of(element, kind);
        memo.projection
            .borrow_mut()
            .writes()
            .record_element_arrival(node, &arrival, &facts, custom_states, relations);
        match arrival.associated_pseudo_kind_plus_one.checked_sub(1) {
            Some(kind) if super::publication::pseudo_kind::is_named_view_transition(kind) => {
                let name = crate::dom::view_transition_tree::view_transition_name(element.node().into())
                    .expect("an element standing for a named view transition pseudo-element has a name");
                // SAFETY: The element holds the name.
                let name = unsafe { super::host_atoms::intern(host, name.raw_identity()) };
                memo.note_view_transition_name(node, name);
            }
            Some(kind) if !super::publication::pseudo_kind::is_view_transition(kind) => memo.note_backing_element(node),
            _ => {}
        }
        // The engine finds an element by its ID as it is written, in every mode.
        if let Some(name) = id_name {
            host.queue_change(ArenaChange::Engine(EngineWrite::ElementIdName { node, name }));
        }
    }

    pub(super) fn finish_block(&mut self) {
        // The inline styles and hints that follow a block can read another
        // attribute via attr(). Ask about each name afresh in the next block.
        self.attribute_names = TableByName::default();
        if !self.ids.is_empty() {
            self.host
                .queue_change(ArenaChange::Engine(EngineWrite::ElementUniqueNodeIds(
                    core::mem::take(&mut self.ids).into_boxed_slice(),
                )));
        }
    }

    fn kind_of(&mut self, element: Element<'_>) -> ElementKind {
        let host = self.host;
        let name = element.core().qualified_name();
        *self.kinds.get_or_insert(name.identity(), || {
            // SAFETY: The element's name lives for the call, and its parts with it.
            unsafe {
                let tag = host_atoms::intern(host, name.local_name().raw_identity());
                let lowercased = name.lowercased_local_name().raw_identity();
                let folded_tag = match lowercased == name.local_name().raw_identity() {
                    true => tag,
                    false => host_atoms::intern(host, lowercased),
                };
                let namespace = match name.namespace().filter(|namespace| !namespace.is_empty()) {
                    Some(namespace) => host_atoms::intern(host, namespace.raw_identity()),
                    None => StyleAtomID::NONE,
                };
                ElementKind {
                    tag,
                    folded_tag,
                    namespace,
                    facts: element_kind_facts::kind_facts(element),
                }
            }
        })
    }

    /// Borrow the class and attribute buffers for one element. The selector ID
    /// may be folded, so return the ID as written for the engine's index too.
    fn facts_of(&mut self, element: Element<'_>, kind: ElementKind) -> (ElementArrivalFacts<'_>, Option<StyleAtomID>) {
        let host = self.host;
        let (id, id_name) = match element.id() {
            Some(id) => {
                // SAFETY: The element's ID lives for the call.
                let name = unsafe { host_atoms::intern(host, id.raw_identity()) };
                let atom = match self.fold_ids_and_classes {
                    // SAFETY: As above.
                    true => unsafe { host_atoms::intern_id_or_class(host, id.raw_identity(), true) },
                    false => name,
                };
                (atom, Some(name))
            }
            None => (StyleAtomID::NONE, None),
        };

        self.classes.clear();
        for class in element.classes() {
            // Class names are nonempty tokens. The elements hold them throughout the run.
            let identity = class.raw_identity();
            let atom = *self.class_names.get_or_insert(identity, || {
                // SAFETY: The class is live.
                unsafe { host_atoms::intern_id_or_class(host, identity, self.fold_ids_and_classes) }
            });
            self.classes.push(atom);
        }

        self.attributes.clear();
        for attribute in element.attributes() {
            let attribute_name = attribute.name();
            let entry = self.attribute_names.get_or_insert(attribute_name.identity(), || {
                let local_name = attribute_name.local_name().raw_identity();
                let namespace = attribute_name
                    .namespace()
                    .filter(|namespace| !namespace.is_empty())
                    .map_or(0, FlyStringField::raw_identity);
                // SAFETY: The attribute's name lives for the call, and its parts with it.
                let name = unsafe { host_atoms::intern_attribute_name(host, local_name, namespace) };
                let is_known_unread = host_atoms::attribute_is_known_unread(host, name);
                if is_known_unread {
                    // SAFETY: As above.
                    unsafe { host_atoms::note_attribute_withheld(host, local_name, namespace) };
                }
                ArrivingAttributeName {
                    name,
                    is_known_unread,
                    last_value: None,
                }
            });
            if entry.is_known_unread {
                continue;
            }
            let value = attribute.value().to_fly_string();
            let identity = value.raw_identity();
            let atom = match entry.last_value {
                Some((last, atom)) if last == identity => atom,
                _ => {
                    // SAFETY: The value lives for the call.
                    let atom = unsafe { host_atoms::intern_attribute_value(host, entry.name, identity) };
                    entry.last_value = Some((identity, atom));
                    atom
                }
            };
            self.attributes.push(AttributeFact {
                name: entry.name,
                value: atom,
            });
        }

        (
            ElementArrivalFacts {
                tag: kind.tag,
                folded_tag: kind.folded_tag,
                namespace: kind.namespace,
                id,
                has_text_content: element.node().children().any(|child| {
                    matches!(child.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE)
                        && !child.data().is_empty()
                }),
                classes: &self.classes,
                attributes: &self.attributes,
            },
            id_name,
        )
    }
}

/// A table of what was found out by name, in `SLOTS` slots, a power of two, each answering one name at a time: a name
/// that shares a slot with another only costs asking again.
struct TableByName<T, const SLOTS: usize> {
    slots: [(usize, T); SLOTS],
}

impl<T: Copy + Default, const SLOTS: usize> Default for TableByName<T, SLOTS> {
    fn default() -> Self {
        Self {
            slots: [(0, T::default()); SLOTS],
        }
    }
}

impl<T: Copy, const SLOTS: usize> TableByName<T, SLOTS> {
    /// What the table holds for the name named by `identity`, which is never zero, found out by `find` where it holds
    /// nothing for it.
    fn get_or_insert(&mut self, identity: usize, find: impl FnOnce() -> T) -> &mut T {
        // Fibonacci hashing: the high bits of the product depend on all of an allocation's address.
        let hash = identity.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (usize::BITS - SLOTS.trailing_zeros());
        let slot = &mut self.slots[hash];
        if slot.0 != identity {
            *slot = (identity, find());
        }
        &mut slot.1
    }
}
