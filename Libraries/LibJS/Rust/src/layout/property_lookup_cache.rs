/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use super::buffer::{InterpreterBuffer, ThinSlice};
use super::cell::{CellHeader, Gc};
use super::function_object::FunctionObject;
use super::member::NullableMember;
use super::object::Object;
use super::shape::{Shape, WatchpointSet};
use super::value::Value;
use crate::layout_forward::{ObjectPropertyIteratorCacheDataStorage, OwnedSlot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum PropertyLookupCacheEntryType {
    Empty,
    AddOwnProperty,
    ChangeOwnProperty,
    GetOwnProperty,
    ChangePropertyInPrototypeChain,
    GetPropertyInPrototypeChain,
    GetMissingProperty,
    /// Only in the VM's keyed property lookup cache: objects of the shape whose own string-keyed properties are those
    /// of the shape have no own property of the name, whatever their prototypes have. Own property checks
    /// (`hasOwnProperty`, `in`) look for these; property gets ignore them.
    MissingOwnProperty,
    /// Only in the caches of GetById instructions that saw nothing but proxies: `shape` is the shape of proxies,
    /// `prototype` the first proxy, and `property_offset` the instruction's index in the property key
    /// table. Nothing but the JIT compiler reads it: without a `prototype_chain_validity`, every other reader of the
    /// cache takes it for an entry that no longer applies.
    GetThroughProxy,
}

/// One cached property access. The shapes and objects are not traced; the VM's sweep callback clears entries whose
/// cells did not survive a collection.
#[repr(C)]
pub struct PropertyLookupCacheEntry {
    pub entry_type: Cell<PropertyLookupCacheEntryType>,
    /// Right after the type, so that JIT code tells with one comparison of the two that an entry has some type and is
    /// for a shape that is no dictionary, whose generation is 0 and never changes.
    pub shape_dictionary_generation: Cell<u32>,
    pub property_offset: Cell<u32>,
    pub writes_data_property: Cell<bool>,
    /// In the first entry, whether this site has only seen objects. Stays false after the
    /// first primitive access, even if a different receiver replaces the entry.
    pub base_is_object: Cell<bool>,
    /// Whether this entry has seen more than one getter of an own property.
    pub saw_different_getters: Cell<bool>,
    pub new_shape: Cell<Option<Gc<Shape>>>,
    pub shape: Cell<Option<Gc<Shape>>>,
    pub prototype: Cell<Option<Gc<Object>>>,
    pub prototype_chain_validity: Cell<Option<Gc<WatchpointSet>>>,
    /// The encoded string or symbol Value whose property this entry describes, for the caches of keyed accesses like
    /// GetByValue, the encoded private environment for the caches of private accesses like GetPrivateById, or 0 for
    /// the caches of named accesses like GetById, whose instruction determines the property. Like the cells above, the
    /// key is not kept alive by the cache.
    pub key: Cell<u64>,
    /// For an own accessor property, the getter the interpreter last saw, for JIT code to speculate on.
    /// Not kept alive either, and forgotten when it dies.
    pub getter: Cell<Option<Gc<FunctionObject>>>,
}

const _: () = assert!(size_of::<PropertyLookupCacheEntry>() == 64);
const _: () = {
    use core::mem::offset_of;
    type Entry = PropertyLookupCacheEntry;
    assert!(offset_of!(Entry, shape_dictionary_generation) == offset_of!(Entry, entry_type) + size_of::<u32>());
};

/// A tagged pointer to the entries of a property lookup cache. The interpreter reads them directly.
#[repr(C)]
pub struct PropertyLookupCache {
    pub data: Cell<usize>,
}

pub const PROPERTY_LOOKUP_CACHE_DATA_TAG_MASK: usize = 3;

/// The tag of a polymorphic cache's data, whose entries are an array the interpreter probes.
pub const PROPERTY_LOOKUP_CACHE_POLYMORPHIC_DATA_TAG: usize = 1;

#[repr(C)]
pub struct GlobalVariableCache {
    pub entry: PropertyLookupCacheEntry,
    pub environment_serial_number: Cell<u64>,
    pub environment_binding_index: Cell<u32>,
    pub has_environment_binding_index: Cell<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ObjectPropertyIteratorFastPath {
    None,
    PlainNamed,
    PackedIndexed,
}

#[repr(C)]
pub struct ObjectPropertyIteratorCacheData {
    pub header: CellHeader,
    pub shape_is_dictionary: Cell<bool>,
    pub fast_path: Cell<ObjectPropertyIteratorFastPath>,
    pub receiver_has_magical_length: Cell<bool>,
    pub prototype_chain_needs_enumeration_check: bool,
    pub indexed_property_count: Cell<u32>,
    pub shape_dictionary_generation: Cell<u32>,
    pub shape: NullableMember<Shape>,
    pub prototype_chain_validity: NullableMember<WatchpointSet>,
    pub property_values: InterpreterBuffer<Value>,
    /// For each key, the offset of the receiver's own property it names in the named property storage of objects of
    /// the shape, or `u32::MAX` where it names none (an index, or a key of the prototype chain). Empty where the shape
    /// is a dictionary, which can change in place. JIT code reads `object[key]` and `object.hasOwnProperty(key)` for
    /// the key at an index of the loop through it, for objects of the shape.
    pub property_offsets: ThinSlice<u32>,
    pub storage: ObjectPropertyIteratorCacheDataStorage,
}

#[derive(Default)]
#[repr(C)]
pub struct ObjectPropertyIteratorCache {
    pub data: OwnedSlot<Option<Gc<ObjectPropertyIteratorCacheData>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct EnvironmentCoordinate {
    pub hops: u32,
    pub index: u32,
}

impl EnvironmentCoordinate {
    pub const INVALID_MARKER: u32 = 0xffff_fffe;
}
