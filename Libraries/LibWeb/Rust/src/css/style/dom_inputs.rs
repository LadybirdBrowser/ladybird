/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The host's writes of a document's style engine that read what they write from the DOM in place: C++, or the DOM
//! algorithms in Rust, hand over the nodes, and the entries read the nodes' cores on the main thread, as they write the
//! host's side of the mirror.

use super::bridge::{
    FfiElementArrival, FfiFeatureKind, FfiFeatureValueKind, FfiLocalFeatureDelta, FfiStateDelta, FfiStateFact,
    FfiTreeDelta, FfiTreeRelations,
};
use super::dom_tree_relations::{
    PreviousSiblings, arrived_element_at_or_after, arrived_element_at_or_before, dom_order_link_of, relations_of,
    tree_scope_of,
};
use super::engine_calls::EngineWrite;
use super::host_atoms;
use super::index::{AttributeFact, StyleAtomID};
use super::projection_writes::ElementArrivalFacts;
use super::tree::StyleNodeID;
use crate::dom::element::Element;
use crate::dom::element_core::ELEMENT_INITIAL_STYLE_FEATURES_PENDING;
use crate::dom::hooks::DIRECTIONALITY_RTL;
use crate::dom::node::Node;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::{FlyStringField, StringField};
use crate::html::custom_states;
use crate::html::directionality;
use crate::render_state::{ArenaChange, DocumentHost};
use crate::stage::MainThread;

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
pub(crate) fn record_text_data_change(text: Node<'_>) {
    let Some((host, node)) = identified(text) else {
        return;
    };
    let data = text.data().to_utf16_string();
    host.queue_change(ArenaChange::Engine(EngineWrite::TextData { node: node.raw(), data }));
}

/// An element of an arriving subtree, with the facts its selectors test that the host gathers, and whether it takes its
/// place in the tree with them, which it does as its core places it there, assigned to the slot whose identity is
/// `assigned_slot`, or zero. Elements that took their place in the tree earlier arrive with `has_relations` false.
pub(crate) struct ElementArrivalRow {
    pub(crate) element: NodeRef,
    pub(crate) arrival: FfiElementArrival,
    pub(crate) unique_node_id: u64,
    pub(crate) assigned_slot: u32,
    pub(crate) has_relations: bool,
}

/// Writes the arrival of each element of `rows` into its projection row in one go, with every fact its selectors test:
/// those the row carries, and those read from the element itself, which are its name, ID, classes and attributes, and
/// whether a text child keeps it from being `:empty`. `custom_states` holds each row's custom states in turn. Where
/// `fold_ids_and_classes`, as in a quirks-mode document, IDs and classes are published in ASCII lowercase. Keeps what
/// the elements arrive with beside their rows for the host's next barrier. The DOM must not change for the call.
pub(crate) fn stage_element_arrival_rows(
    host: &DocumentHost,
    main_thread: &MainThread<'_>,
    rows: &[ElementArrivalRow],
    mut custom_states: &[u32],
    fold_ids_and_classes: bool,
) {
    // NB: Interning writes beside the projection rows, so every element's names are interned before the rows are
    //     written.
    let mut arriving_names = ArrivingNames::new(host, fold_ids_and_classes);
    let elements: Vec<ElementNames> = rows
        .iter()
        .map(|row| {
            let element = row
                .element
                .read(main_thread)
                .as_element()
                .expect("an arriving element is an element");
            arriving_names.of(element)
        })
        .collect();

    let memo = host.engine_memo();
    let mut backing_elements = Vec::new();
    let mut named_view_transition_elements = Vec::new();
    let mut ids = Vec::new();
    let mut id_names = Vec::new();
    if rows.first().is_some_and(|row| row.has_relations) {
        ids.reserve_exact(rows.len());
    }
    {
        let mut projection = memo.projection.borrow_mut();
        let mut writes = projection.writes();
        for (row, names) in rows.iter().zip(&elements) {
            let arrival = &row.arrival;
            let (row_custom_states, rest) = custom_states.split_at(arrival.custom_state_count as usize);
            custom_states = rest;
            let Some(node) = StyleNodeID::from_raw(arrival.node) else {
                debug_assert!(false, "an element arrival named an invalid style node");
                continue;
            };
            let facts = ElementArrivalFacts {
                tag: names.tag,
                folded_tag: names.folded_tag,
                namespace: names.namespace,
                id: names.id,
                has_text_content: names.has_text_content,
                classes: &arriving_names.classes[names.classes.clone()],
                attributes: &arriving_names.attributes[names.attributes.clone()],
            };
            let relations = row.has_relations.then(|| {
                ids.push((node, row.unique_node_id.cast_signed()));
                let element = row
                    .element
                    .read(main_thread)
                    .as_element()
                    .expect("an arriving element is an element");
                relations_of(element, PreviousSiblings::Arrived, row.assigned_slot).decode()
            });
            writes.record_element_arrival(node, arrival, &facts, row_custom_states, relations);
            match arrival.associated_pseudo_kind_plus_one.checked_sub(1) {
                Some(kind) if super::publication::pseudo_kind::is_named_view_transition(kind) => {
                    named_view_transition_elements.push((node, row.element));
                }
                Some(kind) if !super::publication::pseudo_kind::is_view_transition(kind) => backing_elements.push(node),
                _ => {}
            }
            if let Some(name) = names.id_name {
                id_names.push((node, name));
            }
        }
    }
    for node in backing_elements {
        memo.note_backing_element(node);
    }
    for (node, element) in named_view_transition_elements {
        let name = crate::dom::view_transition_tree::view_transition_name(element)
            .expect("an element standing for a named view transition pseudo-element has a name");
        // SAFETY: The element holds the name.
        let name = unsafe { super::host_atoms::intern(host, name.raw_identity()) };
        memo.note_view_transition_name(node, name);
    }

    if !ids.is_empty() {
        host.queue_change(ArenaChange::Engine(EngineWrite::ElementUniqueNodeIds(
            ids.into_boxed_slice(),
        )));
    }
    // NB: The engine finds an element by its ID as it is written, in every mode.
    for (node, name) in id_names {
        host.queue_change(ArenaChange::Engine(EngineWrite::ElementIdName { node, name }));
    }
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
/// core places it, assigned to the slot whose identity is `assigned_slot`, or zero. Where `previous_siblings_departed`,
/// its previous siblings have left before it, as below the root of a departing subtree.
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

/// Stages `element` taking the value `new_value` of the state `fact`, where its initial features are published, and
/// otherwise notes it of an element that may wait in a display:none subtree.
pub(crate) fn record_element_state_changed(element: NodeRef, fact: FfiStateFact, new_value: bool) {
    let host = match element.is_connected() {
        true => element.document_core().style_engine_host(),
        false => None,
    };
    let published = element
        .element_core()
        .is_some_and(|core| core.flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING == 0);
    let (Some(host), Some(node), true) = (host, element.style_node_id(), published) else {
        super::arrivals::record_waiting_element_state_changed(element, fact as u8);
        return;
    };
    let memo = host.engine_memo();
    memo.arrivals
        .request_frame_for_first_recorded_input(host, element.document(), false);
    memo.projection.borrow_mut().writes().record_ffi_state(&FfiStateDelta {
        node: node.raw(),
        fact,
        new_value,
    });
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
    let host = match element.is_connected() {
        true => element.document_core().style_engine_host(),
        false => None,
    };
    let (Some(host), Some(node)) = (host, element.style_node_id()) else {
        return;
    };
    if element
        .element_core()
        .is_some_and(|core| core.flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING != 0)
    {
        return;
    }
    let memo = host.engine_memo();
    memo.arrivals
        .request_frame_for_first_recorded_input(host, element.document(), false);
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
    let host = match element.is_connected() {
        true => element.document_core().style_engine_host(),
        false => None,
    };
    let published = element
        .element_core()
        .is_some_and(|core| core.flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING == 0);
    let (Some(host), Some(node), true) = (host, element.style_node_id(), published) else {
        return None;
    };
    let intern = |direction| {
        let name = match direction {
            DIRECTIONALITY_RTL => "rtl",
            _ => "ltr",
        };
        let name = ak::Utf16FlyString::from_utf8(name);
        // SAFETY: The name is live for the call.
        unsafe { host_atoms::intern(host, name.raw_identity()) }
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
    let host = match element.is_connected() {
        true => element.document_core().style_engine_host(),
        false => None,
    };
    let published = element
        .element_core()
        .is_some_and(|core| core.flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING == 0);
    let (Some(host), Some(node), true) = (host, element.style_node_id(), published) else {
        return;
    };
    let atoms: Vec<StyleAtomID> = custom_states::with_custom_states(element, |states| {
        states
            .iter()
            // SAFETY: The state is live for the call.
            .map(|state| unsafe { host_atoms::intern(host, state.raw_identity()) })
            .collect()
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

/// Stages the element whose identity is `node` taking the value `value`, or none where it is gone, of its attribute in
/// `namespace`, zero for none, called `local_name`: as the fact its selectors test, where `is_published` says its
/// initial features are, unless nothing of the engine reads the name, in which case the name is withheld from the
/// engine instead. Answers whether this staged the host's first input since its last barrier.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, `local_name` the raw identity of a live
/// `AK::Utf16FlyString`, and `namespace` that of a live non-empty one, or zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_stage_element_attribute_change(
    host: &DocumentHost,
    node: u32,
    is_published: bool,
    local_name: usize,
    namespace: usize,
    value: Option<&StringField>,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { host_atoms::intern_attribute_name(host, local_name, namespace) };
    // OPTIMIZATION: Nothing of the engine reads this name, so the element's row need not hear of the change. The name
    //               is noted as an arrival withholding it is, and is published if something comes to read it.
    if host_atoms::attribute_is_known_unread(host, name) {
        // SAFETY: Guaranteed by the caller.
        unsafe { host_atoms::note_attribute_withheld(host, local_name, namespace) };
        return false;
    }
    let value = value.map(|value| {
        let value = value.to_fly_string();
        // SAFETY: The value lives for the call.
        unsafe { host_atoms::intern_attribute_value(host, name, value.raw_identity()) }
    });
    stage_local_feature(
        host,
        is_published,
        &FfiLocalFeatureDelta {
            node,
            feature_kind: FfiFeatureKind::Attribute,
            name_atom: name.0,
            new_kind: value.map_or(FfiFeatureValueKind::Absent, |_| FfiFeatureValueKind::Atom),
            new_atom: value.map_or(0, |value| value.0),
        },
    )
}

/// What the names of an arriving element are published as.
struct ElementNames {
    tag: StyleAtomID,
    folded_tag: StyleAtomID,
    namespace: StyleAtomID,
    /// The element's ID as its selectors test it, or none.
    id: StyleAtomID,
    /// The element's ID as it is written, where it has one.
    id_name: Option<StyleAtomID>,
    has_text_content: bool,
    classes: core::ops::Range<usize>,
    attributes: core::ops::Range<usize>,
}

#[derive(Clone, Copy, Default)]
struct ArrivingAttributeName {
    name: StyleAtomID,
    is_known_unread: bool,
    /// The last value interned under this name. The host's atoms keep the string
    /// alive, and what reads its text cannot change while the block is interned.
    last_value: Option<(usize, StyleAtomID)>,
}

/// What the names of one block of arriving elements are published as, with what is found out by name along the way.
/// Names repeat, so what one element answers holds for the next one asking.
struct ArrivingNames<'h> {
    host: &'h DocumentHost,
    fold_ids_and_classes: bool,
    /// The tag, folded tag and namespace atoms of each qualified name of an element.
    kinds: TableByName<(StyleAtomID, StyleAtomID, StyleAtomID), 64>,
    attribute_names: TableByName<ArrivingAttributeName, 32>,
    class_names: TableByName<StyleAtomID, 32>,
    classes: Vec<StyleAtomID>,
    attributes: Vec<AttributeFact>,
}

impl<'h> ArrivingNames<'h> {
    fn new(host: &'h DocumentHost, fold_ids_and_classes: bool) -> Self {
        Self {
            host,
            fold_ids_and_classes,
            kinds: TableByName::default(),
            attribute_names: TableByName::default(),
            class_names: TableByName::default(),
            classes: Vec::new(),
            attributes: Vec::new(),
        }
    }

    fn of(&mut self, element: Element<'_>) -> ElementNames {
        let host = self.host;
        let name = element.core().qualified_name();
        let (tag, folded_tag, namespace) = *self.kinds.get_or_insert(name.identity(), || {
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
                (tag, folded_tag, namespace)
            }
        });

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

        let classes_start = self.classes.len();
        for class in element.classes() {
            // Class names are nonempty tokens. The elements hold them throughout the block.
            let identity = class.raw_identity();
            let atom = *self.class_names.get_or_insert(identity, || {
                // SAFETY: The class is live.
                unsafe { host_atoms::intern_id_or_class(host, identity, self.fold_ids_and_classes) }
            });
            self.classes.push(atom);
        }

        let attributes_start = self.attributes.len();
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

        ElementNames {
            tag,
            folded_tag,
            namespace,
            id,
            id_name,
            has_text_content: element.node().children().any(|child| {
                matches!(child.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE)
                    && !child.data().is_empty()
            }),
            classes: classes_start..self.classes.len(),
            attributes: attributes_start..self.attributes.len(),
        }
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
