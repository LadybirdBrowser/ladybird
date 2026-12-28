/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};
use core::num::NonZeroU32;
use core::ops::{ControlFlow, Range};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String};
use libgc_api::Trace;

use crate::bytecode::executable::StaticPropertyLookupCacheSite;
use crate::gc::class::{GcCell, class_of, define_cell};
use crate::gc::gc_ref_cell::ref_cell_for_trace;
use crate::gc::root::MarkedVec;
use crate::gc::visitor::Visitor;
use crate::gc::weak::GcWeak;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::{IndexedStorageKind, Object};
use crate::layout::shape::MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{call, call_function_object, length_of_array_like};
use crate::runtime::array::Array;
use crate::runtime::big_int_object::BigIntObject;
use crate::runtime::boolean_object::BooleanObject;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::json_text_parser::{PREDICTED_OBJECT_SLOTS, create_json_string, parse_json_text};
use crate::runtime::native_function::raw_native;
use crate::runtime::number_object::NumberObject;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::primitive_string::{InlineString, PrimitiveString};
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::{NonSymbolPropertyKey, PropertyKey};
use crate::runtime::raw_json_object::RawJSONObject;
use crate::runtime::realm::Realm;
use crate::runtime::shape::Shape;
use crate::runtime::special_property_cache::{self, SpecialPropertyKey};
use crate::runtime::string_object::StringObject;
use crate::runtime::value::{DecimalDigits, append_number_to_string, same_value};
use crate::utf16::{
    MAX_STRING_LENGTH, Utf16StringBuilder, Utf16View, try_append_json_key, try_append_quoted_escaped_for_json,
};

type JSONPropertyIndex = HashMap<NonSymbolPropertyKey, u32, foldhash::fast::RandomState>;

enum JSONPropertyRecords {
    // NB: Objects with a matching prediction can share the names. The positions
    //     of the matching values follow from the records of their subtrees.
    Names(Box<[NonSymbolPropertyKey]>),
    Indexed(JSONPropertyIndex),
}

/// A JSON Parse Record is a Record value used to describe the initial state of a value parsed from JSON text.
/// https://tc39.es/ecma262/#sec-json-parse-record
enum JSONParseRecord {
    // NB: Only primitive values expose their source text to a reviver.
    Primitive(Range<u32>),
    // NB: The records of a container's children immediately follow its record. The next
    //     record after the whole subtree lets us step over it in constant time.
    Container { next: u32, entries: Option<NonZeroU32> },
}

/// The JSON Parse Records of one text, in source order. Keep the original values rooted
/// even if a reviver detaches them from the object graph.
pub struct JSONParseRecords<'vm> {
    // [[Value]]: the value produced by evaluation of [[ParseNode]].
    values: MarkedVec<'vm, Value>,
    records: Vec<JSONParseRecord>,
    // [[Entries]]: only non-empty objects need a mapping from property keys to records.
    properties: Vec<JSONPropertyRecords>,
    predicted_keys: [Option<NonZeroU32>; PREDICTED_OBJECT_SLOTS],
}

struct ReviverState<'a, 'vm> {
    reviver: Gc<FunctionObject>,
    records: &'a JSONParseRecords<'vm>,
    text: Utf16View<'a>,
    empty_shape: Gc<Shape>,
    source_shape: Gc<Shape>,
}

impl<'vm> JSONParseRecords<'vm> {
    const ROOT: usize = 0;

    fn new(vm: &'vm Vm) -> Self {
        Self {
            values: MarkedVec::new(vm),
            records: Vec::new(),
            properties: Vec::new(),
            predicted_keys: [None; PREDICTED_OBJECT_SLOTS],
        }
    }

    pub(super) fn start_container(&mut self) -> usize {
        let index = self.records.len();
        self.values.push(Value::UNDEFINED);
        self.records.push(JSONParseRecord::Container { next: 0, entries: None });
        index
    }

    pub(super) fn finish(&mut self, record: usize, value: Value, source: Range<usize>) {
        // NB: Each record consumes at least one code unit and the whole string fits in u32.
        if !value.is_object() {
            self.values.push(value);
            let start = u32::try_from(source.start).expect("the source offset fits in u32");
            let end = u32::try_from(source.end).expect("the source offset fits in u32");
            self.records.push(JSONParseRecord::Primitive(start..end));
        } else {
            self.values.set(record, value);
            let end = self.records.len();
            let JSONParseRecord::Container { next, .. } = &mut self.records[record] else {
                unreachable!("only containers have a record before their value");
            };
            *next = u32::try_from(end).expect("the record index fits in u32");
        }
    }

    fn take_child(&self, children: &mut Range<usize>) -> Option<usize> {
        if children.start == children.end {
            return None;
        }
        let child = children.start;
        children.start = self.next_record(child);
        Some(child)
    }

    fn next_record(&self, record: usize) -> usize {
        match self.records[record] {
            JSONParseRecord::Primitive(_) => record + 1,
            JSONParseRecord::Container { next, .. } => next as usize,
        }
    }

    pub(super) fn use_predicted_keys(&mut self, record: usize, slot: usize) {
        let JSONParseRecord::Container { entries, .. } = &mut self.records[record] else {
            unreachable!("only objects have property keys");
        };
        // OPTIMIZATION: The same exact prefix matches that let the parser skip the
        //               keys let us share their names. The values and their positions
        //               belong to this object and can have quite different subtrees.
        *entries = self.predicted_keys[slot];
        debug_assert!(entries.is_some());
    }

    pub(super) fn set_keys(&mut self, record: usize, keys: &[NonSymbolPropertyKey], prediction: Option<usize>) {
        // NB: A prediction covers at most this many names. Larger objects use
        //     a table to keep changes to their enumeration order linear in size.
        let entries = if keys.len() <= MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY as usize {
            JSONPropertyRecords::Names(keys.into())
        } else {
            let mut entries = JSONPropertyIndex::default();
            let mut child = record + 1;
            for key in keys {
                entries.insert(key.clone(), u32::try_from(child).expect("the record index fits in u32"));
                child = self.next_record(child);
            }
            debug_assert_eq!(child, self.records.len());
            JSONPropertyRecords::Indexed(entries)
        };
        let JSONParseRecord::Container { entries: index, .. } = &mut self.records[record] else {
            unreachable!("only objects have property keys");
        };
        self.properties.push(entries);
        // NB: Use one-based indices so an absent property map takes no extra space.
        *index = NonZeroU32::new(u32::try_from(self.properties.len()).expect("the entry index fits in u32"));
        if let Some(slot) = prediction {
            self.predicted_keys[slot] = *index;
        }
    }

    fn entry_record(&self, entries: &JSONPropertyRecords, first: usize, key: &PropertyKey) -> Option<usize> {
        match entries {
            JSONPropertyRecords::Names(names) => {
                let mut child = first;
                let mut result = None;
                // NB: Only the last occurrence of a duplicate name contributes a source.
                for name in names {
                    if &**name == key {
                        result = Some(child);
                    }
                    child = self.next_record(child);
                }
                result
            }
            JSONPropertyRecords::Indexed(entries) => entries.get(key).map(|&record| record as usize),
        }
    }

    fn matches_value(&self, record: usize, value: Value) -> bool {
        // OPTIMIZATION: The original value is usually still in the slot. Equal
        //               representations imply SameValue, including for signed zero.
        let original = self.values.get(record).expect("the record exists");
        original == value || same_value(original, value)
    }
}

#[repr(C)]
#[derive(Trace)]
pub struct JSONObject {
    base: Object,
}

define_object_class!(JSONObject, extends: [Object], methods: {
    initialize: JSONObject::initialize,
    ..ORDINARY_OBJECT_METHODS
});

const STRINGIFY_OBJECT_STACK_LINEAR_LOOKUP_LIMIT: usize = 32;

fn address_of<T>(cell: Gc<T>) -> usize {
    cell.as_ptr().addr()
}

/// The objects that are being serialized, from the stack of them the VM keeps alive, which a serialization nested in
/// a toJSON or replacer call shares with the one it is nested in.
struct StringifyObjectStack<'vm> {
    objects: &'vm RefCell<Vec<Gc<Object>>>,
    /// Where the objects of this serialization start on the stack.
    base: usize,
    /// How many of the objects at the top of the stack were not looked for among the ones below them yet (see
    /// push_without_cycle_check()).
    pending_cycle_checks: usize,
    /// The length of the JSON text when the first of those objects was pushed.
    text_length_at_first_pending_cycle_check: usize,
    /// Whether something that may run code was reached. Code can change the objects being serialized, so that one of
    /// them is serialized a second time without being reached a third time. From then on every object is looked for
    /// when it is pushed.
    code_may_have_run: bool,
    /// The addresses of the objects that were looked for, when there are too many of them to look through.
    lookup: HashSet<usize, foldhash::fast::RandomState>,
}

impl<'vm> StringifyObjectStack<'vm> {
    /// NB: An object that is on the stack twice is found at the latest when this many objects wait to be looked for,
    ///     which is how a cycle through objects that run no code ends.
    const MAXIMUM_PENDING_CYCLE_CHECKS: usize = 64;
    /// NB: The text of a cycle is thrown away, so the objects that wait are also looked for when this much text was
    ///     made since the first of them was pushed.
    const MAXIMUM_PENDING_TEXT_LENGTH: usize = 64 * 1024;

    fn new(vm: &'vm Vm) -> Self {
        let objects = &vm.json_stringify_cache().objects;
        Self {
            objects,
            base: objects.borrow().len(),
            pending_cycle_checks: 0,
            text_length_at_first_pending_cycle_check: 0,
            code_may_have_run: false,
            lookup: HashSet::default(),
        }
    }

    fn len(&self) -> usize {
        self.objects.borrow().len() - self.base
    }

    /// How many objects were looked for among the ones below them, which are the ones at the bottom of the stack.
    fn checked_len(&self) -> usize {
        self.len() - self.pending_cycle_checks
    }

    fn checked_objects_contain(&self, object: Gc<Object>) -> bool {
        if self.lookup.is_empty() {
            let checked_end = self.base + self.checked_len();
            return self.objects.borrow()[self.base..checked_end].contains(&object);
        }
        self.lookup.contains(&address_of(object))
    }

    /// Notes that the object above the checked ones is not among them.
    fn note_checked(&mut self, object: Gc<Object>) {
        if self.checked_len() == STRINGIFY_OBJECT_STACK_LINEAR_LOOKUP_LIMIT {
            let checked_end = self.base + self.checked_len();
            for seen_object in &self.objects.borrow()[self.base..checked_end] {
                self.lookup.insert(address_of(*seen_object));
            }
        }
        if !self.lookup.is_empty() {
            self.lookup.insert(address_of(object));
        }
    }

    /// Looks for each object that push_without_cycle_check() pushed among the ones below it. Returns whether one of
    /// them is there, which is a cycle.
    #[inline]
    fn has_pending_cycle(&mut self) -> bool {
        self.pending_cycle_checks != 0 && self.check_pending_cycles()
    }

    #[inline(never)]
    fn check_pending_cycles(&mut self) -> bool {
        while self.pending_cycle_checks != 0 {
            let object = self.objects.borrow()[self.base + self.checked_len()];
            if self.checked_objects_contain(object) {
                return true;
            }
            self.note_checked(object);
            self.pending_cycle_checks -= 1;
        }
        false
    }

    /// Whether `object` is being serialized. No cycle check is pending when this is called.
    fn contains(&self, object: Gc<Object>) -> bool {
        assert!(
            self.pending_cycle_checks == 0,
            "the objects being serialized were looked for"
        );
        self.checked_objects_contain(object)
    }

    /// Pushes an object that contains() did not find. No cycle check is pending when this is called.
    fn push(&mut self, object: Gc<Object>) {
        assert!(
            self.pending_cycle_checks == 0,
            "the objects being serialized were looked for"
        );
        self.note_checked(object);
        self.objects.borrow_mut().push(object);
    }

    /// Pushes an object without looking for it among the ones being serialized, which has_pending_cycle() does later,
    /// unless code may have run, and then it is looked for at once. `text_length` is the length of the JSON text so
    /// far. Returns whether a cycle was found.
    ///
    /// OPTIMIZATION: While no code runs, an object that is being serialized twice is reached again and again, and the
    ///               text is thrown away when the cycle is found, so nothing observes how late that is. Objects that
    ///               are serialized without running code are looked for only before code runs, or when many of them
    ///               or much text wait, and most of them are done before any of that happens.
    #[inline]
    fn push_without_cycle_check(&mut self, object: Gc<Object>, text_length: usize) -> bool {
        if self.code_may_have_run {
            if self.contains(object) {
                return true;
            }
            self.push(object);
            return false;
        }
        if self.pending_cycle_checks == 0 {
            self.text_length_at_first_pending_cycle_check = text_length;
        }
        self.objects.borrow_mut().push(object);
        self.pending_cycle_checks += 1;
        (self.pending_cycle_checks >= Self::MAXIMUM_PENDING_CYCLE_CHECKS
            || text_length - self.text_length_at_first_pending_cycle_check > Self::MAXIMUM_PENDING_TEXT_LENGTH)
            && self.check_pending_cycles()
    }

    fn pop(&mut self) {
        assert!(self.len() > 0, "an object is being serialized");
        let object = self.objects.borrow_mut().pop().expect("an object is being serialized");
        if self.pending_cycle_checks != 0 {
            self.pending_cycle_checks -= 1;
            return;
        }
        if self.lookup.is_empty() {
            return;
        }
        self.lookup.remove(&address_of(object));
        if self.len() <= STRINGIFY_OBJECT_STACK_LINEAR_LOOKUP_LIMIT {
            self.lookup.clear();
        }
    }
}

impl Drop for StringifyObjectStack<'_> {
    fn drop(&mut self) {
        // NB: A serialization that throws leaves the objects it was serializing.
        self.objects.borrow_mut().truncate(self.base);
    }
}

/// A property name is written before we know whether the value will be omitted. Keep overflow reversible until
/// the property is committed, and stop allocating output while the result is too long.
#[derive(Default)]
struct StringifyBuilder {
    text: Utf16StringBuilder,
    overflowed: bool,
}

impl StringifyBuilder {
    fn len(&self) -> usize {
        if self.overflowed {
            MAX_STRING_LENGTH + 1
        } else {
            self.text.len()
        }
    }

    fn truncate(&mut self, mark: usize) {
        if mark <= MAX_STRING_LENGTH {
            self.text.truncate(mark);
            self.overflowed = false;
        }
    }

    fn can_append(&mut self, length: usize) -> bool {
        self.overflowed |= self.text.len() + length > MAX_STRING_LENGTH;
        !self.overflowed
    }

    fn append(&mut self, view: Utf16View<'_>) {
        if self.can_append(view.length_in_code_units()) {
            self.text.append(view);
        }
    }

    #[inline]
    fn append_ascii(&mut self, text: &str) {
        if self.can_append(text.len()) {
            self.text.append_ascii(text);
        }
    }

    fn append_string(&mut self, string: Gc<PrimitiveString>) {
        // Avoid flattening a rope if the string and its quotes alone would exceed the limit.
        if self.can_append(string.length_in_utf16_code_units() + 2) {
            self.append_quoted_escaped_for_json(string.utf16_string_view());
        }
    }

    #[inline]
    fn append_json_named_key(&mut self, key: &PropertyKey, first: bool) {
        if !self.overflowed {
            self.overflowed = try_append_json_key(
                &mut self.text,
                Utf16View::of_fly_string(key.as_string()),
                first,
                MAX_STRING_LENGTH,
            )
            .is_none();
        }
    }

    fn append_quoted_escaped_for_json(&mut self, view: Utf16View<'_>) {
        if !self.overflowed {
            self.overflowed = try_append_quoted_escaped_for_json(&mut self.text, view, MAX_STRING_LENGTH).is_none();
        }
    }

    fn finish(self) -> Option<Utf16String> {
        (!self.overflowed).then(|| self.text.into_utf16_string())
    }
}

struct StringifyCachedProperty {
    property: NonSymbolPropertyKey,
    offset: u32,
    /// The range in StringifyShapeInfo::keys of a comma, the key as a JSON string, and a colon.
    key_start: u16,
    /// Zero if the key did not fit in the cache.
    key_length: u16,
}

impl StringifyCachedProperty {
    #[inline(always)]
    fn append_serialized_key(&self, builder: &mut StringifyBuilder, keys: ak::Utf16View<'_>, first: bool) {
        if self.key_length == 0 {
            self.append_uncached_key(builder, first);
            return;
        }
        let skip = usize::from(first);
        let start = usize::from(self.key_start) + skip;
        let length = usize::from(self.key_length) - skip;
        if builder.can_append(length) {
            builder.text.append(keys.slice(start..start + length));
        }
    }

    #[inline(never)]
    fn append_uncached_key(&self, builder: &mut StringifyBuilder, first: bool) {
        builder.append_json_named_key(&self.property, first);
    }
}

/// What JSON.stringify knows of the named properties of objects that have the same shape.
struct StringifyShapeInfo {
    /// The properties it serializes: their keys as JSON strings followed by a colon, and where their values are.
    properties: Vec<StringifyCachedProperty>,
    /// All quoted keys share a single allocation.
    keys: Utf16StringBuilder,
}

impl StringifyShapeInfo {
    fn new(shape: Gc<Shape>) -> Self {
        let mut properties = Vec::with_capacity(shape.property_count() as usize);
        // OPTIMIZATION: Leave room for eight characters and the comma, quotes and colon per key.
        let mut keys =
            Utf16StringBuilder::with_capacity(properties.capacity().saturating_mul(12).min(u16::MAX as usize));
        shape.for_each_property_in_insertion_order(|property_key, metadata| {
            let Some(property) = NonSymbolPropertyKey::new(property_key.clone()) else {
                return ControlFlow::Continue(());
            };
            if !metadata.attributes.is_enumerable() {
                return ControlFlow::Continue(());
            }
            assert!(property_key.is_string());

            // OPTIMIZATION: Bound the space retained by the cache. Larger keys are quoted on demand.
            let start = keys.len();
            if try_append_json_key(
                &mut keys,
                Utf16View::of_fly_string(property_key.as_string()),
                false,
                u16::MAX as usize,
            )
            .is_none()
            {
                keys.truncate(start);
            }
            properties.push(StringifyCachedProperty {
                property,
                offset: metadata.offset,
                key_start: start as u16,
                key_length: (keys.len() - start) as u16,
            });
            ControlFlow::Continue(())
        });
        Self { properties, keys }
    }
}

struct StringifyShapeCacheEntry {
    shape: GcWeak<Shape>,
    info: Rc<StringifyShapeInfo>,
}

type StringifyShapeCacheSet = [Option<StringifyShapeCacheEntry>; JsonStringifyCache::WAYS];

/// What JSON.stringify keeps between the values it serializes: the properties of the shapes of the objects it
/// serialized last, in a small table indexed by a hash of the shape. The shapes are weak, so that the table never keeps
/// a realm alive.
pub struct JsonStringifyCache {
    entries: RefCell<Box<[StringifyShapeCacheSet; JsonStringifyCache::SET_COUNT]>>,
    /// The objects that are being serialized, which the VM keeps alive.
    objects: RefCell<Vec<Gc<Object>>>,
    /// The length of the last JSON text, which the next one likely has too.
    last_text_length: Cell<usize>,
    /// Whether the last JSON text needed UTF-16 storage, so the next builder starts wide instead of widening partway.
    last_was_utf16: Cell<bool>,
}

impl JsonStringifyCache {
    #[cfg_attr(
        ladybird_gc_lints,
        expect(gc_container_on_stack, reason = "the VM makes its caches before its heap")
    )]
    pub(crate) fn new() -> Self {
        Self {
            entries: RefCell::new(Box::new([const { [const { None }; Self::WAYS] }; Self::SET_COUNT])),
            objects: RefCell::new(Vec::new()),
            last_text_length: Cell::new(0),
            last_was_utf16: Cell::new(false),
        }
    }
}

// SAFETY: The objects being serialized are the only cells the cache keeps alive; its shapes are weak.
unsafe impl Trace for JsonStringifyCache {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Nothing writes the objects while a collection traces them.
        unsafe { ref_cell_for_trace(&self.objects) }.trace(visitor);
    }
}

impl JsonStringifyCache {
    const SET_COUNT: usize = 16;
    const WAYS: usize = 4;
    /// The most that the builder of a JSON text starts out with room for.
    const MAXIMUM_INITIAL_TEXT_CAPACITY: usize = 64 * 1024;

    fn slot(shape: Gc<Shape>) -> usize {
        let address = address_of(shape) as u64;
        ((address >> 6) ^ (address >> 12)) as usize % Self::SET_COUNT
    }

    /// Once the shape dies, its cached keys and their quoted spellings can never be used again.
    pub(crate) fn remove_dead_entries(&self) {
        for entry in self.entries.borrow_mut().iter_mut().flatten() {
            if entry.as_ref().is_some_and(|entry| entry.shape.get().is_none()) {
                *entry = None;
            }
        }
    }

    /// What JSON.stringify knows of the objects of `shape`.
    fn info(&self, vm: &Vm, shape: Gc<Shape>) -> Rc<StringifyShapeInfo> {
        let slot = Self::slot(shape);
        // OPTIMIZATION: Alternating between two common shapes that hash to the same slot must not
        //               evict the other shape and re-quote all of its keys for each object.
        for entry in &self.entries.borrow()[slot] {
            if let Some(entry) = entry
                && entry.shape.get() == Some(shape)
            {
                return entry.info.clone();
            }
        }
        self.make_info(vm, shape, slot)
    }

    #[inline(never)]
    fn make_info(&self, vm: &Vm, shape: Gc<Shape>, slot: usize) -> Rc<StringifyShapeInfo> {
        let info = Rc::new(StringifyShapeInfo::new(shape));
        let entry = StringifyShapeCacheEntry {
            shape: GcWeak::new(vm.heap(), shape),
            info: info.clone(),
        };
        let set = &mut self.entries.borrow_mut()[slot];
        set.rotate_right(1);
        set[0] = Some(entry);
        info
    }
}

struct StringifyState<'vm> {
    replacer_function: Option<Gc<FunctionObject>>,
    object_stack: StringifyObjectStack<'vm>,
    indent_depth: usize,
    gap: Utf16String,
    has_gap: bool,
    property_list: Option<Rc<Vec<Utf16String>>>,
    /// The shape that was looked up last with what is known of it, which the next object likely has too.
    last_shape_info: Option<(Gc<Shape>, Rc<StringifyShapeInfo>)>,
    builder: StringifyBuilder,
}

impl StringifyState<'_> {
    #[inline(always)]
    fn shape_info(&mut self, vm: &Vm, shape: Gc<Shape>) -> Rc<StringifyShapeInfo> {
        if let Some((last_shape, info)) = &self.last_shape_info
            && *last_shape == shape
        {
            return info.clone();
        }
        let info = vm.json_stringify_cache().info(vm, shape);
        self.last_shape_info = Some((shape, info.clone()));
        info
    }
}

/// Whether `object` is an ordinary object whose JSON text is that of its indexed and named properties, with no toJSON
/// method to call first.
#[inline]
fn is_fast_plain_json_object(object: Gc<Object>) -> bool {
    core::ptr::eq(class_of(object), Object::CLASS)
        && object.eligible_for_own_property_enumeration_fast_path()
        && !object.has_intrinsic_accessors()
        && !object.has_parameter_map()
        && !object.shape().is_dictionary()
        && !object.may_interfere_with_indexed_property_access()
        && special_property_cache::known(&object, SpecialPropertyKey::ToJson)
            .is_some_and(|to_json| to_json.is_undefined())
}

/// Whether `object` is an array whose JSON text is that of its elements, with no toJSON method to call first.
#[inline(always)]
fn is_fast_json_array(object: Gc<Object>) -> bool {
    object
        .downcast::<Array>()
        .is_some_and(|array| array.is_simple_packed_array())
        && special_property_cache::known(&object, SpecialPropertyKey::ToJson)
            .is_some_and(|to_json| to_json.is_undefined())
}

fn can_use_direct_property_access(object: Gc<Object>) -> bool {
    // OPTIMIZATION: Ordinary non-dictionary objects can snapshot their shape and read data
    //               properties directly by offset while that shape remains unchanged.
    object.eligible_for_own_property_enumeration_fast_path()
        && !object.has_intrinsic_accessors()
        && !object.has_parameter_map()
        && !object.is_platform_object()
        && !object.shape().is_dictionary()
        && (object.indexed_storage_kind() == IndexedStorageKind::None
            || (core::ptr::eq(class_of(object), Object::CLASS) && !object.may_interfere_with_indexed_property_access()))
}

fn can_serialize_json_dictionary(object: Gc<Object>) -> bool {
    core::ptr::eq(class_of(object), Object::CLASS)
        && object.shape().is_dictionary()
        && object.eligible_for_own_property_enumeration_fast_path()
        && !object.has_intrinsic_accessors()
        && !object.has_parameter_map()
        && !object.has_unimplemented_properties()
        && !object.may_interfere_with_indexed_property_access()
}

#[inline(always)]
fn append_json_integer<const PREFIX: u8>(builder: &mut StringifyBuilder, number: i32) {
    if builder.overflowed {
        return;
    }
    if PREFIX != 0 && (0..10).contains(&number) {
        builder.text.append_ascii_bytes(&[PREFIX, b'0' + number as u8]);
    } else {
        let mut digits = DecimalDigits::new_signed(i64::from(number));
        if PREFIX != 0 {
            digits.prepend(PREFIX);
        }
        builder.text.append_ascii_bytes(digits.as_bytes());
    }
    builder.overflowed = builder.text.len() > MAX_STRING_LENGTH;
}

#[inline(always)]
fn append_json_number(builder: &mut StringifyBuilder, value: Value) {
    if value.is_int32() {
        append_json_integer::<0>(builder, value.as_i32());
    } else if !builder.overflowed {
        // OPTIMIZATION: zmij writes a shortest decimal straight into a byte buffer. It uses fixed-point notation
        //               in [1e-5, 1e16) and appends ".0" to integers. ECMAScript uses [1e-6, 1e21). Fall back
        //               to Number::toString where they differ and for negative zero.
        let number = value.as_f64();
        let magnitude = number.abs();
        if magnitude == 0.0 || (1e-6..1e-5).contains(&magnitude) || (1e16..1e21).contains(&magnitude) {
            append_number_to_string(&mut builder.text, number);
        } else {
            let mut buffer = zmij::Buffer::new();
            let text = buffer.format_finite(number);
            builder.text.append_ascii(text.strip_suffix(".0").unwrap_or(text));
        }
        builder.overflowed = builder.text.len() > MAX_STRING_LENGTH;
    }
}

/// Appends the JSON text of `value` if serializing it runs no code: a string, a number, a boolean, null, or undefined,
/// which is null where it is not left out. Returns whether it did.
#[inline(always)]
fn append_json_primitive(builder: &mut StringifyBuilder, value: Value) -> bool {
    if value.is_string() {
        builder.append_string(value.as_string());
    } else if value.is_finite_number() {
        append_json_number(builder, value);
    } else if value.is_boolean() {
        builder.append_ascii(if value.as_bool() { "true" } else { "false" });
    } else if value.is_null() || value.is_undefined() || value.is_number() {
        // NB: A number that is not finite is null.
        builder.append_ascii("null");
    } else {
        return false;
    }
    true
}

/// Writes an index as a quoted property key together with its separator and colon.
#[inline(always)]
fn append_json_index(builder: &mut StringifyBuilder, index: u32, first: bool) {
    if index < 10 {
        let key = [b',', b'"', b'0' + index as u8, b'"', b':'];
        let key = &key[usize::from(first)..];
        if builder.can_append(key.len()) {
            builder.text.append_ascii_bytes(key);
        }
    } else {
        append_json_large_index(builder, index, first);
    }
}

fn append_json_large_index(builder: &mut StringifyBuilder, index: u32, first: bool) {
    let mut digits = DecimalDigits::new(u64::from(index));
    digits.prepend(b'"');
    if !first {
        digits.prepend(b',');
    }
    if builder.can_append(digits.as_bytes().len() + 2) {
        builder.text.append_ascii_bytes(digits.as_bytes());
        builder.text.append_ascii("\":");
    }
}

/// Appends what comes before the value of `property` in the JSON text of an object: a comma unless the property is
/// the first one, a line break and the indentation if there is a gap, the key as a JSON string, and a colon, which a
/// space follows if there is a gap.
#[inline(always)]
fn append_json_property_prefix<const HAS_GAP: bool>(
    state: &mut StringifyState<'_>,
    property: &StringifyCachedProperty,
    keys: ak::Utf16View<'_>,
    first: bool,
) {
    if !HAS_GAP {
        property.append_serialized_key(&mut state.builder, keys, first);
        return;
    }
    append_json_property_prefix_with_gap(state, property, keys, first);
}

#[inline(never)]
fn append_json_property_prefix_with_gap(
    state: &mut StringifyState<'_>,
    property: &StringifyCachedProperty,
    keys: ak::Utf16View<'_>,
    first: bool,
) {
    if !first {
        state.builder.append_ascii(",");
    }
    state.builder.append_ascii("\n");
    write_indent(&mut state.builder, &state.gap, state.indent_depth);
    property.append_serialized_key(&mut state.builder, keys, true);
    state.builder.append_ascii(" ");
}

/// Appends primitives that can be serialized without running code. For compact output, also try
/// one level of short nested arrays.
#[inline(always)]
fn append_json_array_element(
    builder: &mut StringifyBuilder,
    value: Value,
    stack: Option<&StringifyObjectStack<'_>>,
) -> bool {
    if !value.is_object() {
        return append_json_primitive(builder, value);
    }
    let Some(stack) = stack else {
        return false;
    };
    let object = value.as_object();
    if !is_fast_json_array(object) {
        // OPTIMIZATION: A Raw JSON object is frozen, has a null prototype
        //               and cannot have a toJSON method.
        if let Some(raw) = object.downcast::<RawJSONObject>() {
            builder.append(raw.raw_json().utf16_string_view());
            return true;
        }
        return false;
    }

    // NB: An array of primitives cannot be its own ancestor unless a callback changed it.
    if stack.code_may_have_run && stack.contains(object) {
        return false;
    }

    append_json_nested_array(builder, &object)
}

/// Try short nested arrays of primitives, such as coordinates, with no recursive calls
/// to the full serializer. An object or any other unsupported value cancels the attempt.
#[inline(never)]
fn append_json_nested_array(builder: &mut StringifyBuilder, object: &Object) -> bool {
    let mut elements = [Value::EMPTY; 16];
    let length = object.indexed_packed_elements_span_size() as usize;
    if length > elements.len() {
        return false;
    }
    object.copy_indexed_packed_elements(&mut elements[..length]);
    let elements = &elements[..length];
    let mark = builder.len();
    let (remaining, is_first) = match elements.split_first() {
        Some((first, _)) if first.is_object() => return false,
        Some((first, rest)) if first.is_int32() => {
            // OPTIMIZATION: Include the opening bracket in the first integer's digits.
            append_json_integer::<b'['>(builder, first.as_i32());
            (rest, false)
        }
        _ => {
            builder.append_ascii("[");
            (elements, true)
        }
    };
    let (_, next_value) = append_json_array_elements(builder, remaining, is_first, None, None);
    if next_value.is_some() {
        builder.truncate(mark);
        return false;
    }
    builder.append_ascii("]");
    true
}

const JSON_ARRAY_CHUNK_SIZE: usize = 128;

/// Write consecutive integers with their commas in one buffer for a compact array.
#[inline(never)]
fn append_json_integer_run(builder: &mut StringifyBuilder, elements: &[Value], is_first: bool) -> usize {
    // NB: Each i32 needs at most a comma, a minus sign, and ten digits. Start with commas
    //     and skip one byte between numbers instead of writing each separator separately.
    let mut buffer = [b','; JSON_ARRAY_CHUNK_SIZE * 12];
    let mut position = 0;
    let mut count = 0;
    for &value in elements {
        if !value.is_int32() {
            break;
        }
        let number = value.as_i32();
        if (0..10).contains(&number) {
            buffer[position + 1] = b'0' + number as u8;
            position += 2;
        } else {
            let digits = DecimalDigits::new_signed(i64::from(number));
            let digits = digits.as_bytes();
            position += 1;
            buffer[position..position + digits.len()].copy_from_slice(digits);
            position += digits.len();
        }
        count += 1;
    }
    // NB: The caller checked the first element is an integer.
    let text = &buffer[usize::from(is_first)..position];
    if builder.can_append(text.len()) {
        builder.text.append_ascii_bytes(text);
    }
    count
}

/// Copy a run of packed elements in bounded chunks to amortize the bounds checks.
/// Stop at the first element that needs the full serializer. Anything copied after it is
/// discarded before calling code that might change the array or run the garbage collector.
#[inline(never)]
fn append_json_array_run(
    builder: &mut StringifyBuilder,
    array: &Object,
    start: u32,
    end: u32,
    gap: Option<(&Utf16String, usize)>,
    stack: &StringifyObjectStack<'_>,
) -> (usize, Option<Value>) {
    let mut index = start;
    let mut chunk = [Value::EMPTY; JSON_ARRAY_CHUNK_SIZE];
    while index < end {
        let count = ((end - index) as usize).min(chunk.len());
        array.copy_indexed_packed_elements_from(index, &mut chunk[..count]);
        let mut elements = &chunk[..count];
        // OPTIMIZATION: Collect a run of integers when it can amortize the temporary buffer.
        if count >= 8 && gap.is_none() && chunk[0].is_int32() {
            let written = append_json_integer_run(builder, &chunk[..count], index == 0);
            index += written as u32;
            if written == count {
                continue;
            }
            elements = &chunk[written..count];
        }
        let (visited, next) = if let Some(gap) = gap {
            append_json_array_elements(builder, elements, index == 0, Some(gap), None)
        } else {
            append_json_array_elements(builder, elements, index == 0, None, Some(stack))
        };
        index += visited as u32;
        if next.is_some() {
            return ((index - start) as usize, next);
        }
    }
    ((index - start) as usize, None)
}

/// Appends elements up to the first one that needs the full serializer, including the separator before
/// that element. Returns the number of elements appended and the next element, if any.
#[inline(always)]
fn append_json_array_elements(
    builder: &mut StringifyBuilder,
    elements: &[Value],
    is_first: bool,
    gap_and_indent_depth: Option<(&Utf16String, usize)>,
    stack: Option<&StringifyObjectStack<'_>>,
) -> (usize, Option<Value>) {
    let mut elements_with_indices = elements.iter().copied().enumerate();
    if is_first && let Some((_, first)) = elements_with_indices.next() {
        if let Some((gap, indent_depth)) = gap_and_indent_depth {
            builder.append_ascii("\n");
            write_indent(builder, gap, indent_depth);
        }
        if !append_json_array_element(builder, first, stack) {
            return (0, Some(first));
        }
    }
    // OPTIMIZATION: The remaining elements all have a comma, which we can write with the value.
    for (offset, value) in elements_with_indices {
        if let Some((gap, indent_depth)) = gap_and_indent_depth {
            builder.append_ascii(",\n");
            write_indent(builder, gap, indent_depth);
        } else if value.is_int32() {
            append_json_integer::<b','>(builder, value.as_i32());
            continue;
        } else if value.is_boolean() {
            builder.append_ascii(if value.as_bool() { ",true" } else { ",false" });
            continue;
        } else if value.is_nullish() {
            builder.append_ascii(",null");
            continue;
        } else {
            builder.append_ascii(",");
        }
        if !append_json_array_element(builder, value, stack) {
            return (offset, Some(value));
        }
    }
    (elements.len(), None)
}

fn write_indent(builder: &mut StringifyBuilder, gap: &Utf16String, depth: usize) {
    let gap = Utf16View::of_string(gap);
    if builder.can_append(gap.length_in_code_units() * depth) {
        builder.text.append_repeated(gap, depth);
    }
}

fn json_malformed<T>(vm: &Vm) -> ThrowCompletionOr<T> {
    vm.throw_completion(ErrorKind::SyntaxError, ErrorType::JsonMalformed, &[])
}

impl JSONObject {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<JSONObject> {
        realm.create_object(vm, |_| JSONObject {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.object_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;
        let attr = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        object.define_native_function(
            vm,
            realm,
            &names.stringify,
            raw_native!(JSONObject::stringify),
            3,
            attr,
            None,
        );
        object.define_native_function(vm, realm, &names.parse, raw_native!(JSONObject::parse), 2, attr, None);
        object.define_native_function(
            vm,
            realm,
            &names.rawJSON,
            raw_native!(JSONObject::raw_json),
            1,
            attr,
            None,
        );
        object.define_native_function(
            vm,
            realm,
            &names.isRawJSON,
            raw_native!(JSONObject::is_raw_json),
            1,
            attr,
            None,
        );

        // 25.5.3 JSON [ @@toStringTag ], https://tc39.es/ecma262/#sec-json-@@tostringtag
        object.define_direct_property(
            vm,
            &PropertyKey::from(vm.well_known_symbols().to_string_tag),
            Value::from_string(PrimitiveString::create_from_fly_string(
                vm,
                &Utf16FlyString::from_utf8("JSON"),
            )),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    // 25.5.2 JSON.stringify ( value [ , replacer [ , space ] ] ), https://tc39.es/ecma262/#sec-json.stringify
    /// The base implementation of stringify, which is exposed for the test runners to communicate with the scripts they
    /// run.
    pub fn stringify_impl(
        vm: &Vm,
        value: Value,
        replacer: Value,
        space: Value,
    ) -> ThrowCompletionOr<Option<Utf16String>> {
        let realm = vm.current_realm().expect("JSON is stringified in a realm");

        let stringify_cache = vm.json_stringify_cache();
        let initial_capacity = stringify_cache
            .last_text_length
            .get()
            .min(JsonStringifyCache::MAXIMUM_INITIAL_TEXT_CAPACITY);
        let builder = if stringify_cache.last_was_utf16.get() {
            Utf16StringBuilder::with_utf16_capacity(initial_capacity)
        } else {
            Utf16StringBuilder::with_capacity(initial_capacity)
        };

        let mut state = StringifyState {
            replacer_function: None,
            object_stack: StringifyObjectStack::new(vm),
            indent_depth: 0,
            gap: Utf16String::default(),
            has_gap: false,
            property_list: None,
            last_shape_info: None,
            builder: StringifyBuilder {
                text: builder,
                overflowed: false,
            },
        };

        if replacer.is_object() {
            if replacer.as_object().is_function() {
                state.replacer_function = Some(replacer.as_function());
            } else {
                let is_array = replacer.is_array(vm)?;
                if is_array {
                    let replacer_object = replacer.as_object();
                    let replacer_length = length_of_array_like(vm, &replacer_object)?;
                    const LINEAR_SEARCH_LIMIT: usize = 32;
                    let mut list: Vec<Utf16String> = Vec::new();
                    let mut seen: Option<HashSet<Utf16String, foldhash::fast::RandomState>> = None;
                    for i in 0..replacer_length {
                        let replacer_value = replacer_object.get(vm, &PropertyKey::from_number(i))?;
                        let mut item = None;
                        if replacer_value.is_string() {
                            item = Some(replacer_value.as_string().utf16_string());
                        } else if replacer_value.is_number() {
                            item = Some(replacer_value.to_utf16_string(vm).must());
                        } else if replacer_value.is_object() {
                            let value_object = replacer_value.as_object();
                            if value_object.is::<StringObject>() || value_object.is::<NumberObject>() {
                                item = Some(replacer_value.to_utf16_string(vm)?);
                            }
                        }
                        let Some(item) = item else {
                            continue;
                        };
                        let is_new = if list.len() < LINEAR_SEARCH_LIMIT {
                            !list.contains(&item)
                        } else {
                            seen.get_or_insert_with(|| list.iter().cloned().collect())
                                .insert(item.clone())
                        };
                        if is_new {
                            list.push(item);
                        }
                    }
                    state.property_list = Some(Rc::new(list));
                }
            }
        }

        let mut space = space;
        let mut space_string = None;
        if space.is_string() {
            space_string = Some(space.as_string().utf16_string());
        } else if space.is_object() {
            let space_object = space.as_object();
            if space_object.is::<NumberObject>() {
                space = space.to_number(vm)?;
            } else if space_object.is::<StringObject>() {
                space_string = Some(space.to_utf16_string(vm)?);
            }
        }

        if space.is_number() {
            // NB: AK's min() converts the integer to an int, which saturates for infinities and large numbers.
            let space_mv = 10.min(space.to_integer_or_infinity(vm).must() as i32);
            state.gap = if space_mv < 1 {
                Utf16String::default()
            } else {
                Utf16String::from_utf8(&" ".repeat(space_mv as usize))
            };
        } else if let Some(space_string) = space_string {
            let space_string_view = Utf16View::of_string(&space_string);
            if space_string_view.length_in_code_units() <= 10 {
                state.gap = space_string;
            } else {
                state.gap = space_string_view.substring_view(0, 10).to_utf16_string();
            }
        } else {
            state.gap = Utf16String::default();
        }
        state.has_gap = !state.gap.is_empty();

        let empty_key = PropertyKey::from(Utf16FlyString::default());
        let wrote_value = if state.replacer_function.is_some() {
            let wrapper = Object::create(vm, realm, Some(realm.object_prototype()));
            wrapper.create_data_property_or_throw(vm, &empty_key, value).must();
            Self::serialize_json_property(vm, &mut state, &empty_key, wrapper)?
        } else {
            // OPTIMIZATION: Only a replacer function sees the wrapper, as the holder of the value, and Get of the empty
            //               key on it gives the value.
            Self::serialize_json_value(vm, &mut state, &empty_key, None, value)?
        };
        if !wrote_value {
            return Ok(None);
        }

        let Some(text) = state.builder.finish() else {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::StringSizeMustNotOverflow, &[]);
        };
        stringify_cache.last_text_length.set(text.length_in_code_units());
        // Predict the next width from the finished string, which can be narrower than the builder.
        stringify_cache
            .last_was_utf16
            .set(matches!(text.as_units(), ak::Utf16StringUnits::Utf16(_)));
        Ok(Some(text))
    }

    // 25.5.2 JSON.stringify ( value [ , replacer [ , space ] ] ), https://tc39.es/ecma262/#sec-json.stringify
    fn stringify(vm: &Vm) -> ThrowCompletionOr<Value> {
        if vm.argument_count() == 0 {
            return Ok(Value::UNDEFINED);
        }

        let value = vm.argument(0);
        let replacer = vm.argument(1);
        let space = vm.argument(2);

        let Some(string) = Self::stringify_impl(vm, value, replacer, space)? else {
            return Ok(Value::UNDEFINED);
        };

        Ok(Value::from_string(PrimitiveString::create(vm, string)))
    }

    /// Throws the TypeError of a cycle if one of the objects that were pushed without a cycle check is being
    /// serialized twice. Everything that may run code does this first, so that no code runs after a cycle, and
    /// every object that is pushed after it is looked for at once.
    #[inline]
    fn check_pending_cycles(vm: &Vm, state: &mut StringifyState<'_>) -> ThrowCompletionOr<()> {
        if state.object_stack.has_pending_cycle() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::JsonCircular, &[]);
        }
        state.object_stack.code_may_have_run = true;
        Ok(())
    }

    /// Throws a RangeError if the text is already too long. Only the name of a property whose value is left out is
    /// taken back, so an overflow is final by the time the next property or element is serialized.
    #[inline]
    fn check_text_length(vm: &Vm, state: &StringifyState<'_>) -> ThrowCompletionOr<()> {
        if state.builder.overflowed {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::StringSizeMustNotOverflow, &[]);
        }
        Ok(())
    }

    /// The current value of an ordinary, writable, enumerable and configurable
    /// own data property. A CreateDataProperty with that value has no effect.
    #[inline]
    fn json_default_data_property(vm: &Vm, object: Gc<Object>, key: &PropertyKey) -> Option<Value> {
        if object.has_unimplemented_properties() || object.may_interfere_with_indexed_property_access() {
            return None;
        }
        // NB: Host arrays can override [[DefineOwnProperty]], even for an
        //     existing packed element. Check the exact class of the holder.
        let class = class_of(object);
        let property = if core::ptr::eq(class, Array::CLASS) && key.is_number() {
            object.indexed_get(key.as_number())?
        } else if core::ptr::eq(class, Object::CLASS)
            && !object.has_intrinsic_accessors()
            && !object.has_parameter_map()
        {
            object.storage_get(vm, key)?
        } else {
            return None;
        };
        (property.attributes == DEFAULT_ATTRIBUTES && !property.value.is_accessor()).then_some(property.value)
    }

    #[inline]
    fn get_json_property(vm: &Vm, holder: Gc<Object>, key: &PropertyKey) -> ThrowCompletionOr<Value> {
        match Self::json_default_data_property(vm, holder, key) {
            Some(value) => Ok(value),
            None => holder.get(vm, key),
        }
    }

    // 25.5.2.1 SerializeJSONProperty ( state, key, holder ), https://tc39.es/ecma262/#sec-serializejsonproperty
    // 1.4.1 SerializeJSONProperty ( state, key, holder ), https://tc39.es/proposal-json-parse-with-source/#sec-serializejsonproperty
    // Returns true if a value was serialized, false if the value was undefined (should be omitted).
    fn serialize_json_property(
        vm: &Vm,
        state: &mut StringifyState<'_>,
        key: &PropertyKey,
        holder: Gc<Object>,
    ) -> ThrowCompletionOr<bool> {
        Self::check_pending_cycles(vm, state)?;

        // 1. Let value be ? Get(holder, key).
        let value = Self::get_json_property(vm, holder, key)?;

        Self::serialize_json_value(vm, state, key, Some(holder), value)
    }

    fn serialize_json_value(
        vm: &Vm,
        state: &mut StringifyState<'_>,
        key: &PropertyKey,
        holder: Option<Gc<Object>>,
        mut value: Value,
    ) -> ThrowCompletionOr<bool> {
        // OPTIMIZATION: These primitive values do not perform a toJSON lookup. Without a replacer,
        //               they can be emitted before entering the observable part of the algorithm.
        if state.replacer_function.is_none() {
            if value.is_null() {
                state.builder.append_ascii("null");
                return Ok(true);
            }
            if value.is_boolean() {
                state
                    .builder
                    .append_ascii(if value.as_bool() { "true" } else { "false" });
                return Ok(true);
            }
            if value.is_string() {
                state.builder.append_string(value.as_string());
                return Ok(true);
            }
            if value.is_finite_number() {
                append_json_number(&mut state.builder, value);
                return Ok(true);
            }
            if value.is_object() && state.property_list.is_none() && is_fast_plain_json_object(value.as_object()) {
                Self::serialize_fast_plain_object(vm, state, value.as_object())?;
                return Ok(true);
            }
            if value.is_object() && is_fast_json_array(value.as_object()) {
                Self::serialize_json_array(vm, state, value.as_object())?;
                return Ok(true);
            }
        }

        // NB: What follows may run code.
        Self::check_pending_cycles(vm, state)?;

        // 2. If Type(value) is Object or BigInt, then
        if value.is_object() || value.is_bigint() {
            // a. Let toJSON be ? GetV(value, "toJSON").
            let to_json = if value.is_object() {
                special_property_cache::get(vm, &value.as_object(), SpecialPropertyKey::ToJson)?
            } else {
                value.get_with_cache(
                    vm,
                    &NAMES.toJSON,
                    vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::JSONSerializeToJSON),
                )?
            };

            // b. If IsCallable(toJSON) is true, then
            if to_json.is_function() {
                // i. Set value to ? Call(toJSON, value, « key »).
                let key_string = Self::json_property_name(vm, key);
                value = call(vm, to_json, value, &[key_string])?;
            }
        }

        // 3. If state.[[ReplacerFunction]] is not undefined, then
        if let Some(replacer_function) = state.replacer_function {
            // a. Set value to ? Call(state.[[ReplacerFunction]], holder, « key, value »).
            let key_string = Self::json_property_name(vm, key);
            let holder = holder.expect("a replacer function has a holder to see");
            value = call_function_object(vm, replacer_function, Value::from_object(holder), &[key_string, value])?;
        }

        // 4. If Type(value) is Object, then
        if value.is_object() {
            let value_object = value.as_object();

            // a. If value has an [[IsRawJSON]] internal slot, then
            if let Some(raw) = value_object.downcast::<RawJSONObject>() {
                // i. Return ! Get(value, "rawJSON").
                state.builder.append(raw.raw_json().utf16_string_view());
                return Ok(true);
            }
            // b. If value has a [[NumberData]] internal slot, then
            if value_object.is::<NumberObject>() {
                // i. Set value to ? ToNumber(value).
                value = value.to_number(vm)?;
            }
            // c. Else if value has a [[StringData]] internal slot, then
            else if value_object.is::<StringObject>() {
                // i. Set value to ? ToString(value).
                value = Value::from_string(PrimitiveString::create(vm, value.to_utf16_string(vm)?));
            }
            // d. Else if value has a [[BooleanData]] internal slot, then
            else if let Some(boolean) = value_object.downcast::<BooleanObject>() {
                // i. Set value to value.[[BooleanData]].
                value = Value::from_bool(boolean.boolean());
            }
            // e. Else if value has a [[BigIntData]] internal slot, then
            else if let Some(bigint) = value_object.downcast::<BigIntObject>() {
                // i. Set value to value.[[BigIntData]].
                value = Value::from_bigint(bigint.bigint());
            }
        }

        // 5. If value is null, return "null".
        if value.is_null() {
            state.builder.append_ascii("null");
            return Ok(true);
        }

        // 6. If value is true, return "true".
        // 7. If value is false, return "false".
        if value.is_boolean() {
            state
                .builder
                .append_ascii(if value.as_bool() { "true" } else { "false" });
            return Ok(true);
        }

        // 8. If Type(value) is String, return QuoteJSONString(value).
        if value.is_string() {
            state.builder.append_string(value.as_string());
            return Ok(true);
        }

        // 9. If Type(value) is Number, then
        if value.is_number() {
            // a. If value is finite, return ! ToString(value).
            if value.is_finite_number() {
                append_json_number(&mut state.builder, value);
                return Ok(true);
            }

            // b. Return "null".
            state.builder.append_ascii("null");
            return Ok(true);
        }

        // 10. If Type(value) is BigInt, throw a TypeError exception.
        if value.is_bigint() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::JsonBigInt, &[]);
        }

        // 11. If Type(value) is Object and IsCallable(value) is false, then
        if value.is_object() && !value.is_function() {
            let value_object = value.as_object();

            if value_object.is::<Array>() {
                Self::serialize_json_array(vm, state, value_object)?;
                return Ok(true);
            }

            // a. Let isArray be ? IsArray(value).
            let is_array = value_object.is_proxy_object() && value.is_array(vm)?;

            // b. If isArray is true, return ? SerializeJSONArray(state, value).
            if is_array {
                Self::serialize_json_array(vm, state, value_object)?;
                return Ok(true);
            }

            // c. Return ? SerializeJSONObject(state, value).
            Self::serialize_json_object(vm, state, value_object)?;
            return Ok(true);
        }

        // 12. Return undefined.
        Ok(false)
    }

    fn serialize_json_object_property(
        vm: &Vm,
        state: &mut StringifyState<'_>,
        object: Gc<Object>,
        key: &PropertyKey,
        first: &mut bool,
    ) -> ThrowCompletionOr<()> {
        if key.is_symbol() {
            return Ok(());
        }

        // Mark position before writing anything for this property
        let mark = state.builder.len();

        if state.has_gap {
            if !*first {
                state.builder.append_ascii(",");
            }
            state.builder.append_ascii("\n");
            write_indent(&mut state.builder, &state.gap, state.indent_depth);
        }

        let omit_comma = *first || state.has_gap;
        if key.is_number() {
            append_json_index(&mut state.builder, key.as_number(), omit_comma);
        } else {
            state.builder.append_json_named_key(key, omit_comma);
        }
        if state.has_gap {
            state.builder.append_ascii(" ");
        }

        // Serialize value
        let wrote_value = Self::serialize_json_property(vm, state, key, object)?;

        if wrote_value {
            *first = false;
        } else {
            // Rollback - value was undefined, remove everything we wrote for this property
            state.builder.truncate(mark);
        }
        Ok(())
    }

    /// The keys of EnumerableOwnProperties(object, key) are strings. Keep them
    /// as property keys until a call actually needs a JavaScript string.
    fn enumerable_json_keys(vm: &Vm, object: Gc<Object>) -> ThrowCompletionOr<Vec<NonSymbolPropertyKey>> {
        let mut keys = Vec::with_capacity(object.own_properties_count());
        // OPTIMIZATION: If the shape gives the keys in their entirety, take the
        //               snapshot directly. Never retain a table borrow across a call.
        if object.indexed_storage_kind() == IndexedStorageKind::None
            && object.own_string_keyed_properties_are_in_shape()
        {
            object.shape().for_each_property_in_insertion_order(|key, metadata| {
                if metadata.attributes.is_enumerable()
                    && let Some(key) = NonSymbolPropertyKey::new(key.clone())
                {
                    keys.push(key);
                }
                ControlFlow::Continue(())
            });
            return Ok(keys);
        }
        object.for_each_own_property_with_enumerability(vm, |key, enumerable| {
            if enumerable && let Some(key) = NonSymbolPropertyKey::new(key.clone()) {
                keys.push(key);
            }
            Ok(())
        })?;
        Ok(keys)
    }

    fn serialize_json_own_properties(
        vm: &Vm,
        state: &mut StringifyState<'_>,
        object: Gc<Object>,
        first: &mut bool,
    ) -> ThrowCompletionOr<()> {
        for property in Self::enumerable_json_keys(vm, object)? {
            Self::check_text_length(vm, state)?;
            Self::serialize_json_object_property(vm, state, object, &property, first)?;
        }
        Ok(())
    }

    /// Emit primitive data properties until serializing a value could change the object.
    /// The caller can then snapshot the remaining keys before running any JavaScript.
    fn append_json_indexed_primitives(builder: &mut StringifyBuilder, object: &Object, first: &mut bool) -> u32 {
        // OPTIMIZATION: With consecutive names only the last digit usually changes.
        //               Leave room for the comma, quotes, colon and all ten digits of a u32.
        let mut key = [0; 14];
        let last_digit = key.len() - 3;
        let mut start = last_digit - 2;
        key[start..].copy_from_slice(b",\"0\":");
        let count = object.indexed_packed_element_count();
        for index in 0..count {
            if let Some(element) = object.indexed_get(index) {
                let value = element.value;
                if !value.is_undefined() && !value.is_symbol() {
                    let mark = builder.len();
                    let prefix = &key[start + usize::from(*first)..];
                    if builder.can_append(prefix.len()) {
                        builder.text.append_ascii_bytes(prefix);
                    }
                    if !append_json_primitive(builder, value) {
                        builder.truncate(mark);
                        return index;
                    }
                    *first = false;
                    if builder.overflowed {
                        return count;
                    }
                }
            }

            // NB: Skipped values and holes still advance the index.
            if key[last_digit] < b'9' {
                key[last_digit] += 1;
                continue;
            }
            let mut digit = last_digit;
            while key[digit] == b'9' {
                key[digit] = b'0';
                digit -= 1;
            }
            // NB: Carrying into the opening quote grows the number by one digit.
            if digit == start + 1 {
                start -= 1;
                key[start] = b',';
                key[start + 1] = b'"';
                key[digit] = b'1';
            } else {
                key[digit] += 1;
            }
        }
        count
    }

    /// Snapshot the remaining enumerable indices before a getter or toJSON can change the object.
    /// For packed storage the count alone describes all those keys. Read the values as we go
    /// since later properties can change or even be inherited by the time we get to them.
    fn serialize_json_indexed_properties(
        vm: &Vm,
        state: &mut StringifyState<'_>,
        object: Gc<Object>,
        first: &mut bool,
    ) -> ThrowCompletionOr<()> {
        let mut start = 0;
        if !state.has_gap && object.indexed_storage_kind() != IndexedStorageKind::Dictionary {
            start = Self::append_json_indexed_primitives(&mut state.builder, &object, first);
            if start == object.indexed_packed_element_count() {
                return Ok(());
            }
        }

        if object.indexed_storage_kind() == IndexedStorageKind::Packed {
            for index in start..object.indexed_packed_element_count() {
                Self::serialize_json_indexed_property(vm, state, object, first, index)?;
            }
        } else {
            let mut indices = object.indexed_indices();
            if object.indexed_storage_kind() == IndexedStorageKind::Dictionary {
                indices.retain(|&index| {
                    object
                        .indexed_get(index)
                        .is_some_and(|property| property.attributes.is_enumerable())
                });
            }
            for index in indices {
                if index >= start {
                    Self::serialize_json_indexed_property(vm, state, object, first, index)?;
                }
            }
        }
        Ok(())
    }

    fn serialize_json_indexed_property(
        vm: &Vm,
        state: &mut StringifyState<'_>,
        object: Gc<Object>,
        first: &mut bool,
        index: u32,
    ) -> ThrowCompletionOr<()> {
        Self::check_text_length(vm, state)?;
        if !state.has_gap
            && let Some(element) = object.indexed_get(index)
            && !element.value.is_accessor()
        {
            let value = element.value;
            if value.is_undefined() || value.is_symbol() {
                return Ok(());
            }
            let mark = state.builder.len();
            append_json_index(&mut state.builder, index, *first);
            if append_json_primitive(&mut state.builder, value)
                || Self::serialize_json_value(vm, state, &PropertyKey::from(index), Some(object), value)?
            {
                *first = false;
            } else {
                state.builder.truncate(mark);
            }
            return Ok(());
        }
        Self::serialize_json_object_property(vm, state, object, &PropertyKey::from(index), first)
    }

    /// Serialize a dictionary of data properties without collecting the names or
    /// looking them up again. No user code or GC can run while the table is borrowed.
    /// On failure the caller discards the partial output before running any code.
    fn append_json_dictionary_primitives(builder: &mut StringifyBuilder, object: &Object, first: &mut bool) -> bool {
        match object.indexed_storage_kind() {
            IndexedStorageKind::None => {}
            IndexedStorageKind::Dictionary => {
                for index in object.indexed_indices() {
                    let element = object.indexed_get(index).expect("only present indices are listed");
                    if !element.attributes.is_enumerable() || element.value.is_undefined() || element.value.is_symbol()
                    {
                        continue;
                    }
                    append_json_index(builder, index, *first);
                    if !append_json_primitive(builder, element.value) {
                        return false;
                    }
                    *first = false;
                }
            }
            IndexedStorageKind::Packed | IndexedStorageKind::Holey => {
                if Self::append_json_indexed_primitives(builder, object, first) != object.indexed_packed_element_count()
                {
                    return false;
                }
            }
        }
        let mut complete = true;
        object.shape().for_each_property_in_insertion_order(|key, metadata| {
            if !metadata.attributes.is_enumerable() || !key.is_string() {
                return ControlFlow::Continue(());
            }
            let value = object.get_direct(metadata.offset);
            if value.is_undefined() || value.is_symbol() {
                return ControlFlow::Continue(());
            }
            builder.append_json_named_key(key, *first);
            if !append_json_primitive(builder, value) {
                complete = false;
                return ControlFlow::Break(());
            }
            *first = false;
            if builder.overflowed {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        complete
    }

    fn serialize_json_dictionary_properties(
        vm: &Vm,
        state: &mut StringifyState<'_>,
        object: Gc<Object>,
        first: &mut bool,
    ) -> ThrowCompletionOr<()> {
        let mark = state.builder.len();
        if Self::append_json_dictionary_primitives(&mut state.builder, &object, first) {
            return Ok(());
        }
        state.builder.truncate(mark);
        *first = true;
        // NB: Snapshot the named keys before an indexed getter can change them.
        //     A dictionary can change in place, so check both its identity and its
        //     generation before using a saved offset after a callback.
        let shape = object.shape();
        let generation = shape.dictionary_generation();
        let mut properties = Vec::with_capacity(shape.property_count() as usize);
        shape.for_each_property_in_insertion_order(|key, metadata| {
            if metadata.attributes.is_enumerable()
                && let Some(key) = NonSymbolPropertyKey::new(key.clone())
            {
                properties.push((key, metadata.offset));
            }
            ControlFlow::Continue(())
        });

        if object.indexed_storage_kind() != IndexedStorageKind::None {
            Self::serialize_json_indexed_properties(vm, state, object, first)?;
        }
        for (key, offset) in properties {
            Self::check_text_length(vm, state)?;
            if object.shape() == shape && shape.dictionary_generation() == generation {
                let value = object.get_direct(offset);
                if !value.is_accessor() {
                    if value.is_undefined() || value.is_symbol() {
                        continue;
                    }
                    let mark = state.builder.len();
                    state.builder.append_json_named_key(&key, *first);
                    if append_json_primitive(&mut state.builder, value)
                        || Self::serialize_json_value(vm, state, &key, Some(object), value)?
                    {
                        *first = false;
                    } else {
                        state.builder.truncate(mark);
                    }
                    continue;
                }
            }
            Self::serialize_json_object_property(vm, state, object, &key, first)?;
        }
        Ok(())
    }

    /// Serializes an object that is_fast_plain_json_object() accepts, when there is no property list. Values that
    /// run no code are appended as they are read, and the object is looked for among the ones being serialized only
    /// before code runs (see StringifyObjectStack::push_without_cycle_check()).
    fn serialize_fast_plain_object(
        vm: &Vm,
        state: &mut StringifyState<'_>,
        object: Gc<Object>,
    ) -> ThrowCompletionOr<()> {
        // OPTIMIZATION: Whether there is a gap is the same for the whole text, so each case has its own code.
        if state.has_gap {
            Self::serialize_fast_plain_object_impl::<true>(vm, state, object)
        } else {
            Self::serialize_fast_plain_object_impl::<false>(vm, state, object)
        }
    }

    /// Snapshot named keys before an indexed property can run code. A shape with
    /// no named properties needs no snapshot even if a callback adds some later.
    #[inline(always)]
    fn serialize_json_shape_properties<const HAS_GAP: bool>(
        vm: &Vm,
        state: &mut StringifyState<'_>,
        object: Gc<Object>,
        first: &mut bool,
    ) -> ThrowCompletionOr<()> {
        let initial_shape = object.shape();
        let info = (initial_shape.property_count() != 0).then(|| state.shape_info(vm, initial_shape));
        if object.indexed_storage_kind() != IndexedStorageKind::None {
            Self::serialize_json_indexed_properties(vm, state, object, first)?;
        }
        let Some(info) = info else {
            return Ok(());
        };
        let keys = info.keys.as_view();
        for property in &info.properties {
            Self::check_text_length(vm, state)?;
            if object.shape() == initial_shape {
                let value = object.get_direct(property.offset);
                if !value.is_accessor() {
                    if value.is_undefined() || value.is_symbol() {
                        continue;
                    }
                    let mark = state.builder.len();
                    append_json_property_prefix::<HAS_GAP>(state, property, keys, *first);

                    if append_json_primitive(&mut state.builder, value)
                        || Self::serialize_json_value(vm, state, &property.property, Some(object), value)?
                    {
                        *first = false;
                    } else {
                        state.builder.truncate(mark);
                    }
                    continue;
                }
            }
            Self::serialize_json_object_property(vm, state, object, &property.property, first)?;
        }

        Ok(())
    }

    fn serialize_fast_plain_object_impl<const HAS_GAP: bool>(
        vm: &Vm,
        state: &mut StringifyState<'_>,
        object: Gc<Object>,
    ) -> ThrowCompletionOr<()> {
        if vm.did_reach_stack_space_limit() {
            // NB: A cycle that was not looked for yet is what the stack ran out for.
            Self::check_pending_cycles(vm, state)?;
            return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }

        if state.object_stack.push_without_cycle_check(object, state.builder.len()) {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::JsonCircular, &[]);
        }
        state.indent_depth += 1;

        state.builder.append_ascii("{");
        let mut first = true;
        Self::serialize_json_shape_properties::<HAS_GAP>(vm, state, object, &mut first)?;

        state.indent_depth -= 1;
        if HAS_GAP && !first {
            state.builder.append_ascii("\n");
            write_indent(&mut state.builder, &state.gap, state.indent_depth);
        }
        state.builder.append_ascii("}");
        state.object_stack.pop();
        Ok(())
    }

    // 25.5.2.4 SerializeJSONObject ( state, value ), https://tc39.es/ecma262/#sec-serializejsonobject
    fn serialize_json_object(vm: &Vm, state: &mut StringifyState<'_>, object: Gc<Object>) -> ThrowCompletionOr<()> {
        if vm.did_reach_stack_space_limit() {
            // NB: A cycle that was not looked for yet is what the stack ran out for.
            Self::check_pending_cycles(vm, state)?;
            return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }

        Self::check_pending_cycles(vm, state)?;
        if state.object_stack.contains(object) {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::JsonCircular, &[]);
        }

        state.object_stack.push(object);
        state.indent_depth += 1;

        state.builder.append_ascii("{");
        let position_after_open_brace = state.builder.len();
        let mut first = true;

        if let Some(property_list) = state.property_list.clone() {
            for property in property_list.iter() {
                Self::check_text_length(vm, state)?;
                Self::serialize_json_object_property(vm, state, object, &PropertyKey::from(property), &mut first)?;
            }
        } else if state.replacer_function.is_none() && !state.has_gap && can_use_direct_property_access(object) {
            Self::serialize_json_shape_properties::<false>(vm, state, object, &mut first)?;
        } else if state.replacer_function.is_none() && !state.has_gap && can_serialize_json_dictionary(object) {
            Self::serialize_json_dictionary_properties(vm, state, object, &mut first)?;
        } else {
            Self::serialize_json_own_properties(vm, state, object, &mut first)?;
        }

        // Close the object
        state.indent_depth -= 1;
        if state.builder.len() > position_after_open_brace && state.has_gap {
            state.builder.append_ascii("\n");
            write_indent(&mut state.builder, &state.gap, state.indent_depth);
        }
        state.builder.append_ascii("}");

        state.object_stack.pop();
        Ok(())
    }

    // 25.5.2.5 SerializeJSONArray ( state, value ), https://tc39.es/ecma262/#sec-serializejsonarray
    fn serialize_json_array(vm: &Vm, state: &mut StringifyState<'_>, object: Gc<Object>) -> ThrowCompletionOr<()> {
        if vm.did_reach_stack_space_limit() {
            // NB: A cycle that was not looked for yet is what the stack ran out for.
            Self::check_pending_cycles(vm, state)?;
            return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }

        // OPTIMIZATION: Packed arrays have no holes or indexed accessors, so their length and
        //               elements can be read directly while they remain packed.
        let simple_array = object
            .downcast::<Array>()
            .filter(|array| array.is_simple_packed_array());

        if simple_array.is_some() && state.replacer_function.is_none() {
            // NB: Nothing runs before the first element that is not a primitive is serialized.
            if state.object_stack.push_without_cycle_check(object, state.builder.len()) {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::JsonCircular, &[]);
            }
        } else {
            Self::check_pending_cycles(vm, state)?;
            if state.object_stack.contains(object) {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::JsonCircular, &[]);
            }
            state.object_stack.push(object);
        }
        state.indent_depth += 1;

        let length = match simple_array {
            Some(array) => u64::from(array.indexed_array_like_size()),
            None => length_of_array_like(vm, &object)?,
        };

        state.builder.append_ascii("[");

        // OPTIMIZATION: Read a run of packed elements directly until serialization could run code.
        let mut first_generic_index = 0;
        if let Some(array) = simple_array
            && state.replacer_function.is_none()
        {
            let mut index = 0u64;
            while index < length && array.is_simple_packed_array() {
                let builder = &mut state.builder;
                let is_first = index == 0;
                let end = array.indexed_packed_elements_span_size().min(length as u32);
                if index >= u64::from(end) {
                    break;
                }
                let first = array
                    .indexed_get(index as u32)
                    .expect("a packed array has its elements")
                    .value;
                let gap = state.has_gap.then_some((&state.gap, state.indent_depth));
                // OPTIMIZATION: An object usually needs the full serializer. Only read this element
                //               in that case, as a call to toJSON may change all the others.
                let (visited, next_value) = if first.is_object() {
                    let stack = (!state.has_gap).then_some(&state.object_stack);
                    append_json_array_elements(builder, core::slice::from_ref(&first), is_first, gap, stack)
                } else {
                    append_json_array_run(builder, &array, index as u32, end, gap, &state.object_stack)
                };
                index += visited as u64;
                let Some(value) = next_value else {
                    continue;
                };
                Self::check_text_length(vm, state)?;
                if value.is_object() && state.property_list.is_none() && is_fast_plain_json_object(value.as_object()) {
                    Self::serialize_fast_plain_object(vm, state, value.as_object())?;
                } else if value.is_object() && is_fast_json_array(value.as_object()) {
                    Self::serialize_json_array(vm, state, value.as_object())?;
                } else {
                    let key = PropertyKey::from_number(index);
                    if !Self::serialize_json_value(vm, state, &key, Some(object), value)? {
                        state.builder.append_ascii("null");
                    }
                }
                index += 1;
            }
            // NB: The rest of an array that a toJSON method made shorter or not packed is read one element at a time.
            first_generic_index = index;
        }

        for i in first_generic_index..length {
            Self::check_text_length(vm, state)?;
            // Write separator
            if i > 0 {
                state.builder.append_ascii(",");
                if state.has_gap {
                    state.builder.append_ascii("\n");
                    write_indent(&mut state.builder, &state.gap, state.indent_depth);
                }
            } else if state.has_gap {
                state.builder.append_ascii("\n");
                write_indent(&mut state.builder, &state.gap, state.indent_depth);
            }

            // Serialize value (undefined becomes null for arrays)
            let key = PropertyKey::from_number(i);
            let wrote_value = match simple_array {
                Some(array) if array.is_simple_packed_array() && i < u64::from(array.indexed_array_like_size()) => {
                    let value = array
                        .indexed_get(i as u32)
                        .expect("a packed array has its elements")
                        .value;
                    Self::serialize_json_value(vm, state, &key, Some(object), value)?
                }
                _ => Self::serialize_json_property(vm, state, &key, object)?,
            };
            if !wrote_value {
                state.builder.append_ascii("null");
            }
        }

        // Close the array
        state.indent_depth -= 1;
        if length > 0 && state.has_gap {
            state.builder.append_ascii("\n");
            write_indent(&mut state.builder, &state.gap, state.indent_depth);
        }
        state.builder.append_ascii("]");

        state.object_stack.pop();
        Ok(())
    }

    // 25.5.1 JSON.parse ( text [ , reviver ] ), https://tc39.es/ecma262/#sec-json.parse
    fn parse(vm: &Vm) -> ThrowCompletionOr<Value> {
        let text = vm.argument(0);
        let reviver = vm.argument(1);

        // 1. Let jsonString be ? ToString(text).
        // OPTIMIZATION: The argument keeps a string alive throughout the parse. Use its code units
        //               directly, including those stored inline in the string cell.
        let input;
        let converted;
        let json_string = if text.is_string() {
            input = text.as_string();
            input.resolved_utf16_string_view()
        } else {
            converted = text.to_utf16_string(vm)?;
            Utf16View::of_string(&converted)
        };

        // 2. Let parseResult be ? ParseJSON(jsonString).
        // 3. Let unfiltered be parseResult.[[Value]].
        // 4. If IsCallable(reviver) is false, return unfiltered.
        // OPTIMIZATION: Only a reviver can observe the parse records.
        if !reviver.is_function() {
            return Self::parse_json(vm, json_string, None);
        }
        let realm = vm.current_realm().expect("JSON is parsed in a realm");
        let mut root_record = JSONParseRecords::new(vm);
        let unfiltered = Self::parse_json(vm, json_string, Some(&mut root_record))?;

        // 5. Let root be OrdinaryObjectCreate(%Object.prototype%).
        let root = Object::create(vm, realm, Some(realm.object_prototype()));

        // 6. Let rootName be the empty String.
        let root_name = PropertyKey::from(Utf16FlyString::default());

        // 7. Perform ! CreateDataPropertyOrThrow(root, rootName, unfiltered).
        root.create_data_property_or_throw(vm, &root_name, unfiltered).must();

        // 8. Let snapshot be CreateJSONParseRecord(parseResult.[[ParseNode]], rootName, unfiltered).
        // NB: The records keep every value they reference alive themselves.

        // 9. Return ? InternalizeJSONProperty(root, rootName, reviver, snapshot).
        let empty_shape = realm.new_object_shape();
        let state = ReviverState {
            reviver: reviver.as_function(),
            records: &root_record,
            text: json_string,
            empty_shape,
            source_shape: empty_shape.create_put_transition(vm, &NAMES.source, DEFAULT_ATTRIBUTES),
        };
        Self::internalize_json_property(vm, root, &root_name, &state, Some(JSONParseRecords::ROOT))
    }

    // 25.5.1.1 ParseJSON ( text ), https://tc39.es/ecma262/#sec-ParseJSON
    pub fn parse_json<'vm>(
        vm: &'vm Vm,
        text: Utf16View<'_>,
        root_record: Option<&mut JSONParseRecords<'vm>>,
    ) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("JSON is parsed in a realm");

        // 1. If StringToCodePoints(text) is not a valid JSON text as specified in ECMA-404, throw a SyntaxError exception.
        // 2. Let scriptString be the string-concatenation of "(", text, and ");".
        // 3. Let script be ParseText(scriptString, Script).
        // 4. NOTE: The early error rules defined in 13.2.5.1 have special handling for the above invocation of ParseText.
        // 5. Assert: script is a Parse Node.
        // 6. Let result be ! Evaluation of script.
        // NB: Validate the text and construct the values while reading each token. Only
        //     JSON.parse with a reviver also needs the parse records.
        let result = parse_json_text(vm, realm, text, root_record)?;

        // 7. NOTE: The PropertyDefinitionEvaluation semantics defined in 13.2.5.5 have special handling for the above evaluation.
        // 8. Assert: result is either a String, a Number, a Boolean, an Object that is defined by either an ArrayLiteral or an ObjectLiteral, or null.

        // 9. Return the Record { [[ParseNode]]: script, [[Value]]: result }.
        // NB: The caller requesting a snapshot already has it in root_record.
        Ok(result)
    }

    /// Keys passed to a reviver, replacer or toJSON method are always strings.
    fn json_property_name(vm: &Vm, key: &PropertyKey) -> Value {
        // OPTIMIZATION: Array indices larger than the numeric string cache are normally
        //               used only once. Write them directly into a small string cell.
        if key.is_number() && key.as_number() as usize >= vm.numeric_string_cache().len() {
            let digits = DecimalDigits::new(u64::from(key.as_number()));
            Value::from_string(InlineString::create(vm, Utf16View::Ascii(digits.as_bytes())))
        } else {
            key.to_value(vm)
        }
    }

    // 25.5.1.4 InternalizeJSONProperty ( holder, name, reviver, parseRecord ), https://tc39.es/ecma262/#sec-internalizejsonproperty
    fn internalize_json_property(
        vm: &Vm,
        holder: Gc<Object>,
        name: &PropertyKey,
        state: &ReviverState<'_, '_>,
        parse_record: Option<usize>,
    ) -> ThrowCompletionOr<Value> {
        // NB: A reviver can replace a value with an arbitrarily deep object graph, which would otherwise run out of
        //     stack.
        if vm.did_reach_stack_space_limit() {
            return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }

        let records = state.records;

        // 1. Let value be ? Get(holder, name).
        let value = Self::get_json_property(vm, holder, name)?;

        // 2. Let context be OrdinaryObjectCreate(%Object.prototype%).
        // OPTIMIZATION: Allocate the context with the final shape once we know whether
        //               it has a source. No code runs between the two steps.
        let mut source = None;

        // 3. If parseRecord is a JSON Parse Record and SameValue(parseRecord.[[Value]], value) is true, then
        // NB: The original children follow their parent in source order. Object
        //     properties may need to be visited in a different order.
        let mut child_records = 0..0;
        let mut entry_records = None;
        if let Some(record) = parse_record
            && records.matches_value(record, value)
        {
            // a. If value is not an Object, then
            match &records.records[record] {
                JSONParseRecord::Primitive(range) => {
                    // i. Let parseNode be parseRecord.[[ParseNode]].
                    // ii. Assert: parseNode is neither an ArrayLiteral Parse Node nor an ObjectLiteral Parse Node.
                    // iii. Let sourceText be the source text matched by parseNode.
                    let source_text = state.text.substring_view(range.start as usize, range.len());
                    source = Some(create_json_string(vm, source_text));
                }
                JSONParseRecord::Container { next, entries } => {
                    // b. Let elementRecords be parseRecord.[[Elements]].
                    child_records = record + 1..*next as usize;
                    // c. Let entryRecords be parseRecord.[[Entries]].
                    entry_records = entries.map(|index| &records.properties[index.get() as usize - 1]);
                }
            }
        }
        // 4. Else,
        //     a. Let elementRecords be a new empty List.
        //     b. Let entryRecords be a new empty List.

        let context = if let Some(source) = source {
            // 3.a.iv. Perform ! CreateDataPropertyOrThrow(context, "source", CodePointsToString(sourceText)).
            let context = Object::create_with_premade_shape(vm, state.source_shape);
            context.initialize_direct(0, Value::from_string(source));
            context
        } else {
            Object::create_with_premade_shape(vm, state.empty_shape)
        };

        // 5. If value is an Object, then
        if value.is_object() {
            // a. Let isArray be ? IsArray(value).
            let is_array = value.is_array(vm)?;

            let value_object = value.as_object();
            let process_property = |key: &PropertyKey, child_record: Option<usize>| -> ThrowCompletionOr<()> {
                // 5.b.iv.3. Let newElement be ? InternalizeJSONProperty(value, propertyKey, reviver, elementRecord).
                // 5.c.ii.2. Let newElement be ? InternalizeJSONProperty(value, propertyKey, reviver, entryRecord).
                let new_element = Self::internalize_json_property(vm, value_object, key, state, child_record)?;
                // 5.b.iv.4, 5.c.ii.3. If newElement is undefined, then
                //     a. Perform ? value.[[Delete]](propertyKey).
                if new_element.is_undefined() {
                    value_object.internal_delete(vm, key)?;
                }
                // 5.b.iv.5, 5.c.ii.4. Else,
                //     a. Perform ? CreateDataProperty(value, propertyKey, newElement).
                // OPTIMIZATION: The callback can change the descriptor. Only skip the
                //               write if the property still has the exact desired state.
                else if Self::json_default_data_property(vm, value_object, key) != Some(new_element) {
                    value_object.create_data_property(vm, key, new_element, None, None)?;
                }
                Ok(())
            };

            // b. If isArray is true, then
            if is_array {
                // i. Let elementRecordsLength be the number of elements in elementRecords.
                // NB: Walk the original elements by skipping their subtrees. The live array
                //     may have changed length in a previous reviver call.
                // ii. Let length be ? LengthOfArrayLike(value).
                let length = length_of_array_like(vm, &value_object)?;
                // iii. Let index be 0.
                // iv. Repeat, while index < length,
                for index in 0..length {
                    // 1. Let propertyKey be ! ToString(𝔽(index)).
                    let property_key = PropertyKey::from_number(index);
                    // 2. If index < elementRecordsLength, let elementRecord be elementRecords[index]; else let elementRecord be empty.
                    let element_record = records.take_child(&mut child_records);
                    process_property(&property_key, element_record)?;
                    // 6. Set index to index + 1.
                }
            }
            // c. Else,
            else {
                // i. Let keys be ? EnumerableOwnProperties(value, key).
                let keys = Self::enumerable_json_keys(vm, value_object)?;
                // ii. For each String propertyKey of keys, do
                // OPTIMIZATION: If the list of names is unchanged, it has no duplicates
                //               and we can just walk the children in source order.
                let in_order =
                    matches!(entry_records, Some(JSONPropertyRecords::Names(names)) if names.as_ref() == keys);
                for key in keys {
                    // 1. If there exists an element entry of entryRecords such that entry.[[Key]] is propertyKey,
                    //    let entryRecord be entry; else let entryRecord be empty.
                    let entry_record = if in_order {
                        records.take_child(&mut child_records)
                    } else {
                        entry_records.and_then(|entries| records.entry_record(entries, child_records.start, &key))
                    };
                    process_property(&key, entry_record)?;
                }
            }
        }

        // 6. Return ? Call(reviver, holder, « name, value, context »).
        let name_string = Self::json_property_name(vm, name);
        call_function_object(
            vm,
            state.reviver,
            Value::from_object(holder),
            &[name_string, value, Value::from_object(context)],
        )
    }

    // 25.5.3 JSON.rawJSON ( text ), https://tc39.es/ecma262/#sec-json.rawjson
    fn raw_json(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("JSON.rawJSON runs in a realm");

        // 1. Let jsonString be ? ToString(text).
        let json_string = vm.argument(0).to_primitive_string(vm)?;
        let json_string_view = json_string.resolved_utf16_string_view();

        // 2. If jsonString is the empty String, throw a SyntaxError exception.
        if json_string_view.is_empty() {
            return json_malformed(vm);
        }

        // 3. If the first code unit of jsonString is not either an ASCII lowercase letter code unit (0x0061 through
        //    0x007A, inclusive), an ASCII digit code unit (0x0030 through 0x0039, inclusive), 0x0022 (QUOTATION MARK), or
        //    0x002D (HYPHEN-MINUS), throw a SyntaxError exception.
        let first_code_unit = u8::try_from(json_string_view.code_unit_at(0));
        if !matches!(first_code_unit, Ok(b'a'..=b'z' | b'0'..=b'9' | b'"' | b'-')) {
            let error_type = if matches!(first_code_unit, Ok(b'{' | b'[')) {
                ErrorType::JsonRawJSONNonPrimitive
            } else {
                ErrorType::JsonMalformed
            };
            return vm.throw_completion(ErrorKind::SyntaxError, error_type, &[]);
        }

        // 4. If the last code unit of jsonString is not either an ASCII lowercase letter code unit (0x0061 through 0x007A,
        //    inclusive), an ASCII digit code unit (0x0030 through 0x0039, inclusive), or 0x0022 (QUOTATION MARK), throw a
        //    SyntaxError exception.
        let last_code_unit = u8::try_from(json_string_view.code_unit_at(json_string_view.length_in_code_units() - 1));
        if !matches!(last_code_unit, Ok(b'a'..=b'z' | b'0'..=b'9' | b'"')) {
            return json_malformed(vm);
        }

        // 5. Let parseResult be ? ParseJSON(jsonString).
        let parse_result = Self::parse_json(vm, json_string_view, None)?;

        // 6. Assert: parseResult.[[Value]] is either a String, a Number, a Boolean, or null.
        assert!(
            parse_result.is_string() || parse_result.is_number() || parse_result.is_boolean() || parse_result.is_null()
        );

        // 7. Let internalSlotsList be « [[IsRawJSON]] ».
        // 8. Let obj be OrdinaryObjectCreate(null, internalSlotsList).
        // 9. Perform ! CreateDataPropertyOrThrow(obj, "rawJSON", jsonString).
        // 10. Perform ! SetIntegrityLevel(obj, frozen).
        let object = RawJSONObject::create(vm, realm, json_string);

        // 11. Return obj.
        Ok(Value::from_object(object))
    }

    // 1.1 JSON.isRawJSON ( O ), https://tc39.es/proposal-json-parse-with-source/#sec-json.israwjson
    #[allow(clippy::unnecessary_wraps, reason = "native functions can throw")]
    fn is_raw_json(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. If Type(O) is Object and O has an [[IsRawJSON]] internal slot, return true.
        // 2. Return false.
        let argument = vm.argument(0);
        Ok(Value::from_bool(
            argument.is_object() && argument.as_object().is::<RawJSONObject>(),
        ))
    }
}
