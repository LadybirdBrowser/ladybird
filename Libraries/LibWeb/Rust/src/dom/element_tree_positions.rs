/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The tree order of elements as composite order compares them.

use core::cell::Cell;
use core::cmp::Ordering;
use core::ffi::c_void;
use core::ptr::NonNull;

use hashbrown::HashMap;

use super::cssom_view::document_element;
use super::node::NodeCell;
use super::node_directory::unique_id;
use super::node_ref::NodeRef;
use super::queries::{DOCUMENT_POSITION_FOLLOWING, DOCUMENT_POSITION_PRECEDING, compare_document_position};
use super::view_transition_tree::view_transition_tree_root;
use crate::animations::rendering_trace::note_rendering_trace_event;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The tree position of every element of a document by its unique ID, valid for one element tree version.
#[repr(C)]
pub struct ElementTreePositionsField {
    positions: Cell<*mut ElementTreePositions>,
}

const _: () = assert!(size_of::<ElementTreePositionsField>() == 8);

#[derive(Default)]
struct ElementTreePositions {
    by_unique_id: HashMap<i64, u32>,
    version: u64,
    compares_at_version: u32,
    element_count_at_last_walk: u32,
}

impl ElementTreePositionsField {
    pub(super) const fn empty() -> Self {
        Self {
            positions: Cell::new(core::ptr::null_mut()),
        }
    }

    pub(super) fn release(&self) {
        let positions = self.positions.replace(core::ptr::null_mut());
        if !positions.is_null() {
            // SAFETY: The positions were allocated as a Box, and nothing else holds them.
            drop(unsafe { Box::from_raw(positions) });
        }
    }

    #[allow(clippy::mut_from_ref)]
    fn positions_mut(&self) -> &mut ElementTreePositions {
        if self.positions.get().is_null() {
            self.positions.set(Box::into_raw(Box::default()));
        }
        // SAFETY: Only this module reads the positions, and it borrows them once at a time.
        unsafe { &mut *self.positions.get() }
    }
}

fn address(node: NodeRef) -> usize {
    core::ptr::from_ref(node.cell()).addr()
}

fn less_if(less: bool) -> Ordering {
    if less { Ordering::Less } else { Ordering::Greater }
}

/// Compares the host's `DOM::Element`s `first` and `second` in tree order as composite order does, with the tree
/// positions of the node document of `first`.
///
/// # Safety
///
/// The call must be made on the main thread, and both elements must be live.
pub(crate) unsafe fn compare_elements_in_tree_order_for_composite_order(
    first: NonNull<c_void>,
    second: NonNull<c_void>,
) -> Ordering {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, first) = unsafe { main_thread_and_node(first.cast::<NodeCell>().as_ref()) };
    // SAFETY: Guaranteed by the caller.
    let second = unsafe { NodeRef::from_cell(second.cast::<NodeCell>().as_ref(), &main_thread) };
    let document = first.document();

    // NB: Comparisons cost less than a walk of the document until enough of them have gone by at one version of the
    //     tree, which is more of them the more elements the last walk found.
    const MINIMUM_COMPARES_BEFORE_TREE_POSITIONS: u32 = 256;
    let core = first.document_core();
    let positions = core.element_tree_positions().positions_mut();
    let compares_before_tree_positions =
        MINIMUM_COMPARES_BEFORE_TREE_POSITIONS.max(positions.element_count_at_last_walk / 8);

    let compare_in_tree = || {
        note_rendering_trace_event("composite order compared by tree position");
        // NB: compare_document_position() orders elements of different trees by their addresses, which can disagree
        //     with the order of elements within a tree. Elements of other trees than the document's, as of shadow trees
        //     and removed subtrees, sort after the document's instead, by their trees, so that the order is total.
        //     Elements of different documents sort by their documents, whichever document compares them.
        let (first_root, second_root) = (first.root(), second.root());
        if first_root != second_root {
            if first.document() != second.document() {
                return less_if(address(first.document()) < address(second.document()));
            }
            // NB: The elements standing for the view transition pseudo-elements of the document element sort with the
            //     document's, after the document element and before every other element, as the tree positions below
            //     number them.
            let view_transition_root = view_transition_tree_root(document);
            let sorts_with_document = |root| root == document || Some(root) == view_transition_root;
            return match (sorts_with_document(first_root), sorts_with_document(second_root)) {
                (true, true) => {
                    let document_element = view_transition_root.and_then(NodeRef::host);
                    if first_root == document {
                        less_if(Some(first) == document_element)
                    } else {
                        less_if(Some(second) != document_element)
                    }
                }
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => less_if(address(first_root) < address(second_root)),
            };
        }
        let position = compare_document_position(first, second);
        if position & DOCUMENT_POSITION_FOLLOWING != 0 {
            return Ordering::Less;
        }
        if position & DOCUMENT_POSITION_PRECEDING != 0 {
            return Ordering::Greater;
        }
        Ordering::Equal
    };

    let version = core.element_tree_version();
    if positions.version != version {
        positions.version = version;
        positions.by_unique_id.clear();
        positions.compares_at_version = 0;
    }
    if positions.by_unique_id.is_empty() {
        positions.compares_at_version = positions.compares_at_version.wrapping_add(1);
        if positions.compares_at_version <= compares_before_tree_positions {
            return compare_in_tree();
        }
        let mut position = 0;
        let mut number = |main_thread: &mut MainThread<'_>, element: NodeRef| {
            positions.by_unique_id.insert(unique_id(main_thread, element), position);
            position += 1;
        };
        // NB: The elements standing for the view transition pseudo-elements of the document element come after it, and
        //     before its children, as pseudo-elements come after their originating element. The document element is
        //     the first element of the document.
        let mut node = document.next_in_subtree(document);
        if let Some(document_element) = document_element(document) {
            number(&mut main_thread, document_element);
            if let Some(root) = view_transition_tree_root(document) {
                let mut tree_node = root.next_in_subtree(root);
                while let Some(current) = tree_node {
                    number(&mut main_thread, current);
                    tree_node = current.next_in_subtree(root);
                }
            }
            node = document_element.next_in_subtree(document);
        }
        while let Some(current) = node {
            if current.is_element() {
                number(&mut main_thread, current);
            }
            node = current.next_in_subtree(document);
        }
        positions.element_count_at_last_walk = position;
    }

    // NB: An element of another tree, as of a shadow tree, has no position here.
    let first_position = positions.by_unique_id.get(&unique_id(&mut main_thread, first));
    let second_position = positions.by_unique_id.get(&unique_id(&mut main_thread, second));
    match (first_position, second_position) {
        (Some(first_position), Some(second_position)) => less_if(first_position < second_position),
        _ => compare_in_tree(),
    }
}
