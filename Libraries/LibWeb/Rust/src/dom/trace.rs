/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Tracing the fields of DOM objects that Rust defines: every field of the prefixes and cores derives libgc_api's
//! Trace, so that a field that can hold a cell has to be traced, or say what keeps its cell alive, to compile. Rust
//! traces the nodes itself, see node_objects.rs and element_objects.rs, and the visit_edges() of every other DOM object
//! with a core hands the core to the functions here. C++ visits what the opaque OpaqueCxx slots of the prefixes hold.
//!
//! Tracing runs on the threads of the collector while the main thread is stopped, so it only reads.
//!
//! Each field also says whether it records the stores into it (see Trace::edge_stores()), which lets minor collections
//! skip the old nodes of a class whose fields all do. A field that owns memory outside the heap dirties its own card, as
//! it is in the cell, whenever something there changes.

use core::ffi::c_void;
use core::num::NonZeroU32;
use core::ptr::NonNull;

use libgc_api::capi::GCVisitor;
use libgc_api::visitor::EdgeStores;
use libgc_api::{Trace, Visitor};

use super::node::heap_region_base;
use super::node_class::NodeClassId;
use super::prefix::EventTargetPrefix;

/// The start of the cell a GC::Member names, or none for null.
#[inline(always)]
pub(super) fn member_cell_address(compressed: u32) -> Option<NonNull<c_void>> {
    let compressed = NonZeroU32::new(compressed)?;
    let address = libgc_api::member::decompress(heap_region_base(), compressed.get());
    // SAFETY: A compressed pointer decodes to an address in the heap region, which is never null.
    Some(unsafe { NonNull::new_unchecked(core::ptr::with_exposed_provenance_mut(address)) })
}

/// Makes field types that are laid out as GC::Member, a compressed pointer in a Cell<u32>, traceable through their slot.
macro_rules! member_fields {
    ($($type:ty),* $(,)?) => {
        $(
            // SAFETY: The field is a Cell<u32> that holds 0 or the compressed pointer of a live cell.
            unsafe impl libgc_api::MemberSlot for $type {
                #[inline(always)]
                fn slot(&self) -> *const u32 {
                    self.0.as_ptr()
                }

                #[inline(always)]
                fn cell_address(&self) -> Option<core::ptr::NonNull<core::ffi::c_void>> {
                    crate::dom::trace::member_cell_address(self.0.get())
                }
            }

            // SAFETY: Visits the cell the field names, if any.
            unsafe impl libgc_api::Trace for $type {
                #[inline(always)]
                fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
                    visitor.visit_member(self);
                }

                fn edge_stores() -> libgc_api::visitor::EdgeStores {
                    // SAFETY: Everything that stores into such a field does so through store_member().
                    unsafe { libgc_api::visitor::EdgeStores::assume_recorded() }
                }
            }
        )*
    };
}

/// Makes field types that cannot hold cells traceable, as tracing nothing.
macro_rules! fields_without_cells {
    ($($type:ty),* $(,)?) => {
        $(
            // SAFETY: The field holds no cells.
            unsafe impl libgc_api::Trace for $type {
                #[inline(always)]
                fn trace(&self, _: &mut libgc_api::Visitor<'_>) {}

                fn edge_stores() -> libgc_api::visitor::EdgeStores {
                    // SAFETY: The field holds no cells.
                    unsafe { libgc_api::visitor::EdgeStores::assume_no_edges() }
                }
            }
        )*
    };
}

/// Lets minor collections skip the old cells of `allocator`, whose stores are `edge_stores`, while their cards are
/// clean, if all of them are recorded.
///
/// # Safety
///
/// No heap may have allocated from the allocator yet. Every change to the external memory size of its cells must dirty
/// a card of the cell.
pub(super) unsafe fn configure_write_barriers(allocator: &libgc_api::cell::Allocator, edge_stores: EdgeStores) {
    if edge_stores.are_recorded() {
        // SAFETY: The allocator is live, and the rest is guaranteed by the caller.
        unsafe { libgc_api::capi::gc_allocator_set_has_write_barriers(allocator.as_raw(), 0) };
    }
}

pub(crate) use fields_without_cells;
pub(super) use member_fields;

/// A field that holds a GC-allocated wrappable that is no node, such as a DOMTokenList, or null, laid out as C++'s
/// GC::Member: a compressed cell pointer in 32 bits, with 0 for null.
#[derive(Default)]
#[repr(transparent)]
pub(crate) struct WrappableMember(core::cell::Cell<u32>);

member_fields!(WrappableMember);

impl WrappableMember {
    #[inline(always)]
    pub(crate) const fn null() -> Self {
        Self(core::cell::Cell::new(0))
    }

    /// The start of the cell the field holds, if any.
    #[inline(always)]
    pub(crate) fn get(&self) -> Option<NonNull<c_void>> {
        member_cell_address(self.0.get())
    }

    /// Stores null, as GC::Member's assignment of null does, through the write barrier hook.
    #[inline(always)]
    pub(crate) fn clear(&self) {
        libgc_api::member::store_member(&self.0, 0);
    }

    /// Stores the cell that starts at `cell`, as GC::Member's assignment does, through the write barrier hook.
    #[inline(always)]
    pub(crate) fn set(&self, cell: NonNull<c_void>) {
        let compressed = libgc_api::member::compress(heap_region_base(), cell.as_ptr().expose_provenance());
        libgc_api::member::store_member(&self.0, compressed);
    }
}

/// Laid out as C++'s GC::Member<GC::ForeignCell>.
#[repr(transparent)]
pub struct ForeignCellMember(core::cell::Cell<u32>);

member_fields!(ForeignCellMember);

impl ForeignCellMember {
    #[inline(always)]
    pub(super) const fn null() -> Self {
        Self(core::cell::Cell::new(0))
    }

    /// The cell the field holds, if any.
    #[inline(always)]
    pub(crate) fn get(&self) -> Option<NonNull<c_void>> {
        member_cell_address(self.0.get())
    }

    /// Stores the cell that starts at `cell`, as GC::Member's assignment does, through the write barrier hook.
    pub(crate) fn set(&self, cell: NonNull<c_void>) {
        let compressed = libgc_api::member::compress(heap_region_base(), cell.as_ptr().expose_provenance());
        libgc_api::member::store_member(&self.0, compressed);
    }
}

/// An object of an interface that the Rust bindings implement, such as a File, which this crate cannot name. It is held
/// on the stack, which keeps it alive. The bindings check which interface it is of as they read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct InterfaceObjectRef(NonNull<c_void>);

impl InterfaceObjectRef {
    /// # Safety
    ///
    /// `cell` must be the start of the cell of a live object of an interface that the Rust bindings implement.
    #[inline(always)]
    pub unsafe fn from_cell(cell: NonNull<c_void>) -> Self {
        Self(cell)
    }

    /// The start of the cell of the live object.
    #[inline(always)]
    pub fn cell(self) -> NonNull<c_void> {
        self.0
    }
}

/// A field that holds an object of an interface that the Rust bindings implement, or null, laid out as C++'s GC::Member.
#[derive(Default, Trace)]
#[repr(transparent)]
pub(crate) struct InterfaceObjectMember(WrappableMember);

impl InterfaceObjectMember {
    #[inline(always)]
    pub(crate) const fn null() -> Self {
        Self(WrappableMember::null())
    }

    #[inline(always)]
    pub(crate) fn get(&self) -> Option<InterfaceObjectRef> {
        self.0.get().map(InterfaceObjectRef)
    }

    #[inline(always)]
    pub(crate) fn set(&self, object: InterfaceObjectRef) {
        self.0.set(object.0);
    }

    #[inline(always)]
    pub(crate) fn clear(&self) {
        self.0.clear();
    }
}

impl From<InterfaceObjectRef> for InterfaceObjectMember {
    fn from(object: InterfaceObjectRef) -> Self {
        let member = Self::null();
        member.set(object);
        member
    }
}

/// Traces the fields Rust defines of the event target `cell` that is no node: those of its EventTargetPrefix. Every
/// node is an object Rust defines, whose trace traces its prefixes before it calls into the C++ visit_edges() that calls
/// this, see element_objects.rs and node_objects.rs.
///
/// # Safety
///
/// `cell` must be a live event target, and `visitor` a visitor LibGC passed its visit_edges().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_trace_event_target(cell: *const c_void, visitor: *mut GCVisitor) {
    // SAFETY: Guaranteed by the caller.
    let class_id = unsafe { NodeClassId::of_cell(cell) };
    if class_id == NodeClassId::NotANode {
        // SAFETY: Guaranteed by the caller; every event target starts with its EventTargetPrefix.
        unsafe { trace_as::<EventTargetPrefix>(cell, &mut Visitor::from_raw(visitor)) };
    }
}

/// # Safety
///
/// `cell` must start with a live `T`.
#[inline(always)]
unsafe fn trace_as<T: Trace + 'static>(cell: *const c_void, visitor: &mut Visitor<'_>) {
    // SAFETY: Guaranteed by the caller.
    unsafe { &*cell.cast::<T>() }.trace(visitor);
}

#[cfg(test)]
mod tests {
    use crate::gc_test_stubs::RecordingVisitor;

    use super::*;
    use crate::dom::node::Node;
    use crate::dom::node_core::NodeType;
    use crate::dom::prefix::{ElementPrefix, NodePrefix, ShadowRootPrefix, TextPrefix};
    use crate::dom::test_tree::{append_child, node, set_assigned_slot, shadow_root};
    use crate::stage::MainThread;

    /// The cells that tracing `node` visits.
    fn traced(node: Node<'_>) -> Vec<usize> {
        let mut recording = RecordingVisitor::new();
        let visitor = recording.raw();
        let cell = core::ptr::from_ref(node.cell()).cast::<c_void>();
        // SAFETY: The node is live, and the visitor outlives the call.
        unsafe {
            let mut visitor = Visitor::from_raw(visitor);
            if node.is_element() {
                trace_as::<ElementPrefix>(cell, &mut visitor);
            } else if node.class_id() == NodeClassId::ShadowRoot {
                trace_as::<ShadowRootPrefix>(cell, &mut visitor);
            } else if node.class_id().is_a(NodeClassId::Text) {
                trace_as::<TextPrefix>(cell, &mut visitor);
            } else {
                trace_as::<NodePrefix>(cell, &mut visitor);
            }
        }
        recording.take_visited()
    }

    fn address(node: Node<'_>) -> usize {
        core::ptr::from_ref(node.cell()).addr()
    }

    #[test]
    fn an_element_traces_its_tree_its_shadow_root_and_its_slot() {
        let main_thread = MainThread::for_test();
        let parent = node(&main_thread, NodeType::ELEMENT_NODE);
        let element = node(&main_thread, NodeType::ELEMENT_NODE);
        let child = node(&main_thread, NodeType::TEXT_NODE);
        let slot = node(&main_thread, NodeType::ELEMENT_NODE);
        append_child(parent, element);
        append_child(element, child);
        let shadow_root = shadow_root(&main_thread, element);
        set_assigned_slot(element, slot);

        let visited = traced(element);
        for expected in [parent, child, shadow_root, slot] {
            assert!(visited.contains(&address(expected)));
        }
        // NB: The first and last child are the same node, which each of them visits.
        assert_eq!(visited.iter().filter(|&&cell| cell == address(child)).count(), 2);
    }

    #[test]
    fn a_text_node_traces_its_parent_and_its_slot_and_a_shadow_root_its_host() {
        let main_thread = MainThread::for_test();
        let parent = node(&main_thread, NodeType::ELEMENT_NODE);
        let text = node(&main_thread, NodeType::TEXT_NODE);
        let slot = node(&main_thread, NodeType::ELEMENT_NODE);
        append_child(parent, text);
        set_assigned_slot(text, slot);
        let visited = traced(text);
        assert!(visited.contains(&address(parent)) && visited.contains(&address(slot)));

        let host = node(&main_thread, NodeType::ELEMENT_NODE);
        let shadow_root = shadow_root(&main_thread, host);
        assert!(traced(shadow_root).contains(&address(host)));
    }
}
