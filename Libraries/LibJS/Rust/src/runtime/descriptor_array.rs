/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::RefCell;
use core::ops::ControlFlow;

use crate::gc::class::{GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::gc_ref_cell::GcRefCell;
use crate::gc::visitor::{Trace, Visitor};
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
/// enum index is below its property count. Entries are sorted by key representation, and the enum indices keep
/// insertion order.
#[repr(C)]
pub struct DescriptorArray {
    header: CellHeader,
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
}

pub const MAX_DESCRIPTOR_COUNT: u32 = u16::MAX as u32 + 1;

fn find(entries: &[Entry], property_key: &PropertyKey, descriptor_count: u32) -> Option<usize> {
    let target = property_key.raw_bits();
    if entries.len() <= 16 {
        return entries.iter().position(|entry| {
            entry.property_key.raw_bits() == target && u32::from(entry.enum_index) < descriptor_count
        });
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
    entries: &mut Vec<Entry>,
    entry_indices_by_enum_index: &mut Vec<u32>,
    property_key: &PropertyKey,
    metadata: PropertyMetadata,
    enum_index: u32,
) {
    assert!(enum_index < MAX_DESCRIPTOR_COUNT);
    if let Some(existing_index) = find(entries, property_key, enum_index + 1) {
        let entry = &mut entries[existing_index];
        entry.offset = metadata.offset;
        entry.attributes = u16::from(metadata.attributes.bits());
        return;
    }

    let insertion_index = find_insertion_index(entries, property_key);
    let insertion_index_u32 = u32::try_from(insertion_index).expect("the insertion index fits in u32");
    assert!(enum_index as usize == entry_indices_by_enum_index.len());
    for entry_index in entry_indices_by_enum_index.iter_mut() {
        if *entry_index >= insertion_index_u32 {
            *entry_index += 1;
        }
    }
    entries.insert(
        insertion_index,
        Entry {
            property_key: property_key.clone(),
            offset: metadata.offset,
            attributes: u16::from(metadata.attributes.bits()),
            enum_index: enum_index as u16,
        },
    );
    entry_indices_by_enum_index.push(insertion_index_u32);
}

impl DescriptorArray {
    fn from_parts(_: &DeferGc<'_>, entries: Vec<Entry>, entry_indices_by_enum_index: Vec<u32>) -> Self {
        Self {
            header: CellHeader::for_class(Self::CLASS),
            entries: GcRefCell::new(entries),
            entry_indices_by_enum_index: RefCell::new(entry_indices_by_enum_index),
        }
    }

    pub fn create(vm: &Vm) -> Gc<DescriptorArray> {
        vm.heap()
            .allocate(|defer_gc| Self::from_parts(defer_gc, Vec::new(), Vec::new()))
    }

    /// The first `descriptor_count` properties of `other`, in its insertion order.
    pub fn create_copy(vm: &Vm, other: &DescriptorArray, descriptor_count: u32) -> Gc<DescriptorArray> {
        Self::create_from_properties(vm, descriptor_count, |add| {
            other.for_each_in_insertion_order(
                |property_key, metadata| {
                    add(property_key, metadata);
                    ControlFlow::Continue(())
                },
                descriptor_count,
            );
        })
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
            let mut entries = Vec::with_capacity(capacity as usize);
            for_each_property(&mut |property_key, metadata| {
                assert!(entries.len() < MAX_DESCRIPTOR_COUNT as usize);
                entries.push(Entry {
                    property_key: property_key.clone(),
                    offset: metadata.offset,
                    attributes: u16::from(metadata.attributes.bits()),
                    enum_index: entries.len() as u16,
                });
            });
            entries.sort_unstable_by_key(|entry| entry.property_key.raw_bits());
            debug_assert!(
                entries
                    .windows(2)
                    .all(|pair| pair[0].property_key.raw_bits() != pair[1].property_key.raw_bits())
            );
            let mut entry_indices_by_enum_index = vec![0; entries.len()];
            for (entry_index, entry) in entries.iter().enumerate() {
                entry_indices_by_enum_index[usize::from(entry.enum_index)] = entry_index as u32;
            }
            Self::from_parts(defer_gc, entries, entry_indices_by_enum_index)
        })
    }

    pub fn size(&self) -> u32 {
        self.entries.borrow().len() as u32
    }

    pub fn lookup(&self, property_key: &PropertyKey, descriptor_count: u32) -> Option<PropertyMetadata> {
        let entries = self.entries.borrow();
        let index = find(&entries, property_key, descriptor_count)?;
        Some(entries[index].metadata())
    }

    /// The key and the attributes of the property with the given enum index.
    pub fn property_at_enum_index(&self, enum_index: u32) -> (PropertyKey, PropertyAttributes) {
        let entries = self.entries.borrow();
        let entry = &entries[self.entry_indices_by_enum_index.borrow()[enum_index as usize] as usize];
        (entry.property_key.clone(), entry.metadata().attributes)
    }

    /// Whether the property with the given enum index has the key and the attributes.
    ///
    /// OPTIMIZATION: Adding a property that some object of the shape already got comes through here, so it takes no
    /// borrows of the cells.
    #[inline(always)]
    pub fn has_property_at_enum_index(
        &self,
        enum_index: u32,
        property_key: &PropertyKey,
        attributes: PropertyAttributes,
    ) -> bool {
        // SAFETY: The borrows that change the entries and the indices end within the methods of this array, which run
        // no other code that could get here.
        let (entries, entry_indices) =
            unsafe { (&*self.entries.as_ptr(), &*self.entry_indices_by_enum_index.as_ptr()) };
        let entry = &entries[entry_indices[enum_index as usize] as usize];
        entry.property_key == *property_key && entry.metadata().attributes == attributes
    }

    pub fn set(&self, vm: &Vm, property_key: &PropertyKey, metadata: PropertyMetadata, enum_index: u32) {
        set_entry(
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
    }

    pub fn remove(&self, vm: &Vm, property_key: &PropertyKey, descriptor_count: u32) {
        let mut entries = self.entries.borrow_mut(vm);
        let mut entry_indices_by_enum_index = self.entry_indices_by_enum_index.borrow_mut();
        let index = find(&entries, property_key, descriptor_count).expect("the property has a descriptor");

        let removed_offset = entries[index].offset;
        let removed_enum_index = entries[index].enum_index;
        entries.remove(index);
        entry_indices_by_enum_index.remove(usize::from(removed_enum_index));
        let index = index as u32;
        for entry_index in entry_indices_by_enum_index.iter_mut() {
            if *entry_index > index {
                *entry_index -= 1;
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
