/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The registered observer lists of nodes, and queuing mutation records for the observers on them.
//! https://dom.spec.whatwg.org/#mutation-observers
//!
//! A node keeps its registered observer list in a [`RegisteredObserverList`] that Rust owns, at a fixed place in the
//! node's rare data, which C++ allocates as the node first needs it and has Rust free as it destroys it. The node's
//! NodePrefix traces the observers of the list, and the sources of its transient registered observers, as owned slots,
//! see [`RareDataField`]. Each entry keeps its options as OBSERVE_* flags and its attribute filter as interned strings.
//!
//! A transient registered observer's source is the registered observer whose observer is the transient one's in the
//! registered observer list of a node, which holds at most one that is not transient for each observer, so an entry
//! keeps that node as its source.
//!
//! What the cores keep beyond the lists are flags: on each node, NODE_HAS_REGISTERED_OBSERVERS, which is set while the
//! node's list holds registered observers, transient ones too; and on each document, which record types its observers
//! have ever asked for, and whether something but its observers hears of every mutation in it.
//!
//! The MutationObserver objects, their record queues, the MutationRecord objects and the mutation observer microtask
//! are the bindings crate's, which changes the lists through the functions here: queuing a mutation record works out
//! the interested observers here, and calls into the bindings, see [`MutationObserverHooks`], only when there are some.

use crate::dom::entry_node::EntryNode;
use crate::html::document_accessibility;
use crate::stage::OnMainThread;
use core::cell::Cell;
use std::sync::OnceLock;

use libgc_api::Trace;
use libgc_api::member::store_member;
use libgc_api::visitor::EdgeStores;

use super::element_core::ElementRareCore;
use super::element_core::RARE_DATA_ELEMENT_CORE_OFFSET;
use super::hooks;
use super::node::NodeCell;
use super::node::heap_region_base;
use super::node_core::DOCUMENT_HAS_MUTATION_LISTENER;
use super::node_core::DOCUMENT_OBSERVES_ATTRIBUTES;
use super::node_core::DOCUMENT_OBSERVES_CHARACTER_DATA;
use super::node_core::DOCUMENT_OBSERVES_CHILD_LIST;
use super::node_core::NodeMember;
use super::node_ref::NodeRef;
use super::rare_extras::RARE_DATA_EXTRAS_OFFSET;
use super::rare_extras::RareExtrasField;
use super::raw_buffer::RawBuffer;
use super::trace::member_cell_address;
use crate::stage::MainThread;

// The options of a registered observer, a bit each in its options byte. Each is set where the option is true, and clear
// where it does not exist or is false.
// https://dom.spec.whatwg.org/#dictdef-mutationobserverinit

/// options["childList"]
pub const OBSERVE_CHILD_LIST: u8 = 1 << 0;
/// options["attributes"]
pub const OBSERVE_ATTRIBUTES: u8 = 1 << 1;
/// options["characterData"]
pub const OBSERVE_CHARACTER_DATA: u8 = 1 << 2;
/// options["subtree"]
pub const OBSERVE_SUBTREE: u8 = 1 << 3;
/// options["attributeOldValue"]
pub const OBSERVE_ATTRIBUTE_OLD_VALUE: u8 = 1 << 4;
/// options["characterDataOldValue"]
pub const OBSERVE_CHARACTER_DATA_OLD_VALUE: u8 = 1 << 5;
/// Whether options["attributeFilter"] exists.
pub const OBSERVE_HAS_ATTRIBUTE_FILTER: u8 = 1 << 6;

/// Where Node::RareData keeps its registered observer list, in bytes from its start, after its vtable pointer, which
/// Node.h asserts.
pub const RARE_DATA_REGISTERED_OBSERVER_LIST_OFFSET: usize = 8;

/// The type of a mutation record.
/// https://dom.spec.whatwg.org/#dom-mutationrecord-type
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutationRecordType {
    /// "childList"
    ChildList,
    /// "attributes"
    Attributes,
    /// "characterData"
    CharacterData,
}

/// What a mutation record is made from beyond its target and its nodes, as C++ reads it: the raw words of the interned
/// attribute name and namespace, 0 for null, and of the old value, which is null where `old_value_is_null` says so.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MutationRecordFacts {
    pub name: usize,
    pub namespace_uri: usize,
    pub old_value: usize,
    pub record_type: MutationRecordType,
    pub old_value_is_null: bool,
}

/// What a mutation record is made of, which is the same for all its interested observers but for the oldValue.
pub struct NewMutationRecord<'a> {
    pub record_type: MutationRecordType,
    pub target: NodeRef,
    pub attribute_name: Option<ak::Utf16FlyString>,
    pub attribute_namespace: Option<ak::Utf16FlyString>,
    /// The oldValue of the records whose observers map to it rather than to null.
    pub old_value: Option<ak::Utf16String>,
    pub added_nodes: &'a [NodeRef],
    pub removed_nodes: &'a [NodeRef],
    pub previous_sibling: Option<NodeRef>,
    pub next_sibling: Option<NodeRef>,
}

/// An observer that is interested in a mutation record, and whether its record's oldValue is the old value rather
/// than null.
#[derive(Clone, Copy)]
pub struct InterestedObserver<'a> {
    pub observer: &'a MutationObserverCell,
    pub mapped_old_value: bool,
}

/// What the Rust bindings, which keep the state of the observers and of the agent, do for mutation observers. They
/// register it with [`register_mutation_observer_hooks`]. None of the functions runs script or changes the tree.
pub struct MutationObserverHooks {
    /// Steps 5 and 6 of queuing a mutation record, for the interested observers, of which there is one at least.
    /// https://dom.spec.whatwg.org/#queue-a-mutation-record
    pub enqueue_mutation_records: fn(&NewMutationRecord<'_>, &[InterestedObserver<'_>]),
    /// Steps 1.6 to 1.8 of adding transient registered observers, for the observer of a new transient registered
    /// observer of the node.
    /// https://dom.spec.whatwg.org/#add-transient-registered-observers
    pub transient_registered_observer_added: fn(&MutationObserverCell, &NodeCell),
    /// https://dom.spec.whatwg.org/#signal-a-slot-change
    pub signal_a_slot_change: fn(slot: &NodeCell),
}

static HOOKS: OnceLock<MutationObserverHooks> = OnceLock::new();

pub(super) fn hooks() -> &'static MutationObserverHooks {
    HOOKS
        .get()
        .expect("the bindings register the mutation observer hooks before any node exists")
}

/// Registers what the bindings do for mutation observers, which each agent does as it starts. All of them register the
/// same hooks, of which the first stay.
pub fn register_mutation_observer_hooks(hooks: MutationObserverHooks) {
    HOOKS.get_or_init(|| hooks);
}

/// An opaque MutationObserver, a cell of the bindings crate.
#[repr(C)]
pub struct MutationObserverCell {
    _opaque: core::cell::UnsafeCell<[u8; 0]>,
    _owned_by_cpp: core::marker::PhantomData<(*mut u8, core::marker::PhantomPinned)>,
}

/// A field that holds a MutationObserver, laid out as a compressed pointer to a cell of the bindings crate.
#[repr(transparent)]
pub struct MutationObserverMember(Cell<u32>);

super::trace::member_fields!(MutationObserverMember);

impl MutationObserverMember {
    #[inline(always)]
    fn compressed(&self) -> u32 {
        self.0.get()
    }

    #[inline(always)]
    fn set(&self, compressed: u32) {
        store_member(&self.0, compressed);
    }
}

/// The compressed pointer of the MutationObserver whose cell starts at `observer`.
#[inline(always)]
fn compress_observer(observer: &MutationObserverCell) -> u32 {
    libgc_api::member::compress(heap_region_base(), core::ptr::from_ref(observer).addr())
}

/// A registered observer, as an entry of a [`RegisteredObserverList`].
/// https://dom.spec.whatwg.org/#registered-observer
#[repr(C)]
pub struct RegisteredObserver {
    /// https://dom.spec.whatwg.org/#registered-observer-observer
    observer: MutationObserverMember,
    /// For a transient registered observer, the node whose registered observer list holds its source, see the module
    /// documentation; null for a registered observer that is not transient.
    /// https://dom.spec.whatwg.org/#transient-registered-observer-source
    source: NodeMember,
    /// The number of strings of the attribute filter.
    attribute_filter_length: Cell<u32>,
    /// https://dom.spec.whatwg.org/#registered-observer-options, as OBSERVE_* flags.
    options: Cell<u8>,
    /// The strings of options["attributeFilter"], as the raw words of the interned strings, whose references the entry
    /// holds, in a buffer Rust allocates, or null where it has none.
    attribute_filter: Cell<*mut usize>,
}

const _: () = assert!(size_of::<RegisteredObserver>() == 24 && align_of::<RegisteredObserver>() == 8);

// SAFETY: Visits the observer and the source of the entry.
unsafe impl Trace for RegisteredObserver {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        visitor.visit_member(&self.observer);
        visitor.visit_member(&self.source);
    }
}

/// What a registered observer is made of, which append_registered_observer() writes into a new entry.
struct RegisteredObserverInit {
    observer: u32,
    source: Option<NodeRef>,
    options: u8,
    attribute_filter: Vec<ak::Utf16FlyString>,
}

impl RegisteredObserver {
    /// Whether a record made of `facts` reaches the registered observer, on the target where `is_target` says so, and
    /// on an ancestor of the target otherwise: step 3.2 of queuing a mutation record.
    /// https://dom.spec.whatwg.org/#queue-a-mutation-record
    #[inline(always)]
    fn hears(&self, is_target: bool, facts: &MutationRecordFacts) -> bool {
        let options = self.options.get();
        let record_type = facts.record_type;

        // 2. If none of the following are true
        //    - node is not target and options["subtree"] is false
        //    - type is "attributes" and options["attributes"] either does not exist or is false
        //    - type is "attributes", options["attributeFilter"] exists, and options["attributeFilter"] does not contain
        //      name or namespace is non-null
        //    - type is "characterData" and options["characterData"] either does not exist or is false
        //    - type is "childList" and options["childList"] is false
        //    then:
        // NB: Interned strings are equal when their raw words are.
        !((!is_target && options & OBSERVE_SUBTREE == 0)
            || (record_type == MutationRecordType::Attributes && options & OBSERVE_ATTRIBUTES == 0)
            || (record_type == MutationRecordType::Attributes
                && options & OBSERVE_HAS_ATTRIBUTE_FILTER != 0
                && (!self.attribute_filter().contains(&facts.name) || facts.namespace_uri != 0))
            || (record_type == MutationRecordType::CharacterData && options & OBSERVE_CHARACTER_DATA == 0)
            || (record_type == MutationRecordType::ChildList && options & OBSERVE_CHILD_LIST == 0))
    }

    /// The observer, which the entry keeps alive.
    #[inline(always)]
    fn observer(&self) -> &MutationObserverCell {
        let cell = member_cell_address(self.observer.compressed()).expect("a registered observer has an observer");
        // SAFETY: The field holds the cell of a MutationObserver, which it keeps alive.
        unsafe { cell.cast().as_ref() }
    }

    #[inline(always)]
    fn is_transient(&self) -> bool {
        self.source.get().is_some()
    }

    #[inline(always)]
    fn is_source(&self, source: NodeRef) -> bool {
        self.source.get() == Some(source.pointer())
    }

    /// The raw words of the strings of the attribute filter.
    #[inline(always)]
    fn attribute_filter(&self) -> &[usize] {
        // SAFETY: The buffer holds `attribute_filter_length` strings, or is null where it holds none.
        unsafe { ak::slice_from_raw_parts(self.attribute_filter.get(), self.attribute_filter_length.get() as usize) }
    }

    /// A copy of the attribute filter, which holds references of its own to the strings.
    fn clone_attribute_filter(&self) -> Vec<ak::Utf16FlyString> {
        self.attribute_filter()
            .iter()
            // SAFETY: The entry holds a reference to each string.
            .map(|&raw| unsafe { ak::Utf16FlyString::from_raw_borrowed(raw) })
            .collect()
    }

    /// Gives the entry the options `options` and the attribute filter `attribute_filter`, dropping its old filter.
    fn set_options(&self, options: u8, attribute_filter: Vec<ak::Utf16FlyString>) {
        self.release_attribute_filter();
        self.options.set(options);
        if attribute_filter.is_empty() {
            return;
        }
        let raw: Box<[usize]> = attribute_filter.into_iter().map(ak::Utf16FlyString::into_raw).collect();
        self.attribute_filter_length
            .set(u32::try_from(raw.len()).expect("an attribute filter is never that long"));
        self.attribute_filter.set(Box::into_raw(raw).cast());
    }

    /// Drops the attribute filter, and the references it holds.
    fn release_attribute_filter(&self) {
        let pointer = self.attribute_filter.replace(core::ptr::null_mut());
        let length = self.attribute_filter_length.replace(0) as usize;
        if pointer.is_null() {
            return;
        }
        // SAFETY: The buffer is a boxed slice of `length` raw words, each of which holds a reference to its string.
        let raw = unsafe { Box::from_raw(core::ptr::slice_from_raw_parts_mut(pointer, length)) };
        for &word in &raw {
            // SAFETY: The word holds a reference to its string, which passes to the string dropped here.
            drop(unsafe { ak::Utf16FlyString::from_raw_owned(word) });
        }
    }
}

/// A node's registered observer list, laid out as Node::RareData keeps it: the entries in a buffer Rust allocates, as
/// many as the size, with room for the capacity. Only Rust writes it. C++ has Rust free the buffer as it destroys the
/// rare data.
/// https://dom.spec.whatwg.org/#registered-observer-list
#[repr(transparent)]
pub struct RegisteredObserverList(RawBuffer<RegisteredObserver>);

// SAFETY: Visits the observer and the source of every entry of the list in place.
unsafe impl Trace for RegisteredObserverList {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        for entry in self.entries() {
            entry.trace(visitor);
        }
    }
}

impl RegisteredObserverList {
    #[inline(always)]
    fn len(&self) -> usize {
        self.0.len()
    }

    /// The entries, read for as long as the list is borrowed, during which nothing may call into C++.
    #[inline(always)]
    fn entries(&self) -> &[RegisteredObserver] {
        // SAFETY: Nothing grows or frees the buffer while the list is borrowed.
        unsafe { self.0.as_slice() }
    }

    fn push(&self, init: RegisteredObserverInit) {
        let size = self.len();
        self.0.reserve(size + 1, 2);
        // SAFETY: The buffer has room for one more entry past the `size` it holds.
        let entry = unsafe {
            let slot = self.0.as_ptr().add(size);
            slot.write(RegisteredObserver {
                observer: MutationObserverMember(Cell::new(0)),
                source: NodeMember::null(),
                attribute_filter_length: Cell::new(0),
                options: Cell::new(0),
                attribute_filter: Cell::new(core::ptr::null_mut()),
            });
            &*slot
        };
        entry.observer.set(init.observer);
        entry.source.set(init.source.map(NodeRef::pointer));
        entry.set_options(init.options, init.attribute_filter);
        // NB: The entry counts, and so the node traces it, only once it is written.
        // SAFETY: The entry past the `size` the buffer held is written.
        unsafe { self.0.set_len(size + 1) };
    }

    /// Removes the entries for which `predicate` answers true, keeping the order of the others.
    fn remove_all_matching(&self, mut predicate: impl FnMut(&RegisteredObserver) -> bool) {
        let size = self.len();
        let items = self.0.as_ptr();
        let mut kept = 0;
        for index in 0..size {
            // SAFETY: The buffer holds `size` entries, and `kept` is at most `index`.
            unsafe {
                let entry = &*items.add(index);
                if predicate(entry) {
                    entry.release_attribute_filter();
                    continue;
                }
                if kept != index {
                    core::ptr::copy_nonoverlapping(items.add(index), items.add(kept), 1);
                }
            }
            kept += 1;
        }
        // SAFETY: The buffer holds the `kept` entries that moved down.
        unsafe { self.0.set_len(kept) };
    }
}

/// DOM::Node::m_rare_data, an OwnPtr<Node::RareData> that C++ allocates and frees, and which keeps the node's
/// registered observer list at RARE_DATA_REGISTERED_OBSERVER_LIST_OFFSET, and the field that points at the extras Rust
/// keeps for the node at RARE_DATA_EXTRAS_OFFSET.
#[repr(transparent)]
pub struct RareDataField(Cell<*mut u8>);

// SAFETY: Visits the entries of the registered observer list as owned slots, and the extras of the node. Only
//         the DOM algorithms write the list while the node lives, and C++ frees it as it destroys the node, never in a
//         finalizer.
unsafe impl Trace for RareDataField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if self.is_null() {
            return;
        }
        // NB: C++ and Rust store into the rare data all over, which is outside the heap, so a node that has some stays
        //     remembered. Whatever gives a node its rare data dirties it for the first time.
        // SAFETY: The field is in a live node, which is traced on the thread that owns its heap once it has rare data.
        unsafe { libgc_api::member::remember(self) };
        if let Some(list) = self.registered_observer_list() {
            // SAFETY: See above.
            unsafe { visitor.visit_owned_slots(list) };
        }
        if let Some(extras) = self.extras_field() {
            extras.trace(visitor);
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: trace() dirties the field while there is rare data, so every minor collection visits such a node.
        unsafe { EdgeStores::assume_recorded() }
    }
}

impl RareDataField {
    /// A null OwnPtr.
    #[inline(always)]
    pub(super) const fn null() -> Self {
        Self(Cell::new(core::ptr::null_mut()))
    }

    /// Whether the node has no rare data.
    #[inline(always)]
    pub(crate) fn is_null(&self) -> bool {
        self.0.get().is_null()
    }

    /// The registered observer list of the rare data, or none where the node has no rare data.
    #[inline(always)]
    pub(super) fn registered_observer_list<'a>(&self) -> Option<&'a RegisteredObserverList> {
        let rare_data = self.0.get();
        if rare_data.is_null() {
            return None;
        }
        // SAFETY: Node::RareData keeps its list at the offset, which Node.h asserts, and lives as long as its node.
        Some(unsafe { &*rare_data.add(RARE_DATA_REGISTERED_OBSERVER_LIST_OFFSET).cast() })
    }

    /// The field that points at the extras of the node, or none where the node has no rare data.
    #[inline(always)]
    pub(super) fn extras_field<'a>(&self) -> Option<&'a RareExtrasField> {
        let rare_data = self.0.get();
        if rare_data.is_null() {
            return None;
        }
        // SAFETY: Node::RareData keeps the field at the offset, which Node.cpp asserts, and lives as long as its node.
        Some(unsafe { &*rare_data.add(RARE_DATA_EXTRAS_OFFSET).cast() })
    }

    /// The GC::Member at `offset` in the rare data, one of the collections it keeps, or none where the node has no rare
    /// data.
    #[inline(always)]
    pub(super) fn collection_slot<'a>(&self, offset: usize) -> Option<&'a Cell<u32>> {
        let rare_data = self.0.get();
        if rare_data.is_null() {
            return None;
        }
        // SAFETY: Node::RareData keeps the member at the offset, which Node.cpp asserts, and lives as long as its node.
        Some(unsafe { &*rare_data.add(offset).cast() })
    }

    /// The core of the rare data of an element, or none where it has no rare data.
    ///
    /// # Safety
    ///
    /// The field must be that of an element.
    #[inline(always)]
    pub(super) unsafe fn element_rare_core<'a>(&self) -> Option<&'a ElementRareCore> {
        let rare_data = self.0.get();
        if rare_data.is_null() {
            return None;
        }
        // SAFETY: Element::RareData keeps the core at the offset, which Element.cpp asserts, and lives as long as its
        //         element.
        Some(unsafe { &*rare_data.add(RARE_DATA_ELEMENT_CORE_OFFSET).cast() })
    }

    /// Points the field at `rare_data`, for a test tree, which owns it.
    #[cfg(test)]
    pub(crate) fn set_for_test(&self, rare_data: *mut u8) {
        self.0.set(rare_data);
    }
}

/// The registered observer list of `node`, or none where it has none yet.
#[inline(always)]
fn registered_observer_list<'a>(node: NodeRef) -> Option<&'a RegisteredObserverList> {
    node.rare_data().registered_observer_list()
}

/// Appends a new registered observer made of `init` to `node`'s registered observer list. The document of `node`
/// notes the record types it asks for.
fn append_registered_observer(main_thread: &mut MainThread<'_>, node: NodeRef, init: RegisteredObserverInit) {
    let options = init.options;
    if registered_observer_list(node).is_none() {
        hooks::ensure_rare_data(main_thread, node);
    }
    registered_observer_list(node)
        .expect("a node has rare data once it was ensured")
        .push(init);
    node.core().set_has_registered_observers(true);
    note_observed_types(node, options);
    node.document_core().count_registered_observer_append();
}

/// Has the document of `node` note the record types a registered observer with the options `options` asks for.
#[inline(always)]
fn note_observed_types(node: NodeRef, options: u8) {
    let mut flags = 0;
    if options & OBSERVE_CHILD_LIST != 0 {
        flags |= DOCUMENT_OBSERVES_CHILD_LIST;
    }
    if options & OBSERVE_ATTRIBUTES != 0 {
        flags |= DOCUMENT_OBSERVES_ATTRIBUTES;
    }
    if options & OBSERVE_CHARACTER_DATA != 0 {
        flags |= DOCUMENT_OBSERVES_CHARACTER_DATA;
    }
    node.document_core().add_flags(flags);
}

/// Has the node document of `node` note the record types the registered observers of `node` ask for, as the node is
/// adopted into it.
pub(super) fn note_observed_types_of_registered_observers(node: NodeRef) {
    let options = registered_observer_list(node).map_or(0, |list| {
        list.entries()
            .iter()
            .fold(0, |options, entry| options | entry.options.get())
    });
    note_observed_types(node, options);
}

/// Removes the registered observers for which `predicate` answers true from `node`'s registered observer list.
fn remove_registered_observers(node: NodeRef, predicate: impl FnMut(&RegisteredObserver) -> bool) {
    let Some(list) = registered_observer_list(node) else {
        return;
    };
    list.remove_all_matching(predicate);
    if list.len() == 0 {
        node.core().set_has_registered_observers(false);
    }
}

/// Whether `node` or one of its ancestors has registered observers.
#[inline(always)]
pub(crate) fn has_observed_inclusive_ancestor(node: NodeRef) -> bool {
    let mut current = Some(node);
    while let Some(node) = current {
        if node.core().has_registered_observers() {
            return true;
        }
        current = node.parent();
    }
    false
}

/// The DOCUMENT_OBSERVES_* flags of all types of records.
const DOCUMENT_OBSERVES_ANY: u8 =
    DOCUMENT_OBSERVES_CHILD_LIST | DOCUMENT_OBSERVES_ATTRIBUTES | DOCUMENT_OBSERVES_CHARACTER_DATA;

/// The DOCUMENT_OBSERVES_* flag of records of `record_type`.
#[inline(always)]
fn observes_flag(record_type: MutationRecordType) -> u8 {
    match record_type {
        MutationRecordType::ChildList => DOCUMENT_OBSERVES_CHILD_LIST,
        MutationRecordType::Attributes => DOCUMENT_OBSERVES_ATTRIBUTES,
        MutationRecordType::CharacterData => DOCUMENT_OBSERVES_CHARACTER_DATA,
    }
}

/// Whether queuing a mutation record of `record_type` for `target` could reach an observer: the document's observers
/// have asked for its type, and an inclusive ancestor of the target has registered observers, without which
/// interestedObservers stays empty.
#[inline(always)]
fn record_may_reach_an_observer(target: NodeRef, record_type: MutationRecordType) -> bool {
    target.document_core().flags() & observes_flag(record_type) != 0 && has_observed_inclusive_ancestor(target)
}

/// https://dom.spec.whatwg.org/#queue-a-mutation-record
///
/// `facts` holds the type, name, namespace and oldValue. The caller roots the nodes of `added_nodes` and
/// `removed_nodes`.
#[inline(always)]
pub(crate) fn queue_a_mutation_record(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    facts: &MutationRecordFacts,
    added_nodes: &[NodeRef],
    removed_nodes: &[NodeRef],
    previous_sibling: Option<NodeRef>,
    next_sibling: Option<NodeRef>,
) {
    // OPTIMIZATION: Without anyone in the document who hears of every mutation, and without an observer of this type in
    //               it, nothing hears of the record, which one test of the document's flags tells where the record is
    //               queued.
    if target.document_core().flags() & (DOCUMENT_HAS_MUTATION_LISTENER | observes_flag(facts.record_type)) == 0 {
        return;
    }
    queue_a_mutation_record_for_listeners_or_observers(
        main_thread,
        target,
        facts,
        added_nodes,
        removed_nodes,
        previous_sibling,
        next_sibling,
    );
}

/// The steps of queue_a_mutation_record() for a document with someone who hears of every mutation, or with an observer
/// of the record's type.
/// https://dom.spec.whatwg.org/#queue-a-mutation-record
#[inline(never)]
fn queue_a_mutation_record_for_listeners_or_observers(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    facts: &MutationRecordFacts,
    added_nodes: &[NodeRef],
    removed_nodes: &[NodeRef],
    previous_sibling: Option<NodeRef>,
    next_sibling: Option<NodeRef>,
) {
    // AD-HOC: An assistive technology, the document's translator and DevTools hear of every mutation in the document,
    //         whether or not any MutationObserver is registered.
    if target.document_core().flags() & DOCUMENT_HAS_MUTATION_LISTENER != 0 {
        document_accessibility::invalidate(main_thread, target, facts.name, added_nodes, removed_nodes);
        hooks::mutation_side_effects(
            main_thread,
            target,
            facts,
            added_nodes,
            removed_nodes,
            previous_sibling,
            next_sibling,
        );
        crate::translation::did_mutate(main_thread, target, facts);
    }

    // OPTIMIZATION: Without an observer of this type in the document, or without registered observers on an inclusive
    //               ancestor of the target, interestedObservers stays empty.
    if !record_may_reach_an_observer(target, facts.record_type) {
        return;
    }

    let record_type = facts.record_type;

    // 1. Let interestedObservers be an empty map.
    // NB: In the order the observers are set in it, with whether each maps to oldValue rather than null.
    let mut interested_observers: Vec<InterestedObserver<'_>> = Vec::new();

    // 2. Let nodes be the inclusive ancestors of target.
    // 3. For each node of nodes, and then for each registered of node's registered observer list:
    let mut current = Some(target);
    while let Some(node) = current {
        for registered in registered_observer_list(node).map_or(&[][..], RegisteredObserverList::entries) {
            // 1. Let options be registered's options.
            let options = registered.options.get();

            // 2. If none of the following are true ... then:
            if !registered.hears(node == target, facts) {
                continue;
            }

            // 1. Let mo be registered's observer.
            let mo = registered.observer();

            // 2. If interestedObservers[mo] does not exist, then set interestedObservers[mo] to null.
            let index = match interested_observers
                .iter()
                .position(|interested| core::ptr::eq(interested.observer, mo))
            {
                Some(index) => index,
                None => {
                    interested_observers.push(InterestedObserver {
                        observer: mo,
                        mapped_old_value: false,
                    });
                    interested_observers.len() - 1
                }
            };

            // 3. If either type is "attributes" and options["attributeOldValue"] is true, or type is "characterData"
            //    and options["characterDataOldValue"] is true, then set interestedObservers[mo] to oldValue.
            if (record_type == MutationRecordType::Attributes && options & OBSERVE_ATTRIBUTE_OLD_VALUE != 0)
                || (record_type == MutationRecordType::CharacterData && options & OBSERVE_CHARACTER_DATA_OLD_VALUE != 0)
            {
                interested_observers[index].mapped_old_value = true;
            }
        }
        current = node.parent();
    }

    // 4. If interestedObservers is empty, then return.
    if interested_observers.is_empty() {
        return;
    }

    // 5. For each observer → mappedOldValue of interestedObservers:
    //    1. Let record be a new MutationRecord object with its type set to type, target set to target, attributeName
    //       set to name, attributeNamespace set to namespace, oldValue set to mappedOldValue, addedNodes set to
    //       addedNodes, removedNodes set to removedNodes, previousSibling set to previousSibling, and nextSibling set
    //       to nextSibling.
    //    2. Enqueue record to observer's record queue.
    //    3. Append observer to the surrounding agent's pending mutation observers.
    // 6. Queue a mutation observer microtask.
    // NB: The bindings, which keep the records and the agent's pending mutation observers, do these steps.
    // SAFETY: The caller holds the strings of the facts.
    let (attribute_name, attribute_namespace, old_value) = unsafe {
        (
            (facts.name != 0).then(|| ak::Utf16FlyString::from_raw_borrowed(facts.name)),
            (facts.namespace_uri != 0).then(|| ak::Utf16FlyString::from_raw_borrowed(facts.namespace_uri)),
            (!facts.old_value_is_null).then(|| ak::Utf16String::from_raw_borrowed(facts.old_value)),
        )
    };
    let record = NewMutationRecord {
        record_type,
        target,
        attribute_name,
        attribute_namespace,
        old_value,
        added_nodes,
        removed_nodes,
        previous_sibling,
        next_sibling,
    };
    (hooks().enqueue_mutation_records)(&record, &interested_observers);
}

/// https://dom.spec.whatwg.org/#queue-a-tree-mutation-record
///
/// The caller roots the nodes of `added_nodes` and `removed_nodes`.
#[inline]
pub(crate) fn queue_a_tree_mutation_record(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    added_nodes: &[NodeRef],
    removed_nodes: &[NodeRef],
    previous_sibling: Option<NodeRef>,
    next_sibling: Option<NodeRef>,
) {
    // 1. Assert: either addedNodes or removedNodes is not empty.
    debug_assert!(!added_nodes.is_empty() || !removed_nodes.is_empty());

    // 2. Queue a mutation record of "childList" for target with null, null, null, addedNodes, removedNodes,
    //    previousSibling, and nextSibling.
    let facts = MutationRecordFacts {
        name: 0,
        namespace_uri: 0,
        old_value: 0,
        record_type: MutationRecordType::ChildList,
        old_value_is_null: true,
    };
    queue_a_mutation_record(
        main_thread,
        target,
        &facts,
        added_nodes,
        removed_nodes,
        previous_sibling,
        next_sibling,
    );
}

/// Whether adding transient registered observers given a node and `parent` may add any: whether an inclusive ancestor of
/// `parent` has a registered observer. Only script registers an observer.
///
/// OPTIMIZATION: Only the registered observers of parent's inclusive ancestors add any. Every registered observer asks
///               for at least one type of record, which the node document of the node it is registered on has noted,
///               see note_observed_types(). So without a noted type, the document has no registered observer, which
///               one test of its flags tells without the walk up from parent.
#[inline]
pub(crate) fn may_add_transient_registered_observers(parent: NodeRef) -> bool {
    parent.document_core().flags() & DOCUMENT_OBSERVES_ANY != 0 && has_observed_inclusive_ancestor(parent)
}

/// https://dom.spec.whatwg.org/#add-transient-registered-observers
pub(crate) fn add_transient_registered_observers(main_thread: &mut MainThread<'_>, node: NodeRef, parent: NodeRef) {
    // OPTIMIZATION: See may_add_transient_registered_observers().
    if !may_add_transient_registered_observers(parent) {
        return;
    }

    // 1. For each inclusive ancestor inclusiveAncestor of parent, and then for each registered of inclusiveAncestor's
    //    registered observer list:
    let mut current = Some(parent);
    while let Some(inclusive_ancestor) = current {
        let mut index = 0;
        // NB: The list is read again for each registered, as the callbacks below run between them. node is no
        //     inclusive ancestor of parent, so appending to its list leaves this one as it is.
        while let Some(registered) =
            registered_observer_list(inclusive_ancestor).and_then(|list| list.entries().get(index))
        {
            index += 1;

            // 1. If registered's options["subtree"] is false, then continue.
            if registered.options.get() & OBSERVE_SUBTREE == 0 {
                continue;
            }

            // 2. Let observer be registered's observer.
            let observer = registered.observer.compressed();

            // 3. Let source be registered's source if registered is a transient registered observer; otherwise
            //    registered.
            // NB: An entry names its source by the node whose list holds it, see the module documentation.
            let source = match registered.source.get() {
                // SAFETY: The entry keeps its source's node alive.
                Some(source) => unsafe { NodeRef::from_pointer(source) },
                None => inclusive_ancestor,
            };

            // 4. If node's registered observer list contains a transient registered observer whose source is source,
            //    then continue.
            let contains_transient_with_source = registered_observer_list(node).is_some_and(|list| {
                list.entries()
                    .iter()
                    .any(|entry| entry.observer.compressed() == observer && entry.is_source(source))
            });
            if contains_transient_with_source {
                continue;
            }

            // 5. Append a new transient registered observer whose observer is observer, options is source's options, and
            //    source is source to node's registered observer list.
            // NB: A transient registered observer's options are its source's, which it copied, as setting the options
            //     of a registered observer removes the transient ones whose source it is.
            let init = RegisteredObserverInit {
                observer,
                source: Some(source),
                options: registered.options.get(),
                attribute_filter: registered.clone_attribute_filter(),
            };
            append_registered_observer(main_thread, node, init);

            // 6. Append a weak reference to node to observer's transient node set.
            // 7. Append observer to the surrounding agent's pending mutation observers.
            // 8. Queue a mutation observer microtask.
            // NB: The bindings, which keep the state of the observer and of the agent, do these steps.
            (hooks().transient_registered_observer_added)(registered.observer(), node.cell());
        }
        current = inclusive_ancestor.parent();
    }
}

/// Whether queuing an "attributes" record for `element` with the attribute local name whose raw word is `local_name`
/// and a null namespace would reach a registered observer.
///
/// # Safety
///
/// The element and the name must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_attribute_mutation_reaches_an_observer(
    element: EntryNode<'_>,
    local_name: usize,
) -> bool {
    let (_, target) = element.enter();
    if !record_may_reach_an_observer(target, MutationRecordType::Attributes) {
        return false;
    }
    let facts = MutationRecordFacts {
        name: local_name,
        namespace_uri: 0,
        old_value: 0,
        record_type: MutationRecordType::Attributes,
        old_value_is_null: true,
    };
    let mut current = Some(target);
    while let Some(node) = current {
        let entries = registered_observer_list(node).map_or(&[][..], RegisteredObserverList::entries);
        if entries
            .iter()
            .any(|registered| registered.hears(node == target, &facts))
        {
            return true;
        }
        current = node.parent();
    }
    false
}

/// Queues a mutation record of "attributes" for `element` with the attribute local name, namespace and old value
/// whose raw words `facts` holds, « », « », null, and null, for the style attribute, whose value C++ brings up to date
/// later.
/// https://dom.spec.whatwg.org/#queue-a-mutation-record
///
/// # Safety
///
/// The element and the strings of the facts must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_queue_an_attribute_mutation_record(
    element: EntryNode<'_>,
    facts: &MutationRecordFacts,
) {
    let (mut main_thread, target) = element.enter();
    debug_assert!(facts.record_type == MutationRecordType::Attributes);
    queue_a_mutation_record(&mut main_thread, target, facts, &[], &[], None, None);
}

/// Which registered observers remove_registered_observers_of() removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisteredObserversToRemove {
    /// Every registered observer whose observer is the observer.
    All,
    /// The transient registered observers whose observer is the observer.
    Transient,
    /// The transient registered observers whose source is the registered observer of the source node whose observer
    /// is the observer.
    TransientWithSource,
}

/// Whether `target`'s registered observer list holds a registered observer that is not a transient registered
/// observer and whose observer is `observer`, for step 7 of observe().
/// https://dom.spec.whatwg.org/#dom-mutationobserver-observe
pub fn has_registered_observer_of(cx: impl OnMainThread, target: &NodeCell, observer: &MutationObserverCell) -> bool {
    let (_, target) = crate::dom::bindings::main_thread_and_node(cx, target);
    let observer = compress_observer(observer);
    registered_observer_list(target).is_some_and(|list| {
        list.entries()
            .iter()
            .any(|entry| !entry.is_transient() && entry.observer.compressed() == observer)
    })
}

/// Sets the options of the registered observer in `target`'s registered observer list that is not transient and whose
/// observer is `observer` to `options`, OBSERVE_* flags, and `attribute_filter`, for step 8.2 of observe(), or, where
/// there is no such registered observer, appends a new one whose observer is `observer` and options is those, for step
/// 9.1. The document of `target` notes the record types the options ask for.
/// https://dom.spec.whatwg.org/#dom-mutationobserver-observe
pub fn set_registered_observer(
    cx: impl OnMainThread,
    target: &NodeCell,
    observer: &MutationObserverCell,
    options: u8,
    attribute_filter: Vec<ak::Utf16FlyString>,
) {
    let (mut main_thread, target) = crate::dom::bindings::main_thread_and_node(cx, target);
    let observer = compress_observer(observer);
    let registered = registered_observer_list(target).and_then(|list| {
        list.entries()
            .iter()
            .find(|entry| !entry.is_transient() && entry.observer.compressed() == observer)
    });
    match registered {
        Some(registered) => {
            registered.set_options(options, attribute_filter);
            note_observed_types(target, options);
        }
        None => append_registered_observer(
            &mut main_thread,
            target,
            RegisteredObserverInit {
                observer,
                source: None,
                options,
                attribute_filter,
            },
        ),
    }
}

/// Removes the registered observers `which` names whose observer is `observer` from `node`'s registered observer
/// list. `source` is the source node of RegisteredObserversToRemove::TransientWithSource, and null otherwise.
pub fn remove_registered_observers_of(
    cx: impl OnMainThread,
    node: &NodeCell,
    observer: &MutationObserverCell,
    which: RegisteredObserversToRemove,
    source: Option<&NodeCell>,
) {
    let reference = |cell| crate::dom::bindings::node(cx, cell);
    let (node, source) = (reference(node), source.map(reference));
    let observer = compress_observer(observer);
    remove_registered_observers(node, |entry| {
        entry.observer.compressed() == observer
            && match which {
                RegisteredObserversToRemove::All => true,
                RegisteredObserversToRemove::Transient => entry.is_transient(),
                RegisteredObserversToRemove::TransientWithSource => {
                    source.is_some_and(|source| entry.is_source(source))
                }
            }
    });
}

/// Frees the buffer of a registered observer list, and the attribute filters of its entries, as C++ destroys the rare
/// data that holds it.
///
/// # Safety
///
/// The list must be that of rare data that is being destroyed, which nothing reads after this, and the call must be made
/// on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_registered_observer_list_destroy(list: &RegisteredObserverList) {
    for entry in list.entries() {
        entry.release_attribute_filter();
    }
    list.0.free();
}

#[cfg(test)]
mod tests {
    use super::super::element_core::ElementCore;
    use super::super::links::insert_child;
    use super::super::node_core::NodeType;
    use super::super::qualified_name::QualifiedNameField;
    use super::super::test_tree;
    use super::*;
    use crate::stage::MainThread;

    fn element(main_thread: &MainThread<'_>) -> NodeRef {
        let core = ElementCore::for_test(QualifiedNameField::for_test("div", None));
        NodeRef::from(test_tree::element(main_thread, core).node())
    }

    #[test]
    fn a_tree_mutation_record_may_reach_only_observers_of_ancestors_that_ask_for_it() {
        let mut main_thread = MainThread::for_test();
        let document = NodeRef::from(test_tree::node(&main_thread, NodeType::DOCUMENT_NODE));
        let [root, child, other] = core::array::from_fn(|_| element(&main_thread));
        for node in [document, root, child, other] {
            test_tree::set_document(node.read(&main_thread), document.read(&main_thread));
        }
        insert_child(&mut main_thread, root, child, None);

        let heard = |node| record_may_reach_an_observer(node, MutationRecordType::ChildList);
        assert!(!heard(child));

        // NB: An observer of another type of record hears of no tree mutation.
        let document_core = test_tree::document_core(document.read(&main_thread));
        document_core.set_flags_for_test(DOCUMENT_OBSERVES_ATTRIBUTES);
        root.core().set_has_registered_observers_for_test();
        assert!(!heard(child));

        document_core.set_flags_for_test(DOCUMENT_OBSERVES_CHILD_LIST);
        assert!(heard(child));
        assert!(heard(root));
        assert!(!heard(other));
    }

    #[test]
    fn a_list_removes_the_entries_that_match_and_keeps_the_order_of_the_rest() {
        let list = RegisteredObserverList(RawBuffer::new());
        for observer in 1..=5 {
            list.push(RegisteredObserverInit {
                observer,
                source: None,
                options: OBSERVE_CHILD_LIST,
                attribute_filter: vec![ak::Utf16FlyString::from_utf8("id")],
            });
        }
        list.remove_all_matching(|entry| entry.observer.compressed() % 2 == 0);
        let observers: Vec<u32> = list.entries().iter().map(|entry| entry.observer.compressed()).collect();
        assert_eq!(observers, [1, 3, 5]);
        assert!(list.entries().iter().all(|entry| entry.attribute_filter().len() == 1));
        // SAFETY: Nothing reads the list after this.
        unsafe { rust_dom_registered_observer_list_destroy(&list) };
    }
}
