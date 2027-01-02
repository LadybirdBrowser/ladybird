/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::hash::BuildHasher;
use core::ops::ControlFlow;

use foldhash::fast::RandomState;
use hashbrown::HashTable;
use smallvec::SmallVec;

use crate::gc::class::{GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::gc_ref_cell::GcRefCell;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeaderTail, Gc};
use crate::layout::member::NullableMember;
use crate::layout::shape::MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY;
use crate::runtime::object::IntegrityLevel;
use crate::runtime::property_attributes::{DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::static_properties::StaticPropertyTable;

/// Where a shape keeps a property: its slot in the object's named storage and its attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PropertyMetadata {
    pub offset: u32,
    pub attributes: PropertyAttributes,
}

/// Each shape sees a prefix of its descriptor array. Appending a property extends the prefix for the
/// new shape without disturbing the old ones. Dictionary shapes use the entire array and can
/// change it in place until they share it with another dictionary.
#[repr(C)]
#[derive(libgc_api::Trace)]
pub struct DescriptorArray {
    // Shared dictionaries can share their sealed and frozen tables as well.
    // These two compressed pointers fit in the first word of the cell header.
    sealed: NullableMember<DescriptorArray>,
    frozen: NullableMember<DescriptorArray>,
    #[gc(untraced)]
    header: CellHeaderTail,
    shared_by_dictionaries: Cell<bool>,
    /// A lower bound on the integrity level of every public property in this table.
    #[gc(untraced)]
    integrity_level: Cell<Option<IntegrityLevel>>,
    entries: GcRefCell<PropertyTable>,
}

const _: () = assert!(core::mem::offset_of!(DescriptorArray, header) == 8);

define_cell!(DescriptorArray, Other);

const LINEAR_SEARCH_LIMIT: usize = 16;

/// Keys, attributes and the object's values have the same slot number. Only large tables need a hash
/// index, and only dictionaries that have moved a property need to remember insertion order separately.
///
/// The first properties can be those of a static property table, which takes no memory here. The keys and everything
/// else then only cover the properties after them, until one of the first ones changes or goes away.
#[derive(Clone, Default, libgc_api::Trace)]
pub(super) struct PropertyTable {
    keys: Vec<PropertyKey>,
    #[gc(untraced)]
    attributes: SmallVec<[PropertyAttributes; LINEAR_SEARCH_LIMIT]>,
    /// A clear bit rules out the key for all shapes sharing this table. Deletion leaves the bit set
    /// since another key may share it.
    key_filter: u32,
    #[gc(untraced)]
    index: Option<Box<PropertyIndex>>,
    #[gc(untraced)]
    order: Option<Box<EnumerationOrder>>,
    /// Transitions along the chain of shapes leading here that deleted a property or changed its attributes.
    change_transition_count: u32,
    /// How many of the first properties are those of the static table: all of them or none.
    static_count: u32,
    /// The table that the object got its first properties from, if any. Slots that hold a static placeholder need it,
    /// also once `keys` has the properties.
    #[gc(untraced)]
    static_table: Option<&'static StaticPropertyTable>,
}

#[derive(Clone)]
struct PropertyIndex {
    offsets: HashTable<u32>,
    hasher: RandomState,
}

impl PropertyIndex {
    fn new(keys: &Vec<PropertyKey>) -> Box<Self> {
        let mut index = Self {
            // Include space reserved for the rest of the keys when building an object in one go.
            offsets: HashTable::with_capacity(keys.capacity()),
            hasher: RandomState::default(),
        };
        for offset in 0..keys.len() as u32 {
            index.insert(keys, offset);
        }
        Box::new(index)
    }

    fn insert(&mut self, keys: &[PropertyKey], offset: u32) {
        self.offsets
            .insert_unique(self.hasher.hash_one(&keys[offset as usize]), offset, |&i| {
                self.hasher.hash_one(&keys[i as usize])
            });
    }
}

fn key_bit(key: &PropertyKey) -> u32 {
    // Mix the bits of both aligned pointers and inline strings before taking the high five bits.
    let hash = (key.raw_bits() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    1 << (hash >> 59)
}

impl PropertyTable {
    /// The properties of `table`.
    pub fn of_static_table(_: &DeferGc<'_>, table: &'static StaticPropertyTable) -> Self {
        Self {
            static_count: table.len(),
            static_table: Some(table),
            ..Self::default()
        }
    }

    /// The static table, as long as the first properties are those of it.
    #[inline]
    fn static_properties(&self) -> Option<&'static StaticPropertyTable> {
        if self.static_count == 0 {
            None
        } else {
            self.static_table
        }
    }

    /// Whether the property at `offset` is one of the static table, as opposed to one of `keys`.
    #[inline]
    fn static_properties_with(&self, offset: u32) -> Option<&'static StaticPropertyTable> {
        self.static_properties().filter(|_| offset < self.static_count)
    }

    fn len(&self) -> u32 {
        self.static_count + self.keys.len() as u32
    }

    /// The position in `keys` and `attributes` of a property that is not one of the static table.
    #[inline]
    fn index_of(&self, offset: u32) -> usize {
        (offset - self.static_count) as usize
    }

    /// Moves the properties of the static table to `keys`, so that they can change. All offsets stay the same.
    fn take_over_static_properties(&mut self, vm: &Vm) {
        let Some(table) = self.static_properties() else {
            return;
        };
        let count = self.static_count as usize;
        self.reserve(count);
        let _ = table.for_each(vm, |key, metadata| {
            self.key_filter |= key_bit(key);
            self.keys.push(key.clone());
            self.attributes.push(metadata.attributes);
            ControlFlow::Continue(())
        });
        // The properties of the static table come first.
        self.keys.rotate_right(count);
        self.attributes.rotate_right(count);
        if let Some(order) = &mut self.order {
            order.prepend(self.static_count);
        }
        self.static_count = 0;
        self.index = (self.keys.len() > LINEAR_SEARCH_LIMIT).then(|| PropertyIndex::new(&self.keys));
    }

    pub fn reserve(&mut self, capacity: usize) {
        self.keys.reserve_exact(capacity);
        self.attributes.reserve_exact(capacity);
    }

    pub fn keys(&self) -> &[PropertyKey] {
        debug_assert!(self.static_count == 0);
        &self.keys
    }

    pub fn shrink_to_fit(&mut self) {
        self.keys.shrink_to_fit();
        self.attributes.shrink_to_fit();
        if let Some(index) = &mut self.index {
            index
                .offsets
                .shrink_to_fit(|&i| index.hasher.hash_one(&self.keys[i as usize]));
        }
    }

    fn copy_prefix(&self, vm: &Vm, _: &DeferGc<'_>, count: u32, removed: Option<u32>) -> Self {
        if count == self.len() && removed.is_none() {
            return self.clone();
        }
        let without_static_table;
        let table = if removed.is_some_and(|offset| offset < self.static_count) {
            let mut copy = self.clone();
            copy.take_over_static_properties(vm);
            without_static_table = copy;
            &without_static_table
        } else {
            self
        };
        // Only dictionaries have a separate enumeration order, and they are copied in full.
        debug_assert!(table.order.is_none());
        // Every shape that shares the table has all the properties of the static table.
        let own_count = table.index_of(count);
        let mut keys = table.keys[..own_count].to_vec();
        let mut attributes = SmallVec::from_slice(&table.attributes[..own_count]);
        if let Some(offset) = removed {
            keys.remove(table.index_of(offset));
            attributes.remove(table.index_of(offset));
        }
        Self {
            index: (keys.len() > LINEAR_SEARCH_LIMIT).then(|| PropertyIndex::new(&keys)),
            keys,
            attributes,
            key_filter: table.key_filter,
            change_transition_count: table.change_transition_count + u32::from(removed.is_some()),
            order: None,
            static_count: table.static_count,
            static_table: table.static_table,
        }
    }

    fn metadata(&self, offset: u32) -> PropertyMetadata {
        if let Some(table) = self.static_properties_with(offset) {
            return table.metadata(offset);
        }
        PropertyMetadata {
            offset,
            attributes: self.attributes[self.index_of(offset)],
        }
    }

    fn key(&self, vm: &Vm, offset: u32) -> PropertyKey {
        if let Some(table) = self.static_properties_with(offset) {
            return table.properties()[offset as usize].key().property_key(vm);
        }
        self.keys[self.index_of(offset)].clone()
    }

    fn has_key_at(&self, offset: u32, key: &PropertyKey) -> bool {
        if let Some(table) = self.static_properties_with(offset) {
            return table.find(key) == Some(offset);
        }
        self.keys[self.index_of(offset)] == *key
    }

    #[inline]
    pub fn find(&self, key: &PropertyKey) -> Option<u32> {
        if let Some(table) = self.static_properties()
            && let Some(offset) = table.find(key)
        {
            return Some(offset);
        }
        self.find_after_static_properties(key)
            .map(|index| self.static_count + index)
    }

    /// The position of the key in `keys`.
    #[inline]
    fn find_after_static_properties(&self, key: &PropertyKey) -> Option<u32> {
        if self.key_filter & key_bit(key) == 0 {
            return None;
        }
        if let Some(index) = &self.index {
            return index
                .offsets
                .find(index.hasher.hash_one(key), |&index| self.keys[index as usize] == *key)
                .copied();
        }
        self.keys
            .iter()
            .position(|candidate| candidate == key)
            .map(|index| index as u32)
    }

    pub fn append(&mut self, key: PropertyKey, attributes: PropertyAttributes) -> u32 {
        debug_assert!(self.find(&key).is_none());
        assert!(self.keys.len() < (u32::MAX - self.static_count) as usize);
        let position = self.keys.len() as u32;
        self.key_filter |= key_bit(&key);
        self.keys.push(key);
        self.attributes.push(attributes);
        if let Some(index) = &mut self.index {
            index.insert(&self.keys, position);
        } else if self.keys.len() > LINEAR_SEARCH_LIMIT {
            self.index = Some(PropertyIndex::new(&self.keys));
        }
        if let Some(order) = &mut self.order {
            order.append(position);
        }
        self.static_count + position
    }

    fn swap_remove(&mut self, vm: &Vm, offset: u32) {
        if offset < self.static_count {
            self.take_over_static_properties(vm);
        }
        let offset = offset - self.static_count;
        let count = self.keys.len() as u32;
        let last = count - 1;
        if let Some(index) = &mut self.index {
            let hash = index.hasher.hash_one(&self.keys[offset as usize]);
            index
                .offsets
                .find_entry(hash, |&i| i == offset)
                .expect("the property has an index")
                .remove();
            if offset != last {
                let hash = index.hasher.hash_one(&self.keys[last as usize]);
                *index
                    .offsets
                    .find_mut(hash, |&i| i == last)
                    .expect("the last property has an index") = offset;
            }
        }
        if offset != last && self.order.is_none() {
            self.order = Some(Box::new(EnumerationOrder::new(count)));
        }
        if let Some(order) = &mut self.order {
            order.swap_remove(offset);
        }
        self.keys.swap_remove(offset as usize);
        self.attributes.swap_remove(offset as usize);
    }
}

impl DescriptorArray {
    pub(super) fn create(vm: &Vm, build: impl FnOnce(&DeferGc<'_>) -> PropertyTable) -> Gc<Self> {
        vm.heap().allocate(|defer_gc| Self {
            sealed: NullableMember::null(),
            frozen: NullableMember::null(),
            header: CellHeaderTail::for_class(Self::CLASS),
            shared_by_dictionaries: Cell::new(false),
            integrity_level: Cell::new(None),
            entries: GcRefCell::new(build(defer_gc)),
        })
    }

    /// An array of the properties of `table`.
    pub fn create_static(vm: &Vm, table: &'static StaticPropertyTable) -> Gc<Self> {
        Self::create(vm, |defer_gc| PropertyTable::of_static_table(defer_gc, table))
    }

    pub(super) fn share_between_dictionaries(&self) {
        self.shared_by_dictionaries.set(true);
    }

    pub(super) fn is_shared_by_dictionaries(&self) -> bool {
        self.shared_by_dictionaries.get()
    }

    pub fn copy(&self, vm: &Vm, count: u32) -> Gc<Self> {
        Self::create(vm, |defer_gc| {
            self.entries.borrow().copy_prefix(vm, defer_gc, count, None)
        })
    }

    /// The same public keys, order and slots, with all properties made writable,
    /// enumerable and configurable for the result of Object.getOwnPropertyDescriptors.
    pub(super) fn copy_with_default_attributes(&self, vm: &Vm, count: u32) -> Option<Gc<Self>> {
        let entries = self.entries.borrow();
        if entries.static_count != 0 || entries.keys[..count as usize].iter().any(PropertyKey::is_private) {
            return None;
        }
        Some(Self::create(vm, |defer_gc| {
            let mut entries = entries.copy_prefix(vm, defer_gc, count, None);
            entries.attributes.fill(DEFAULT_ATTRIBUTES);
            entries
        }))
    }

    /// Replacing or reconfiguring a property repeatedly can keep arbitrarily many shapes and copies
    /// of their descriptors alive without ever increasing the property count. Bound the number of
    /// these transitions on a path by the same limit as the number of properties.
    pub(super) fn allows_change_transition(&self) -> bool {
        self.entries.borrow().change_transition_count < MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY
    }

    pub(super) fn count_change_transition(&self, vm: &Vm) {
        self.entries.borrow_mut(vm).change_transition_count += 1;
    }

    pub fn try_copy_without(&self, vm: &Vm, count: u32, offset: u32) -> Option<Gc<Self>> {
        if !self.allows_change_transition() {
            return None;
        }
        Some(Self::create(vm, |defer_gc| {
            self.entries.borrow().copy_prefix(vm, defer_gc, count, Some(offset))
        }))
    }

    /// The static property table that an object of the shapes got its first properties from, if any.
    pub fn static_table(&self) -> Option<&'static StaticPropertyTable> {
        self.entries.borrow().static_table
    }

    /// Whether the properties are exactly those of a static property table. Nothing may change such an array, which all
    /// the shapes of a VM that have these properties share, unless it belongs to a dictionary.
    pub fn has_only_static_properties(&self) -> bool {
        let entries = self.entries.borrow();
        entries.static_count != 0 && entries.keys.is_empty()
    }

    pub fn slots_are_in_insertion_order(&self) -> bool {
        self.entries.borrow().order.is_none()
    }

    pub fn size(&self) -> u32 {
        self.entries.borrow().len()
    }

    #[inline]
    pub fn lookup(&self, key: &PropertyKey, count: u32) -> Option<PropertyMetadata> {
        let entries = self.entries.borrow();
        let offset = entries.find(key)?;
        (offset < count).then(|| entries.metadata(offset))
    }

    /// The table can extend beyond the end of the shape that uses it.
    #[inline]
    pub(super) fn with_keys_in_slot_order<R>(&self, count: u32, callback: impl FnOnce(&[PropertyKey]) -> R) -> R {
        callback(&self.entries.borrow().keys()[..count as usize])
    }

    pub fn property_at_enum_index(&self, index: u32) -> (PropertyKey, PropertyMetadata) {
        let entries = self.entries.borrow();
        debug_assert!(entries.order.is_none());
        (entries.key(Vm::of_cell(self), index), entries.metadata(index))
    }

    /// The table may also hold the properties of descendant shapes.
    pub(super) fn starts_with_attributes(&self, attributes: &[PropertyAttributes]) -> bool {
        let entries = self.entries.borrow();
        entries.static_count == 0 && entries.attributes.starts_with(attributes)
    }

    pub(super) fn copy_with_attributes(&self, vm: &Vm, attributes: &[PropertyAttributes]) -> Gc<Self> {
        Self::create(vm, |defer_gc| {
            let mut entries = self
                .entries
                .borrow()
                .copy_prefix(vm, defer_gc, attributes.len() as u32, None);
            entries.take_over_static_properties(vm);
            entries.attributes.copy_from_slice(attributes);
            entries
        })
    }

    pub fn attributes_at_offset(&self, offset: u32) -> PropertyAttributes {
        self.entries.borrow().metadata(offset).attributes
    }

    pub fn key_at_offset(&self, offset: u32) -> PropertyKey {
        self.entries.borrow().key(Vm::of_cell(self), offset)
    }

    pub fn metadata_of_key_at_enum_index(&self, index: u32, key: &PropertyKey) -> Option<PropertyMetadata> {
        let entries = self.entries.borrow();
        debug_assert!(entries.order.is_none());
        entries.has_key_at(index, key).then(|| entries.metadata(index))
    }

    #[inline]
    pub fn has_property_at_enum_index(&self, index: u32, key: &PropertyKey, attributes: PropertyAttributes) -> bool {
        self.metadata_of_key_at_enum_index(index, key)
            .is_some_and(|metadata| metadata.attributes == attributes)
    }

    pub fn append(&self, vm: &Vm, key: &PropertyKey, attributes: PropertyAttributes) {
        debug_assert!(!self.is_shared_by_dictionaries());
        self.integrity_level.set(None);
        self.entries.borrow_mut(vm).append(key.clone(), attributes);
    }

    pub fn set_attributes(&self, vm: &Vm, key: &PropertyKey, attributes: PropertyAttributes) {
        debug_assert!(!self.is_shared_by_dictionaries());
        let mut entries = self.entries.borrow_mut(vm);
        let offset = entries.find(key).expect("the property has a descriptor");
        self.integrity_level.set(None);
        if offset < entries.static_count {
            entries.take_over_static_properties(vm);
        }
        let index = entries.index_of(offset);
        entries.attributes[index] = attributes;
    }

    pub(super) fn has_integrity_level(&self, level: IntegrityLevel) -> bool {
        self.integrity_level
            .get()
            .is_some_and(|known| known == level || known == IntegrityLevel::Frozen)
    }

    /// Once the table is shared, it never changes again. Keep one copy per
    /// integrity level and apply the same copy-on-write rule to those copies.
    pub(super) fn shared_with_integrity_level(&self, vm: &Vm, level: IntegrityLevel) -> Gc<Self> {
        debug_assert!(self.is_shared_by_dictionaries());
        let target = match level {
            IntegrityLevel::Sealed => &self.sealed,
            IntegrityLevel::Frozen => &self.frozen,
        };
        if let Some(descriptors) = target.get() {
            return descriptors;
        }
        let descriptors = self.copy(vm, self.size());
        descriptors.set_integrity_level(vm, level);
        descriptors.share_between_dictionaries();
        target.set(Some(descriptors));
        descriptors
    }

    /// Seal or freeze a private copy of the descriptors. Accessors already have the
    /// writable bit clear, and private elements are not properties.
    pub(super) fn set_integrity_level(&self, vm: &Vm, level: IntegrityLevel) {
        debug_assert!(!self.is_shared_by_dictionaries());
        let mut entries = self.entries.borrow_mut(vm);
        entries.take_over_static_properties(vm);
        let PropertyTable { keys, attributes, .. } = &mut *entries;
        for (key, attributes) in keys.iter().zip(attributes) {
            if key.is_private() {
                continue;
            }
            level.apply_to(attributes);
        }
        self.integrity_level.set(Some(level));
    }

    pub fn swap_remove(&self, vm: &Vm, offset: u32) {
        debug_assert!(!self.is_shared_by_dictionaries());
        self.entries.borrow_mut(vm).swap_remove(vm, offset);
    }

    pub(super) fn all_in_insertion_order(
        &self,
        count: u32,
        mut predicate: impl FnMut(&PropertyKey, PropertyMetadata) -> bool,
    ) -> bool {
        let entries = self.entries.borrow();
        if let Some(table) = entries.static_properties()
            && table
                .for_each(Vm::of_cell(self), |key, metadata| {
                    if predicate(key, metadata) {
                        ControlFlow::Continue(())
                    } else {
                        ControlFlow::Break(())
                    }
                })
                .is_break()
        {
            return false;
        }
        let mut visit = |index| {
            predicate(
                &entries.keys[index as usize],
                entries.metadata(entries.static_count + index),
            )
        };
        if let Some(order) = &entries.order {
            debug_assert_eq!(count, entries.len());
            for &index in &order.offsets {
                if index != DELETED && !visit(index) {
                    return false;
                }
            }
        } else {
            for index in 0..count - entries.static_count {
                if !visit(index) {
                    return false;
                }
            }
        }
        true
    }
}

const DELETED: u32 = u32::MAX;

/// After the first deletion that moves a slot, map enumeration indices to slots and vice versa.
/// A deletion leaves a hole in the enumeration order, never in the keys or values. Slots of static properties do not
/// count, as those come first in any case.
#[derive(Clone)]
struct EnumerationOrder {
    offsets: Vec<u32>,
    indices: Vec<u32>,
}

impl EnumerationOrder {
    fn new(count: u32) -> Self {
        let offsets: Vec<_> = (0..count).collect();
        Self {
            indices: offsets.clone(),
            offsets,
        }
    }

    /// Makes room for `count` slots before all the others, which come first in the enumeration order too.
    fn prepend(&mut self, count: u32) {
        self.compact();
        let shift = |values: &mut Vec<u32>| {
            *values = (0..count).chain(values.iter().map(|value| value + count)).collect();
        };
        shift(&mut self.offsets);
        shift(&mut self.indices);
    }

    fn append(&mut self, offset: u32) {
        if self.offsets.len() == u32::MAX as usize {
            self.compact();
        }
        self.indices.push(self.offsets.len() as u32);
        self.offsets.push(offset);
    }

    fn swap_remove(&mut self, offset: u32) {
        let removed = self.indices.swap_remove(offset as usize);
        self.offsets[removed as usize] = DELETED;
        if let Some(&moved) = self.indices.get(offset as usize) {
            self.offsets[moved as usize] = offset;
        }
        // Keep iteration proportional to the number of live properties even after repeated changes.
        if self.offsets.len() / 2 >= self.indices.len() {
            self.compact();
        }
    }

    fn compact(&mut self) {
        self.offsets.retain(|&offset| offset != DELETED);
        for (index, &offset) in self.offsets.iter().enumerate() {
            self.indices[offset as usize] = index as u32;
        }
    }
}
