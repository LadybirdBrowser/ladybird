/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::member::ValueStorageSlot;
use crate::layout::value::Value;
use crate::runtime::object::IntegrityLevel;
use crate::runtime::property_attributes::{DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::value_storage;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Trace)]
pub struct ValueAndAttributes {
    pub value: Value,
    #[gc(untraced)]
    pub attributes: PropertyAttributes,
    #[gc(untraced)]
    pub property_offset: Option<u32>,
}

impl ValueAndAttributes {
    pub fn new(value: Value, attributes: PropertyAttributes) -> Self {
        Self {
            value,
            attributes,
            property_offset: None,
        }
    }
}

impl Default for ValueAndAttributes {
    fn default() -> Self {
        Self::new(Value::UNDEFINED, DEFAULT_ATTRIBUTES)
    }
}

/// The indexed properties of an object in dictionary mode, which the object owns and traces. The order of the entries
/// is never observable: every caller that enumerates indices sorts them.
///
/// The entries are an open-addressing hash table in value storage, two values per entry: the bits of the index and
/// attributes, then the value. So the dictionary owns nothing outside the heap, and needs no destructor.
#[repr(C)]
#[derive(Trace)]
pub struct IndexedDictionary {
    pub header: CellHeader,
    /// How many entries hold an element.
    count: Cell<u32>,
    /// Elements that cannot be represented in packed or holey storage.
    non_default_count: Cell<u32>,
    /// How many entries hold an element or a tombstone, which lookups probe past.
    used: Cell<u32>,
    /// How many entries the table has, a power of two, or 0 while it has none.
    capacity: Cell<u32>,
    /// The values of the table, from value_storage::allocate(), or null while it has none.
    table: ValueStorageSlot,
}

define_cell!(IndexedDictionary, Other);

const VALUES_PER_ENTRY: usize = 2;
const MIN_CAPACITY: u32 = 4;

/// The index word of an entry that never held an element.
const FREE: Value = Value::EMPTY;
/// The index word of an entry whose element was removed, which lookups probe past.
const TOMBSTONE: Value = Value::NULL;

/// Only the low 40 bits are used. The result is a finite double as far as the collector is
/// concerned and cannot be either sentinel. No floating-point conversion is needed to probe it.
fn encode_index(index: u32, attributes: PropertyAttributes) -> Value {
    Value::from_bits((u64::from(attributes.bits()) << 32) | u64::from(index))
}

fn decode_index(word: Value) -> (u32, PropertyAttributes) {
    let bits = word.to_raw();
    (bits as u32, PropertyAttributes::new((bits >> 32) as u8))
}

fn is_element(word: Value) -> bool {
    word != FREE && word != TOMBSTONE
}

impl IndexedDictionary {
    /// Allocate once for the elements the dictionary will hold after the pending store.
    pub fn create(vm: &Vm, size: usize) -> Gc<IndexedDictionary> {
        debug_assert!(size > 0);
        let dictionary = vm.heap().allocate(|_| IndexedDictionary {
            header: CellHeader::for_class(Self::CLASS),
            count: Cell::new(0),
            non_default_count: Cell::new(0),
            used: Cell::new(0),
            capacity: Cell::new(0),
            table: ValueStorageSlot::null(),
        });
        dictionary.reserve(vm, size);
        dictionary
    }

    fn index_word(&self, entry: u32) -> Value {
        // SAFETY: The entry is below the capacity, so its index word is within the table.
        unsafe { self.table.get().add(entry as usize * VALUES_PER_ENTRY).read() }
    }

    fn value_word(&self, entry: u32) -> Value {
        // SAFETY: As above, for the value word that follows the index word.
        unsafe { self.table.get().add(entry as usize * VALUES_PER_ENTRY + 1).read() }
    }

    fn set_entry(&self, entry: u32, index_word: Value, value: Value) {
        let old_word = self.index_word(entry);
        if is_element(old_word) && decode_index(old_word).1 != DEFAULT_ATTRIBUTES {
            self.non_default_count.set(self.non_default_count.get() - 1);
        }
        if is_element(index_word) && decode_index(index_word).1 != DEFAULT_ATTRIBUTES {
            self.non_default_count.set(self.non_default_count.get() + 1);
        }

        // SAFETY: As above.
        unsafe {
            let words = self.table.get().add(entry as usize * VALUES_PER_ENTRY);
            words.write(index_word);
            value_storage::store(words.add(1), value);
        }
    }

    /// The entry to look for `index` in first.
    fn home_entry(&self, index: u32) -> u32 {
        // NB: Fibonacci hashing spreads the consecutive indices that dictionaries tend to hold over the table.
        let capacity = self.capacity.get();
        (index.wrapping_mul(0x9E37_79B1) >> (32 - capacity.trailing_zeros())) & (capacity - 1)
    }

    /// The entry that holds `index`, if any.
    fn find(&self, index: u32) -> Option<u32> {
        let capacity = self.capacity.get();
        let mut entry = self.home_entry(index);
        for _ in 0..capacity {
            let word = self.index_word(entry);
            if word == FREE {
                return None;
            }
            if word != TOMBSTONE && decode_index(word).0 == index {
                return Some(entry);
            }
            entry = (entry + 1) & (capacity - 1);
        }
        None
    }

    /// Keep a quarter of the entries free, counting tombstones as used so that probes always terminate.
    fn reserve(&self, vm: &Vm, additional: usize) {
        let capacity = self.capacity.get() as usize;
        if self.used.get() as usize + additional <= capacity * 3 / 4 {
            return;
        }
        let count = self.size() + additional;
        let needed = (count + count.div_ceil(3)).next_power_of_two();
        let new_capacity = capacity.max(needed).max(MIN_CAPACITY as usize);
        self.rebuild(
            vm,
            u32::try_from(new_capacity).expect("a dictionary capacity fits in u32"),
            Some,
        );
    }

    /// Moves every element into a new table with `new_capacity` entries, under the index `map_index` gives it, leaving
    /// out the elements it gives none.
    fn rebuild(&self, vm: &Vm, new_capacity: u32, mut map_index: impl FnMut(u32) -> Option<u32>) {
        let old_table = self.table.get();
        let old_capacity = self.capacity.get();
        if new_capacity == old_capacity {
            // NB: Reuse the table when clearing tombstones or shifting indices. Nothing collects while the
            //     elements are outside the table, so they need no tracing in the meantime.
            #[cfg_attr(
                ladybird_gc_lints,
                expect(
                    gc_container_on_stack,
                    reason = "nothing allocates, so nothing collects, until the table holds them again"
                )
            )]
            let mut elements = Vec::with_capacity(self.count.get() as usize);
            self.for_each(|index, value| elements.push((index, value)));
            for entry in 0..old_capacity {
                self.set_entry(entry, FREE, FREE);
            }
            self.count.set(0);
            self.used.set(0);
            for &(index, value) in &elements {
                if let Some(new_index) = map_index(index) {
                    self.insert_new(new_index, value.value, value.attributes);
                }
            }
            return;
        }
        // NB: Allocating storage never collects garbage, so the old table stays intact while this copies from it.
        let words = new_capacity
            .checked_mul(VALUES_PER_ENTRY as u32)
            .expect("a dictionary table has fewer than 2^32 words");
        self.table.allocate(vm.heap(), words, FREE);
        self.capacity.set(new_capacity);
        self.count.set(0);
        self.non_default_count.set(0);
        self.used.set(0);
        for entry in 0..old_capacity {
            // SAFETY: The entry is below the old capacity, so its words are within the old table.
            let (word, value) = unsafe {
                let words = old_table.add(entry as usize * VALUES_PER_ENTRY);
                (words.read(), words.add(1).read())
            };
            if !is_element(word) {
                continue;
            }
            let (index, attributes) = decode_index(word);
            if let Some(new_index) = map_index(index) {
                self.insert_new(new_index, value, attributes);
            }
        }
        // SAFETY: Only this dictionary used the old table, and all its entries have been transferred.
        unsafe { value_storage::release(vm.heap(), old_table) };
    }

    /// Adds an element for `index`, which the table does not hold and has room for.
    pub(super) fn insert_new(&self, index: u32, value: Value, attributes: PropertyAttributes) {
        let capacity = self.capacity.get();
        let mut entry = self.home_entry(index);
        while is_element(self.index_word(entry)) {
            entry = (entry + 1) & (capacity - 1);
        }
        if self.index_word(entry) == FREE {
            self.used.set(self.used.get() + 1);
        }
        self.set_entry(entry, encode_index(index, attributes), value);
        self.count.set(self.count.get() + 1);
    }

    fn remove_entry(&self, entry: u32) {
        self.set_entry(entry, TOMBSTONE, Value::UNDEFINED);
        self.count.set(self.count.get() - 1);
    }

    /// Table positions and keys of the live entries, in no particular order.
    fn entries(&self) -> impl Iterator<Item = (u32, u32, PropertyAttributes)> {
        (0..self.capacity.get()).filter_map(|entry| {
            let word = self.index_word(entry);
            if !is_element(word) {
                return None;
            }
            let (index, attributes) = decode_index(word);
            Some((entry, index, attributes))
        })
    }

    pub fn for_each(&self, mut callback: impl FnMut(u32, ValueAndAttributes)) {
        self.entries().for_each(|(entry, index, attributes)| {
            callback(index, ValueAndAttributes::new(self.value_word(entry), attributes));
        });
    }

    /// Sort the table positions with the indices so visiting an element does not
    /// probe the table again. The caller must not modify the dictionary.
    pub(super) fn entries_in_order(&self, enumerable_only: bool) -> impl Iterator<Item = (u32, ValueAndAttributes)> {
        let mut positions = Vec::with_capacity(self.size());
        for (entry, index, attributes) in self.entries() {
            if !enumerable_only || attributes.is_enumerable() {
                positions.push(u64::from(index) << 32 | u64::from(entry));
            }
        }
        positions.sort_unstable();
        positions.into_iter().map(move |position| {
            let entry = position as u32;
            let (_, attributes) = decode_index(self.index_word(entry));
            (
                (position >> 32) as u32,
                ValueAndAttributes::new(self.value_word(entry), attributes),
            )
        })
    }

    /// Change all index words in place, without sorting the keys or looking up the entries again.
    pub(super) fn set_integrity_level(&self, level: IntegrityLevel) {
        for (entry, index, mut attributes) in self.entries() {
            level.apply_to(&mut attributes);
            // SAFETY: The entry is within the table and an index word holds no cell.
            unsafe {
                self.table
                    .get()
                    .add(entry as usize * VALUES_PER_ENTRY)
                    .write(encode_index(index, attributes));
            }
        }
        self.non_default_count.set(self.count.get());
    }

    pub(super) fn has_integrity_level(&self, level: IntegrityLevel) -> bool {
        if self.all_have_default_attributes() {
            return self.size() == 0;
        }
        self.entries().all(|(_, _, attributes)| level.allows(attributes))
    }

    #[inline(never)]
    pub(super) fn enumerable_count<const READ_VALUES: bool>(&self) -> Option<usize> {
        if self.all_have_default_attributes() {
            return Some(self.size());
        }
        self.entries().try_fold(0, |count, (entry, _, attributes)| {
            let enumerable = attributes.is_enumerable();
            if READ_VALUES && enumerable && self.value_word(entry).is_accessor() {
                return None;
            }
            Some(count + usize::from(enumerable))
        })
    }

    /// Whether every element has the default attributes.
    pub fn all_have_default_attributes(&self) -> bool {
        self.non_default_count.get() == 0
    }

    pub fn has_index(&self, index: u32) -> bool {
        self.find(index).is_some()
    }

    #[inline]
    pub fn get(&self, index: u32) -> Option<ValueAndAttributes> {
        let entry = self.find(index)?;
        let (_, attributes) = decode_index(self.index_word(entry));
        Some(ValueAndAttributes::new(self.value_word(entry), attributes))
    }

    pub fn put(&self, vm: &Vm, index: u32, value: Value, attributes: PropertyAttributes) {
        let existing = self.find(index);
        if value.is_empty() {
            if let Some(entry) = existing {
                self.remove_entry(entry);
            }
            return;
        }
        if let Some(entry) = existing {
            self.set_entry(entry, encode_index(index, attributes), value);
            return;
        }
        self.reserve(vm, 1);
        self.insert_new(index, value, attributes);
    }

    pub fn remove(&self, index: u32) {
        if let Some(entry) = self.find(index) {
            self.remove_entry(entry);
        }
    }

    pub fn take_first(&self, vm: &Vm) -> ValueAndAttributes {
        let first = self.get(0).unwrap_or_default();
        self.rebuild(vm, self.capacity.get(), |index| index.checked_sub(1));
        first
    }

    pub fn size(&self) -> usize {
        self.count.get() as usize
    }

    /// Removing indices in descending order stops at the highest non-configurable element.
    /// Return the length that leaves, which can be greater than the requested length.
    pub fn truncate(&self, old_length: u32, mut length: u32) -> u32 {
        if self.count.get() == 0 {
            return length;
        }
        // OPTIMIZATION: Visit the smaller of the removed range and the dictionary.
        //               A pop normally only has to check one index, already deleted.
        if old_length - length <= self.count.get() {
            for index in (length..old_length).rev() {
                if let Some(entry) = self.find(index) {
                    let (_, attributes) = decode_index(self.index_word(entry));
                    if !attributes.is_configurable() {
                        return index + 1;
                    }
                    self.remove_entry(entry);
                }
            }
            return length;
        }

        if !self.all_have_default_attributes() {
            self.for_each(|index, element| {
                if index >= length && !element.attributes.is_configurable() {
                    length = index + 1;
                }
            });
        }
        for entry in 0..self.capacity.get() {
            let word = self.index_word(entry);
            if is_element(word) && decode_index(word).0 >= length {
                self.remove_entry(entry);
            }
        }
        length
    }
}
