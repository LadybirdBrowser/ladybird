/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The lists of shadow roots that a document keeps: all whose node document it is, those with slots that need
//! assignment, and those whose counter styles the next style update settles. Each links its shadow roots through their
//! cores, in the order they joined it.
//!
//! A document holds its shadow roots weakly: a shadow root leaves the lists as it is finalized, see
//! [`super::shadow_root::finalize`].

use core::cell::Cell;
use core::num::NonZeroU32;

use super::entry_node::EntryNode;
use super::node_core::NodePointer;
use super::node_ref::NodeRef;
use super::node_ref::RawNullableNodeRef;
use super::shadow_root::core_of;

#[derive(Clone, Copy)]
pub(crate) enum ShadowRootList {
    All,
    NeedingSlotAssignment,
    WithCounterStylesToSettle,
}

pub const SHADOW_ROOT_LIST_COUNT: usize = 3;

/// A shadow root or null, held weakly, as its compressed pointer.
#[derive(Default)]
#[repr(transparent)]
pub struct ShadowRootLink(Cell<u32>);

impl ShadowRootLink {
    fn get(&self) -> Option<NodeRef> {
        // SAFETY: A shadow root leaves the lists before it is destroyed, and no node moves.
        NonZeroU32::new(self.0.get())
            .map(|link| unsafe { NodeRef::from_pointer(NodePointer::from_compressed(link.get())) })
    }

    fn set(&self, shadow_root: Option<NodeRef>) {
        self.0
            .set(shadow_root.map_or(0, |shadow_root| shadow_root.pointer().compressed()));
    }
}

#[derive(Default)]
#[repr(C)]
pub struct ShadowRootListEnds {
    first: ShadowRootLink,
    last: ShadowRootLink,
}

/// The ends of the lists of a document, by [`ShadowRootList`].
#[derive(Default)]
#[repr(C)]
pub struct ShadowRootLists {
    ends: [ShadowRootListEnds; SHADOW_ROOT_LIST_COUNT],
}

#[repr(C)]
pub struct ShadowRootNeighbours {
    previous: ShadowRootLink,
    next: ShadowRootLink,
}

/// The neighbours of a shadow root in the lists of its document, by [`ShadowRootList`].
#[repr(C)]
pub struct ShadowRootLinks {
    neighbours: [ShadowRootNeighbours; SHADOW_ROOT_LIST_COUNT],
}

impl ShadowRootLinks {
    pub(super) const fn new() -> Self {
        Self {
            neighbours: [const {
                ShadowRootNeighbours {
                    previous: ShadowRootLink(Cell::new(0)),
                    next: ShadowRootLink(Cell::new(0)),
                }
            }; SHADOW_ROOT_LIST_COUNT],
        }
    }
}

fn ends(document: &NodeRef, list: ShadowRootList) -> &ShadowRootListEnds {
    &document.document_core().shadow_roots().ends[list as usize]
}

fn neighbours(shadow_root: &NodeRef, list: ShadowRootList) -> &ShadowRootNeighbours {
    &core_of(shadow_root).document_links().neighbours[list as usize]
}

pub(crate) fn first(document: NodeRef, list: ShadowRootList) -> Option<NodeRef> {
    ends(&document, list).first.get()
}

fn next(shadow_root: NodeRef, list: ShadowRootList) -> Option<NodeRef> {
    neighbours(&shadow_root, list).next.get()
}

fn contains(document: NodeRef, list: ShadowRootList, shadow_root: NodeRef) -> bool {
    neighbours(&shadow_root, list).previous.get().is_some() || first(document, list) == Some(shadow_root)
}

/// Adds `shadow_root` at the end of `list` of `document`, unless it is in it.
pub(crate) fn append(document: NodeRef, list: ShadowRootList, shadow_root: NodeRef) {
    if contains(document, list, shadow_root) {
        return;
    }
    let ends = ends(&document, list);
    let last = ends.last.get();
    neighbours(&shadow_root, list).previous.set(last);
    match last {
        Some(last) => neighbours(&last, list).next.set(Some(shadow_root)),
        None => ends.first.set(Some(shadow_root)),
    }
    ends.last.set(Some(shadow_root));
}

/// Takes `shadow_root` out of `list` of `document`, if it is in it.
pub(crate) fn remove(document: NodeRef, list: ShadowRootList, shadow_root: NodeRef) {
    if !contains(document, list, shadow_root) {
        return;
    }
    let ends = ends(&document, list);
    let links = neighbours(&shadow_root, list);
    let (previous, next) = (links.previous.get(), links.next.get());
    links.previous.set(None);
    links.next.set(None);
    match previous {
        Some(previous) => neighbours(&previous, list).next.set(next),
        None => ends.first.set(next),
    }
    match next {
        Some(next) => neighbours(&next, list).previous.set(previous),
        None => ends.last.set(previous),
    }
}

/// The shadow roots whose node document is `document`, none of which may leave it meanwhile.
pub(crate) fn shadow_roots(document: NodeRef) -> impl Iterator<Item = NodeRef> {
    core::iter::successors(first(document, ShadowRootList::All), |shadow_root| {
        next(*shadow_root, ShadowRootList::All)
    })
}

/// For DOM::Document::for_each_shadow_root().
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_first_shadow_root(document: EntryNode<'_>) -> RawNullableNodeRef {
    let (_, document) = document.enter();
    first(document, ShadowRootList::All).into()
}

/// For DOM::Document::for_each_shadow_root().
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_next_shadow_root(shadow_root: EntryNode<'_>) -> RawNullableNodeRef {
    let (_, shadow_root) = shadow_root.enter();
    next(shadow_root, ShadowRootList::All).into()
}
