/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::gc::visitor::Visitor;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::value::Value;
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
/// The entries are an open-addressing hash table in value storage, two values per entry: the index and attributes of
/// the element as a number, then its value. So the dictionary owns nothing outside the heap, and needs no destructor.
#[repr(C)]
pub struct IndexedDictionary {
    pub header: CellHeader,
    array_size: Cell<usize>,
    /// How many entries hold an element.
    count: Cell<u32>,
    /// How many entries hold an element or a tombstone, which lookups probe past.
    used: Cell<u32>,
    /// How many entries the table has, a power of two, or 0 while it has none.
    capacity: Cell<u32>,
    /// The values of the table, from value_storage::allocate(), or null while it has none.
    table: Cell<*mut Value>,
}

define_cell!(IndexedDictionary, Other);

const VALUES_PER_ENTRY: usize = 2;
const MIN_CAPACITY: u32 = 4;

/// The index word of an entry that never held an element.
const FREE: Value = Value::EMPTY;
/// The index word of an entry whose element was removed, which lookups probe past.
const TOMBSTONE: Value = Value::NULL;

/// An element's index and attributes as one number, which the collector does not take for a cell.
fn encode_index(index: u32, attributes: PropertyAttributes) -> Value {
    Value::from_f64(((u64::from(attributes.bits()) << 32) | u64::from(index)) as f64)
}

fn decode_index(word: Value) -> (u32, PropertyAttributes) {
    let bits = word.as_f64() as u64;
    (bits as u32, PropertyAttributes::new((bits >> 32) as u8))
}

fn is_element(word: Value) -> bool {
    word != FREE && word != TOMBSTONE
}

// SAFETY: Visits the table's cell and every value in it.
unsafe impl Trace for IndexedDictionary {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let table = self.table.get();
        if table.is_null() {
            return;
        }
        // SAFETY: The table holds VALUES_PER_ENTRY values for each entry, and nothing writes it during a collection.
        let values = unsafe { ak::slice_from_raw_parts(table, self.capacity.get() as usize * VALUES_PER_ENTRY) };
        visitor.visit_values(values);
        // SAFETY: The table is storage that value_storage::allocate() returned.
        let storage = unsafe { value_storage::cell(table) };
        visitor.visit_interior_pointer(&self.table, storage);
    }
}

impl IndexedDictionary {
    pub fn create(vm: &Vm) -> Gc<IndexedDictionary> {
        vm.heap().allocate(|_| IndexedDictionary {
            header: CellHeader::for_class(Self::CLASS),
            array_size: Cell::new(0),
            count: Cell::new(0),
            used: Cell::new(0),
            capacity: Cell::new(0),
            table: Cell::new(core::ptr::null_mut()),
        })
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
        if capacity == 0 {
            return None;
        }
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

    /// Makes the table big enough for one more element, rebuilding it without tombstones if it gets too full.
    fn reserve_one(&self, vm: &Vm) {
        let capacity = self.capacity.get();
        // NB: The table stays at most three quarters full, counting tombstones, so every probe ends at a free entry.
        if capacity != 0 && (self.used.get() + 1) * 4 <= capacity * 3 {
            return;
        }
        // NB: The table never shrinks, so clearing tombstones always rebuilds it in place: a table that shrank and grew
        //     again would leave a dead one behind each time, until the next collection.
        let mut new_capacity = capacity.max(MIN_CAPACITY);
        while (self.count.get() + 1) * 2 > new_capacity {
            new_capacity *= 2;
        }
        self.rebuild(vm, new_capacity, Some);
    }

    /// Moves every element into a new table with `new_capacity` entries, under the index `map_index` gives it, leaving
    /// out the elements it gives none.
    fn rebuild(&self, vm: &Vm, new_capacity: u32, mut map_index: impl FnMut(u32) -> Option<u32>) {
        let old_table = self.table.get();
        let old_capacity = self.capacity.get();
        if new_capacity == old_capacity {
            // NB: A table of the same size is rebuilt in place, as a new one would leave the old one to the next
            //     collection, which storage allocations never start: clearing tombstones or shifting indices again
            //     and again would pile up dead tables. Nothing allocates meanwhile, so the elements need no tracing
            //     while they wait outside the table.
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
        let new_table = value_storage::allocate(vm.heap(), words, FREE);
        value_storage::install(&self.table, new_table);
        self.capacity.set(new_capacity);
        self.count.set(0);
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
    }

    /// Adds an element for `index`, which the table does not hold and has room for.
    fn insert_new(&self, index: u32, value: Value, attributes: PropertyAttributes) {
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

    /// Calls `callback` with the index and the value and attributes of every element, in no particular order.
    pub fn for_each(&self, mut callback: impl FnMut(u32, ValueAndAttributes)) {
        for entry in 0..self.capacity.get() {
            let word = self.index_word(entry);
            if is_element(word) {
                let (index, attributes) = decode_index(word);
                callback(index, ValueAndAttributes::new(self.value_word(entry), attributes));
            }
        }
    }

    /// Whether every element has the default attributes.
    pub fn all_have_default_attributes(&self) -> bool {
        (0..self.capacity.get()).all(|entry| {
            let word = self.index_word(entry);
            !is_element(word) || decode_index(word).1 == DEFAULT_ATTRIBUTES
        })
    }

    pub fn has_index(&self, index: u32) -> bool {
        self.find(index).is_some()
    }

    pub fn get(&self, index: u32) -> Option<ValueAndAttributes> {
        if index as usize >= self.array_size.get() {
            return None;
        }
        let entry = self.find(index)?;
        let (_, attributes) = decode_index(self.index_word(entry));
        Some(ValueAndAttributes::new(self.value_word(entry), attributes))
    }

    pub fn put(&self, vm: &Vm, index: u32, value: Value, attributes: PropertyAttributes) {
        if index as usize >= self.array_size.get() {
            self.array_size.set(index as usize + 1);
        }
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
        self.reserve_one(vm);
        self.insert_new(index, value, attributes);
    }

    pub fn remove(&self, index: u32) {
        assert!((index as usize) < self.array_size.get());
        if let Some(entry) = self.find(index) {
            self.remove_entry(entry);
        }
    }

    pub fn take_first(&self, vm: &Vm) -> ValueAndAttributes {
        assert!(self.array_size.get() > 0);
        self.array_size.set(self.array_size.get() - 1);

        let first = self.get_ignoring_size(0).unwrap_or_default();
        let capacity = self.capacity.get();
        if capacity != 0 {
            self.rebuild(vm, capacity, |index| index.checked_sub(1));
        }
        first
    }

    pub fn take_last(&self) -> ValueAndAttributes {
        assert!(self.array_size.get() > 0);
        self.array_size.set(self.array_size.get() - 1);

        let Ok(last_index) = u32::try_from(self.array_size.get()) else {
            return ValueAndAttributes::default();
        };
        let Some(entry) = self.find(last_index) else {
            return ValueAndAttributes::default();
        };
        let (_, attributes) = decode_index(self.index_word(entry));
        let last = ValueAndAttributes::new(self.value_word(entry), attributes);
        self.remove_entry(entry);
        last
    }

    fn get_ignoring_size(&self, index: u32) -> Option<ValueAndAttributes> {
        let entry = self.find(index)?;
        let (_, attributes) = decode_index(self.index_word(entry));
        Some(ValueAndAttributes::new(self.value_word(entry), attributes))
    }

    pub fn size(&self) -> usize {
        self.count.get() as usize
    }

    pub fn array_like_size(&self) -> usize {
        self.array_size.get()
    }

    pub fn set_array_like_size(&self, new_size: usize) -> bool {
        if new_size >= self.array_size.get() {
            self.array_size.set(new_size);
            return true;
        }

        let mut highest_non_configurable_index = None;
        self.for_each(|index, element| {
            if index as usize >= new_size && !element.attributes.is_configurable() {
                highest_non_configurable_index = highest_non_configurable_index.max(Some(index));
            }
        });

        let failed = highest_non_configurable_index.is_some();
        let truncation_boundary = highest_non_configurable_index.map_or(new_size, |index| index as usize + 1);

        for entry in 0..self.capacity.get() {
            let word = self.index_word(entry);
            if !is_element(word) {
                continue;
            }
            let (index, attributes) = decode_index(word);
            if index as usize >= truncation_boundary && attributes.is_configurable() {
                self.remove_entry(entry);
            }
        }

        self.array_size.set(truncation_boundary);
        !failed
    }
}
