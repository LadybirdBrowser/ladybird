/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};
use core::ops::ControlFlow;

use crate::gc::class::{GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::gc_ref_cell::GcRefCell;
use crate::gc::visitor::{EdgeStores, Trace, Visitor};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::runtime::property_attributes::PropertyAttributes;
use crate::runtime::property_key::PropertyKey;

/// Where a shape keeps a property: its slot in the object's named storage and its attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PropertyMetadata {
    pub offset: u32,
    pub attributes: PropertyAttributes,
}

#[derive(Clone)]
pub struct Entry {
    pub property_key: PropertyKey,
    pub offset: u32,
    pub attributes: u16,
    pub enum_index: u16,
}

impl Entry {
    pub fn metadata(&self) -> PropertyMetadata {
        PropertyMetadata {
            offset: self.offset,
            attributes: PropertyAttributes::new(self.attributes as u8),
        }
    }
}

/// The properties of the shapes along a chain of transitions, which share one array. A shape sees the entries whose
/// enum index is below its property count. Keep small arrays in insertion order. Only arrays large enough for
/// binary search sort their entries by key and need a separate index to recover insertion order.
#[repr(C)]
pub struct DescriptorArray {
    header: CellHeader,
    /// How many transitions on the path to these descriptors changed the attributes of a property or deleted one, up to
    /// u8::MAX.
    change_count: Cell<u8>,
    // A clear bit rules out the key for every shape sharing this array. Deletion leaves the bit set
    // since another key may share it.
    key_filter: Cell<u32>,
    entries: GcRefCell<Vec<Entry>>,
    entry_indices_by_enum_index: RefCell<Vec<u32>>,
}

define_cell!(DescriptorArray, Other);

// SAFETY: The keys of the entries are the only cells a descriptor array reaches.
unsafe impl Trace for DescriptorArray {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Nothing writes the entries while a collection traces them.
        for entry in unsafe { self.entries.borrow_for_trace() } {
            entry.property_key.trace(visitor);
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: Every change of the entries borrows the GcRefCell mutably, and dirties the array when its size changes.
        unsafe { EdgeStores::assume_recorded() }
    }
}

pub const MAX_DESCRIPTOR_COUNT: u32 = u16::MAX as u32 + 1;

const LINEAR_SEARCH_LIMIT: usize = 16;

fn build_index(entries: &mut [Entry]) -> Vec<u32> {
    if entries.len() <= LINEAR_SEARCH_LIMIT {
        return Vec::new();
    }
    entries.sort_unstable_by_key(|entry| entry.property_key.raw_bits());
    let mut indices = vec![0; entries.len()];
    for (index, entry) in entries.iter().enumerate() {
        indices[usize::from(entry.enum_index)] = index as u32;
    }
    indices
}

fn key_bit(key: &PropertyKey) -> u32 {
    // Mix the bits of both aligned pointers and inline strings before taking the high five bits.
    let hash = (key.raw_bits() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    1 << (hash >> 59)
}

fn find(entries: &[Entry], property_key: &PropertyKey, descriptor_count: u32) -> Option<usize> {
    let target = property_key.raw_bits();
    if entries.len() <= LINEAR_SEARCH_LIMIT {
        return entries[..descriptor_count as usize]
            .iter()
            .position(|entry| entry.property_key.raw_bits() == target);
    }

    let index = entries
        .binary_search_by_key(&target, |entry| entry.property_key.raw_bits())
        .ok()?;
    (u32::from(entries[index].enum_index) < descriptor_count).then_some(index)
}

fn find_insertion_index(entries: &[Entry], property_key: &PropertyKey) -> usize {
    let target = property_key.raw_bits();
    entries.partition_point(|entry| entry.property_key.raw_bits() < target)
}

fn set_entry(
    key_filter: &Cell<u32>,
    entries: &mut Vec<Entry>,
    entry_indices_by_enum_index: &mut Vec<u32>,
    property_key: &PropertyKey,
    metadata: PropertyMetadata,
    enum_index: u32,
) {
    assert!(enum_index < MAX_DESCRIPTOR_COUNT);
    assert_eq!(enum_index as usize, entries.len());
    let bit = key_bit(property_key);
    let filter = key_filter.get();
    if filter & bit != 0
        && let Some(existing_index) = find(entries, property_key, enum_index)
    {
        let entry = &mut entries[existing_index];
        entry.offset = metadata.offset;
        entry.attributes = u16::from(metadata.attributes.bits());
        return;
    }

    key_filter.set(filter | bit);
    let entry = Entry {
        property_key: property_key.clone(),
        offset: metadata.offset,
        attributes: u16::from(metadata.attributes.bits()),
        enum_index: enum_index as u16,
    };
    if entries.len() <= LINEAR_SEARCH_LIMIT {
        entries.push(entry);
        if entries.len() > LINEAR_SEARCH_LIMIT {
            *entry_indices_by_enum_index = build_index(entries);
        }
        return;
    }

    let insertion_index = find_insertion_index(entries, property_key);
    let insertion_index_u32 = insertion_index as u32;
    for entry_index in entry_indices_by_enum_index.iter_mut() {
        if *entry_index >= insertion_index_u32 {
            *entry_index += 1;
        }
    }
    entries.insert(insertion_index, entry);
    entry_indices_by_enum_index.push(insertion_index_u32);
}

impl DescriptorArray {
    fn from_parts(
        _: &DeferGc<'_>,
        change_count: u8,
        key_filter: u32,
        entries: Vec<Entry>,
        entry_indices_by_enum_index: Vec<u32>,
    ) -> Self {
        Self {
            header: CellHeader::for_class(Self::CLASS),
            change_count: Cell::new(change_count),
            key_filter: Cell::new(key_filter),
            entries: GcRefCell::new(entries),
            entry_indices_by_enum_index: RefCell::new(entry_indices_by_enum_index),
        }
    }

    pub fn create(vm: &Vm) -> Gc<DescriptorArray> {
        vm.heap()
            .allocate(|defer_gc| Self::from_parts(defer_gc, 0, 0, Vec::new(), Vec::new()))
    }

    /// The first `descriptor_count` properties of `other`, in its insertion order.
    pub fn create_copy(vm: &Vm, other: &DescriptorArray, descriptor_count: u32) -> Gc<DescriptorArray> {
        // OPTIMIZATION: A copy of all the entries is sorted and indexed as they are.
        if descriptor_count == other.size() {
            return vm.heap().allocate(|defer_gc| {
                Self::from_parts(
                    defer_gc,
                    other.change_count.get(),
                    other.key_filter.get(),
                    other.entries.borrow().clone(),
                    other.entry_indices_by_enum_index.borrow().clone(),
                )
            });
        }
        let copy = Self::create_from_properties(vm, descriptor_count, |add| {
            other.for_each_in_insertion_order(
                |property_key, metadata| {
                    add(property_key, metadata);
                    ControlFlow::Continue(())
                },
                descriptor_count,
            );
        });
        copy.change_count.set(other.change_count.get());
        copy
    }

    /// An array of the properties that `for_each_property` calls its argument with, in insertion order, which are at
    /// most `capacity` properties with distinct keys.
    ///
    /// OPTIMIZATION: The entries are sorted once, rather than each put where it belongs among those before it, which
    /// takes time quadratic in the property count.
    pub fn create_from_properties(
        vm: &Vm,
        capacity: u32,
        for_each_property: impl FnOnce(&mut dyn FnMut(&PropertyKey, PropertyMetadata)),
    ) -> Gc<DescriptorArray> {
        assert!(capacity <= MAX_DESCRIPTOR_COUNT);
        vm.heap().allocate(|defer_gc| {
            let mut key_filter = 0;
            let mut entries = Vec::with_capacity(capacity as usize);
            for_each_property(&mut |property_key, metadata| {
                assert!(entries.len() < MAX_DESCRIPTOR_COUNT as usize);
                key_filter |= key_bit(property_key);
                entries.push(Entry {
                    property_key: property_key.clone(),
                    offset: metadata.offset,
                    attributes: u16::from(metadata.attributes.bits()),
                    enum_index: entries.len() as u16,
                });
            });
            let entry_indices_by_enum_index = build_index(&mut entries);
            debug_assert!(entries.iter().enumerate().all(|(i, entry)| find(
                &entries,
                &entry.property_key,
                entries.len() as u32
            ) == Some(i)));
            Self::from_parts(defer_gc, 0, key_filter, entries, entry_indices_by_enum_index)
        })
    }

    pub fn change_count(&self) -> u32 {
        self.change_count.get().into()
    }

    pub fn size(&self) -> u32 {
        self.entries.borrow().len() as u32
    }

    pub fn lookup(&self, property_key: &PropertyKey, descriptor_count: u32) -> Option<PropertyMetadata> {
        if self.key_filter.get() & key_bit(property_key) == 0 {
            return None;
        }
        let entries = self.entries.borrow();
        let index = find(&entries, property_key, descriptor_count)?;
        Some(entries[index].metadata())
    }

    fn entry_index(&self, len: usize, enum_index: u32) -> usize {
        if len <= LINEAR_SEARCH_LIMIT {
            enum_index as usize
        } else {
            self.entry_indices_by_enum_index.borrow()[enum_index as usize] as usize
        }
    }

    /// The key and the metadata of the property with the given enum index.
    pub fn property_at_enum_index(&self, enum_index: u32) -> (PropertyKey, PropertyMetadata) {
        let entries = self.entries.borrow();
        let entry = &entries[self.entry_index(entries.len(), enum_index)];
        (entry.property_key.clone(), entry.metadata())
    }

    /// The metadata of the property with the given enum index.
    pub fn metadata_at_enum_index(&self, enum_index: u32) -> PropertyMetadata {
        let entries = self.entries.borrow();
        entries[self.entry_index(entries.len(), enum_index)].metadata()
    }

    /// The metadata of the property with the given enum index, if it has the key.
    #[inline(always)]
    pub fn metadata_of_key_at_enum_index(
        &self,
        enum_index: u32,
        property_key: &PropertyKey,
    ) -> Option<PropertyMetadata> {
        let entries = self.entries.borrow();
        let entry = &entries[self.entry_index(entries.len(), enum_index)];
        (entry.property_key == *property_key).then(|| entry.metadata())
    }

    /// Whether the property with the given enum index has the key and the attributes.
    #[inline(always)]
    pub fn has_property_at_enum_index(
        &self,
        enum_index: u32,
        property_key: &PropertyKey,
        attributes: PropertyAttributes,
    ) -> bool {
        // SAFETY: The mutable borrows end within methods of this array that cannot reenter here.
        let entries = unsafe { &*self.entries.as_ptr() };
        let entry = &entries[self.entry_index(entries.len(), enum_index)];
        entry.property_key == *property_key && entry.metadata().attributes == attributes
    }

    pub fn set(&self, vm: &Vm, property_key: &PropertyKey, metadata: PropertyMetadata, enum_index: u32) {
        // SAFETY: The entries belong to this descriptor array. A new key may be a symbol.
        unsafe { libgc_api::member::remember(self) };
        set_entry(
            &self.key_filter,
            &mut self.entries.borrow_mut(vm),
            &mut self.entry_indices_by_enum_index.borrow_mut(),
            property_key,
            metadata,
            enum_index,
        );
    }

    pub fn set_attributes(
        &self,
        vm: &Vm,
        property_key: &PropertyKey,
        attributes: PropertyAttributes,
        descriptor_count: u32,
    ) {
        let mut entries = self.entries.borrow_mut(vm);
        let index = find(&entries, property_key, descriptor_count).expect("the property has a descriptor");
        entries[index].attributes = u16::from(attributes.bits());
        self.change_count.set(self.change_count.get().saturating_add(1));
    }

    pub fn remove(&self, vm: &Vm, property_key: &PropertyKey, descriptor_count: u32) {
        let mut entries = self.entries.borrow_mut(vm);
        let mut entry_indices_by_enum_index = self.entry_indices_by_enum_index.borrow_mut();
        let index = find(&entries, property_key, descriptor_count).expect("the property has a descriptor");

        let removed_offset = entries[index].offset;
        let removed_enum_index = entries[index].enum_index;
        entries.remove(index);
        self.change_count.set(self.change_count.get().saturating_add(1));
        if entries.len() == LINEAR_SEARCH_LIMIT {
            entries.sort_unstable_by_key(|entry| entry.enum_index);
            entry_indices_by_enum_index.clear();
        } else if entries.len() > LINEAR_SEARCH_LIMIT {
            entry_indices_by_enum_index.remove(usize::from(removed_enum_index));
            for entry_index in entry_indices_by_enum_index.iter_mut() {
                if *entry_index > index as u32 {
                    *entry_index -= 1;
                }
            }
        }

        for entry in entries.iter_mut() {
            if u32::from(entry.enum_index) >= descriptor_count {
                continue;
            }
            if entry.offset > removed_offset {
                entry.offset -= 1;
            }
            if entry.enum_index > removed_enum_index {
                entry.enum_index -= 1;
            }
        }
    }

    /// Calls `callback` with the first `descriptor_count` properties in insertion order, until it breaks. The array
    /// stays borrowed meanwhile, so the callback must not allocate or call anything that takes the VM.
    pub fn for_each_in_insertion_order(
        &self,
        mut callback: impl FnMut(&PropertyKey, PropertyMetadata) -> ControlFlow<()>,
        descriptor_count: u32,
    ) {
        let entries = self.entries.borrow();
        if entries.len() <= LINEAR_SEARCH_LIMIT {
            for entry in &entries[..descriptor_count as usize] {
                if callback(&entry.property_key, entry.metadata()).is_break() {
                    return;
                }
            }
            return;
        }
        let entry_indices_by_enum_index = self.entry_indices_by_enum_index.borrow();
        assert!(descriptor_count as usize <= entry_indices_by_enum_index.len());
        for enum_index in 0..descriptor_count {
            let entry = &entries[entry_indices_by_enum_index[enum_index as usize] as usize];
            assert!(u32::from(entry.enum_index) == enum_index);
            if callback(&entry.property_key, entry.metadata()).is_break() {
                return;
            }
        }
    }
}
