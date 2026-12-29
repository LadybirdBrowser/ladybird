/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::hash::BuildHasher;
use core::ops::ControlFlow;

use foldhash::fast::RandomState;
use hashbrown::HashTable;
use smallvec::SmallVec;

use crate::gc::class::{GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::gc_ref_cell::GcRefCell;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::shape::MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY;
use crate::runtime::property_attributes::PropertyAttributes;
use crate::runtime::property_key::PropertyKey;

/// Where a shape keeps a property: its slot in the object's named storage and its attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PropertyMetadata {
    pub offset: u32,
    pub attributes: PropertyAttributes,
}

/// Each shape sees a prefix of its descriptor array. Appending a property extends the prefix for the
/// new shape without disturbing the old ones. A dictionary shape owns the whole array and can change it.
#[repr(C)]
#[derive(libgc_api::Trace)]
pub struct DescriptorArray {
    header: CellHeader,
    entries: GcRefCell<PropertyTable>,
}

define_cell!(DescriptorArray, Other);

const LINEAR_SEARCH_LIMIT: usize = 16;

/// Keys, attributes and the object's values have the same slot number. Only large tables need a hash
/// index, and only dictionaries that have moved a property need to remember insertion order separately.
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
    /// Delete transitions along the chain of shapes leading here.
    delete_transition_count: u32,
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
    pub fn reserve(&mut self, capacity: usize) {
        self.keys.reserve_exact(capacity);
        self.attributes.reserve_exact(capacity);
    }

    pub fn keys(&self) -> &[PropertyKey] {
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

    fn copy_prefix(&self, _: &DeferGc<'_>, count: u32, removed: Option<u32>) -> Self {
        if count as usize == self.keys.len() && removed.is_none() {
            return self.clone();
        }
        // Only dictionaries have a separate enumeration order, and they are copied in full.
        debug_assert!(self.order.is_none());
        let mut keys = self.keys[..count as usize].to_vec();
        let mut attributes = SmallVec::from_slice(&self.attributes[..count as usize]);
        if let Some(offset) = removed {
            keys.remove(offset as usize);
            attributes.remove(offset as usize);
        }
        Self {
            index: (keys.len() > LINEAR_SEARCH_LIMIT).then(|| PropertyIndex::new(&keys)),
            keys,
            attributes,
            key_filter: self.key_filter,
            delete_transition_count: self.delete_transition_count + u32::from(removed.is_some()),
            order: None,
        }
    }

    fn metadata(&self, offset: u32) -> PropertyMetadata {
        PropertyMetadata {
            offset,
            attributes: self.attributes[offset as usize],
        }
    }

    #[inline]
    pub fn find(&self, key: &PropertyKey) -> Option<u32> {
        if self.key_filter & key_bit(key) == 0 {
            return None;
        }
        if let Some(index) = &self.index {
            return index
                .offsets
                .find(index.hasher.hash_one(key), |&offset| self.keys[offset as usize] == *key)
                .copied();
        }
        self.keys
            .iter()
            .position(|candidate| candidate == key)
            .map(|offset| offset as u32)
    }

    pub fn append(&mut self, key: PropertyKey, attributes: PropertyAttributes) -> u32 {
        debug_assert!(self.find(&key).is_none());
        let offset = self.keys.len();
        assert!(offset < u32::MAX as usize);
        let offset = offset as u32;
        self.key_filter |= key_bit(&key);
        self.keys.push(key);
        self.attributes.push(attributes);
        if let Some(index) = &mut self.index {
            index.insert(&self.keys, offset);
        } else if self.keys.len() > LINEAR_SEARCH_LIMIT {
            self.index = Some(PropertyIndex::new(&self.keys));
        }
        if let Some(order) = &mut self.order {
            order.append(offset);
        }
        offset
    }

    fn swap_remove(&mut self, offset: u32) {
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
            header: CellHeader::for_class(Self::CLASS),
            entries: GcRefCell::new(build(defer_gc)),
        })
    }

    pub fn copy(&self, vm: &Vm, count: u32) -> Gc<Self> {
        Self::create(vm, |defer_gc| self.entries.borrow().copy_prefix(defer_gc, count, None))
    }

    /// Replacing a property repeatedly can keep arbitrarily many shapes and copies of their
    /// descriptors alive without ever increasing the property count. Bound the number of delete
    /// transitions on a path by the same limit as the number of properties.
    pub fn try_copy_without(&self, vm: &Vm, count: u32, offset: u32) -> Option<Gc<Self>> {
        if self.entries.borrow().delete_transition_count >= MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY {
            return None;
        }
        Some(Self::create(vm, |defer_gc| {
            self.entries.borrow().copy_prefix(defer_gc, count, Some(offset))
        }))
    }

    pub fn slots_are_in_insertion_order(&self) -> bool {
        self.entries.borrow().order.is_none()
    }

    pub fn size(&self) -> u32 {
        self.entries.borrow().keys.len() as u32
    }

    #[inline]
    pub fn lookup(&self, key: &PropertyKey, count: u32) -> Option<PropertyMetadata> {
        let entries = self.entries.borrow();
        let offset = entries.find(key)?;
        (offset < count).then(|| entries.metadata(offset))
    }

    pub fn property_at_enum_index(&self, index: u32) -> (PropertyKey, PropertyMetadata) {
        let entries = self.entries.borrow();
        debug_assert!(entries.order.is_none());
        (entries.keys[index as usize].clone(), entries.metadata(index))
    }

    pub fn attributes_at_offset(&self, offset: u32) -> PropertyAttributes {
        self.entries.borrow().attributes[offset as usize]
    }

    pub fn metadata_of_key_at_enum_index(&self, index: u32, key: &PropertyKey) -> Option<PropertyMetadata> {
        let entries = self.entries.borrow();
        debug_assert!(entries.order.is_none());
        (entries.keys[index as usize] == *key).then(|| entries.metadata(index))
    }

    #[inline]
    pub fn has_property_at_enum_index(&self, index: u32, key: &PropertyKey, attributes: PropertyAttributes) -> bool {
        self.metadata_of_key_at_enum_index(index, key)
            .is_some_and(|metadata| metadata.attributes == attributes)
    }

    pub fn append(&self, vm: &Vm, key: &PropertyKey, attributes: PropertyAttributes) {
        self.entries.borrow_mut(vm).append(key.clone(), attributes);
    }

    pub fn set_attributes(&self, vm: &Vm, key: &PropertyKey, attributes: PropertyAttributes) {
        let mut entries = self.entries.borrow_mut(vm);
        let offset = entries.find(key).expect("the property has a descriptor");
        entries.attributes[offset as usize] = attributes;
    }

    pub fn swap_remove(&self, vm: &Vm, offset: u32) {
        self.entries.borrow_mut(vm).swap_remove(offset);
    }

    pub fn for_each_in_insertion_order(
        &self,
        mut callback: impl FnMut(&PropertyKey, PropertyMetadata) -> ControlFlow<()>,
        count: u32,
    ) {
        let entries = self.entries.borrow();
        let mut visit = |offset| callback(&entries.keys[offset as usize], entries.metadata(offset));
        if let Some(order) = &entries.order {
            debug_assert_eq!(count as usize, entries.keys.len());
            for &offset in &order.offsets {
                if offset != DELETED && visit(offset).is_break() {
                    break;
                }
            }
        } else {
            for offset in 0..count {
                if visit(offset).is_break() {
                    break;
                }
            }
        }
    }
}

const DELETED: u32 = u32::MAX;

/// After the first deletion that moves a slot, map enumeration indices to slots and vice versa.
/// A deletion leaves a hole in the enumeration order, never in the keys or values.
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
