/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The SVG elements of a document whose rendering depends on what an ID names: the patterns that inherit from the
//! pattern their href names, the elements whose style names markers, masks or clip paths, and the text that follows the
//! shape its href names.

use crate::dom::element::as_element;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::layout_invalidation::{
    LayoutTreeUpdateReason, LayoutUpdateReason, set_needs_layout_tree_update, set_needs_layout_update,
};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodePointer;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::{BorrowedString, units_equal};
use crate::dom::weak_node::WeakNode;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;
use crate::svg::geometry::republish_attribute_facts;
use crate::svg::paint_servers::referenced_id;
use crate::svg::svg_svg_element::is_active_view_of;
use crate::svg::use_element::{document_references, ensure_document_references};
use ak::{Utf16FlyString, Utf16StringUnits};
use core::cell::{Cell, RefCell};
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};

/// The IDs of the resources that an element names: with its style, its markers, and the masks and the clip path of its
/// CSS box, or with its href, the shape that its text follows.
pub(crate) type ResourceIds = SmallVec<[Utf16FlyString; 3]>;

/// What of an element names resources.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ReferencingStyle {
    /// The style of the element.
    Element,
    /// The styles of the `::before` and `::after` of the element.
    PseudoElements,
    /// The href of a `<textPath>`.
    Href,
}

/// An element, by its address, and what of it names resources.
type StyleKey = (NodePointer, ReferencingStyle);

/// The elements whose styles name an ID.
type StyleReferrers = HashMap<StyleKey, WeakNode>;

/// The elements a document keeps track of, held weakly. A dead element leaves its entries, which the next prune drops.
#[derive(Default)]
pub(crate) struct DocumentReferrers {
    /// The connected patterns of the document, shadow trees included: a pattern's href resolves in the document scope,
    /// so a pattern inside a use element's shadow tree can still inherit from a template in the document.
    patterns: RefCell<HashMap<NodePointer, WeakNode>>,
    /// The IDs that each style that names resources names.
    resource_ids: RefCell<HashMap<StyleKey, (WeakNode, ResourceIds)>>,
    /// The elements whose styles name each ID.
    resource_referrers: RefCell<HashMap<Utf16FlyString, StyleReferrers>>,
    insertions_since_last_prune: Cell<usize>,
}

fn is_live(entry: &WeakNode, node: NodeRef) -> bool {
    entry.get() == Some(node)
}

impl DocumentReferrers {
    fn note_insertion(&self) {
        let insertions = self.insertions_since_last_prune.get() + 1;
        let size = self.patterns.borrow().len() + self.resource_ids.borrow().len();
        if insertions < size.max(64) {
            self.insertions_since_last_prune.set(insertions);
            return;
        }
        self.insertions_since_last_prune.set(0);
        self.patterns.borrow_mut().retain(|_, pattern| pattern.get().is_some());
        self.resource_ids
            .borrow_mut()
            .retain(|_, (element, _)| element.get().is_some());
        self.resource_referrers.borrow_mut().retain(|_, referrers| {
            referrers.retain(|_, referrer| referrer.get().is_some());
            !referrers.is_empty()
        });
    }
}

fn update_pattern_membership(main_thread: &mut MainThread<'_>, pattern: NodeRef) {
    let document = pattern.document();
    let is_registered = document_references(document).is_some_and(|references| {
        references
            .patterns
            .borrow()
            .get(&pattern.pointer())
            .is_some_and(|entry| is_live(entry, pattern))
    });
    if pattern.is_connected() == is_registered {
        return;
    }
    let references = ensure_document_references(main_thread, document);
    // NB: A pattern connecting or disconnecting needs no republication of its own here: one that can be named has an
    //     id, and the id's arrival or departure republishes the patterns that name it.
    if is_registered {
        references.patterns.borrow_mut().remove(&pattern.pointer());
    } else {
        references
            .patterns
            .borrow_mut()
            .insert(pattern.pointer(), WeakNode::new(pattern));
        references.note_insertion();
    }
}

pub(crate) fn pattern_insertion_steps(main_thread: &mut MayRunScript<'_>, pattern: NodeRef) {
    update_pattern_membership(main_thread, pattern);
}

pub(crate) fn pattern_removing_steps(
    tree: &mut TreeChange<'_, '_>,
    pattern: NodeRef,
    _: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    update_pattern_membership(tree, pattern);
}

pub(crate) fn pattern_moving_steps(
    tree: &mut TreeChange<'_, '_>,
    pattern: NodeRef,
    _: IsSubtreeRoot,
    _old_ancestor: NodeRef,
) {
    update_pattern_membership(tree, pattern);
}

fn id_of(main_thread: &MainThread<'_>, element: NodeRef) -> Option<Utf16FlyString> {
    Some(as_element(main_thread, element).id()?.to_fly_string())
}

pub(crate) fn pattern_attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    pattern: NodeRef,
    _name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    // NB: A pattern that names this one inherits the attributes it does not carry, so a change here is a change to
    //     every pattern whose chain passes through this one.
    let Some(references) = document_references(pattern.document()) else {
        return;
    };
    if !references
        .patterns
        .borrow()
        .get(&pattern.pointer())
        .is_some_and(|entry| is_live(entry, pattern))
    {
        return;
    }
    if let Some(id) = id_of(main_thread, pattern) {
        republish_patterns_inheriting_from(main_thread, references, id.as_units());
    }
}

// NB: A <pattern> that names another pattern inherits the attributes it does not carry from it, so its published facts
//     are not a function of its own attributes: anything that changes what an id along its `href` chain names, or what
//     a pattern along that chain carries, changes them. Republish the patterns whose chain passes through `id`.
fn republish_patterns_inheriting_from(
    main_thread: &mut MainThread<'_>,
    references: &DocumentReferrers,
    id: Utf16StringUnits<'_>,
) {
    // NB: The patterns are connected, so their document keeps them alive while they are republished.
    let patterns: Vec<NodeRef> = references
        .patterns
        .borrow()
        .values()
        .filter_map(WeakNode::get)
        .collect();
    republish_patterns_of_chain(main_thread, &patterns, id, &mut HashSet::new());
}

fn republish_patterns_of_chain(
    main_thread: &mut MainThread<'_>,
    patterns: &[NodeRef],
    id: Utf16StringUnits<'_>,
    republished: &mut HashSet<NodePointer>,
) {
    for &pattern in patterns {
        // NB: Each pattern is republished once, which also ends the walk along a cyclic chain.
        let links_to_id = referenced_id(main_thread, pattern)
            .is_some_and(|linked_id| units_equal(Utf16StringUnits::Utf16(&linked_id), id));
        if !links_to_id || !republished.insert(pattern.pointer()) {
            continue;
        }
        republish_attribute_facts(main_thread, pattern);
        if let Some(pattern_id) = id_of(main_thread, pattern) {
            republish_patterns_of_chain(main_thread, patterns, pattern_id.as_units(), republished);
        }
    }
}

pub(crate) fn view_attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    view: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    // NB: An <svg> that has made this element its active view takes its view box and its preserveAspectRatio from here,
    //     so the change has to reach that element's published facts as well as this one's.
    if !matches!(
        name.local_name().raw_identity(),
        ak::fly_string_raw!("viewBox") | ak::fly_string_raw!("preserveAspectRatio")
    ) {
        return;
    }
    with_rooted_nodes(main_thread, |main_thread, svg_elements| {
        for node in view.root().inclusive_descendants() {
            if node.class_id() == NodeClassId::SVGSVGElement {
                svg_elements.push(node);
            }
        }
        for &svg_element in svg_elements.as_slice() {
            republish_attribute_facts(main_thread, svg_element);
            if is_active_view_of(view, svg_element) {
                set_needs_layout_update(main_thread, svg_element, LayoutUpdateReason::SVGViewBoxChange);
            }
        }
    });
}

/// Notes the IDs of the resources that `style` of `element` names, `ids`.
pub(crate) fn set_referenced_resource_ids(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    style: ReferencingStyle,
    ids: ResourceIds,
) {
    let document = element.document();
    let references = match document_references(document) {
        Some(references) => references,
        None if ids.is_empty() => return,
        None => ensure_document_references(main_thread, document),
    };
    let key = (element.pointer(), style);
    let previous = references
        .resource_ids
        .borrow()
        .get(&key)
        .filter(|(entry, _)| is_live(entry, element))
        .map(|(_, previous)| previous.clone())
        .unwrap_or_default();
    if previous == ids {
        return;
    }

    {
        let mut resource_referrers = references.resource_referrers.borrow_mut();
        for previous_id in previous.iter().filter(|previous_id| !ids.contains(previous_id)) {
            if let Some(referrers) = resource_referrers.get_mut(previous_id) {
                referrers.remove(&key);
                if referrers.is_empty() {
                    resource_referrers.remove(previous_id);
                }
            }
        }
        for id in ids.iter().filter(|id| !previous.contains(id)) {
            resource_referrers
                .entry(id.clone())
                .or_default()
                .insert(key, WeakNode::new(element));
        }
    }

    if ids.is_empty() {
        references.resource_ids.borrow_mut().remove(&key);
        return;
    }
    references
        .resource_ids
        .borrow_mut()
        .insert(key, (WeakNode::new(element), ids));
    references.note_insertion();
}

/// Republishes the patterns whose `href` chain passes through `id`, and has the layout trees of the elements whose
/// style names `id` rebuilt, for `id` now names another element in the document `document`, or none.
pub(crate) fn resource_id_changed(main_thread: &mut MainThread<'_>, document: NodeRef, id: &Utf16FlyString) {
    let Some(references) = document_references(document) else {
        return;
    };
    republish_patterns_inheriting_from(main_thread, references, id.as_units());

    for referrer in connected_referrers(references, id, |_| true) {
        set_needs_layout_tree_update(main_thread, referrer, LayoutTreeUpdateReason::SVGResourceContentChange);
    }
}

/// The connected elements that name `id` with what of them `names` takes.
fn connected_referrers(
    references: &DocumentReferrers,
    id: &Utf16FlyString,
    names: impl Fn(ReferencingStyle) -> bool,
) -> Vec<NodeRef> {
    let referrers = references.resource_referrers.borrow();
    let Some(referrers) = referrers.get(id) else {
        return Vec::new();
    };
    referrers
        .iter()
        .filter(|((_, style), _)| names(*style))
        .filter_map(|(_, referrer)| referrer.get())
        .filter(|referrer| referrer.is_connected())
        .collect()
}

/// Has the text that follows the shape `shape` laid out again, for the shape changed.
// NB: The shape may have no box, such as one in a <defs>, or be in another <svg> than the text.
pub(crate) fn followed_shape_changed(main_thread: &mut MainThread<'_>, shape: NodeRef) {
    let Some(references) = document_references(shape.document()) else {
        return;
    };
    let Some(id) = id_of(main_thread, shape) else {
        return;
    };
    for text_path in connected_referrers(references, &id, |style| style == ReferencingStyle::Href) {
        set_needs_layout_update(main_thread, text_path, LayoutUpdateReason::StyleChange);
    }
}
