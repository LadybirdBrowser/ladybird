/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};
use core::ops::ControlFlow;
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
use crate::runtime::json_text_parser::parse_json_text;
use crate::runtime::native_function::raw_native;
use crate::runtime::number_object::NumberObject;
use crate::runtime::object::{
    IntegrityLevel, MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, PropertyKind, define_object_class,
};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::{NonSymbolPropertyKey, PropertyKey};
use crate::runtime::raw_json_object::RawJSONObject;
use crate::runtime::realm::Realm;
use crate::runtime::shape::Shape;
use crate::runtime::special_property_cache::{self, SpecialPropertyKey};
use crate::runtime::string_conversions::parse_first_number_f64;
use crate::runtime::string_object::StringObject;
use crate::runtime::value::{DecimalDigits, append_number_to_string, same_value};
use crate::simdjson;
use crate::utf16::{MAX_STRING_LENGTH, Utf16StringBuilder, Utf16View};

enum JSONPropertyRecords {
    Small(Vec<(Utf16String, usize)>),
    #[expect(
        clippy::box_collection,
        reason = "Keep the hash table out of the size of every parse record, including primitives"
    )]
    Indexed(Box<HashMap<Utf16String, usize, foldhash::fast::RandomState>>),
}

impl JSONPropertyRecords {
    fn insert(&mut self, key: Utf16String, record: usize) {
        const LINEAR_SEARCH_LIMIT: usize = 16;
        match self {
            Self::Small(entries) => {
                if let Some((_, previous)) = entries.iter_mut().find(|(name, _)| *name == key) {
                    *previous = record;
                } else {
                    entries.push((key, record));
                    if entries.len() > LINEAR_SEARCH_LIMIT {
                        let index = entries.drain(..).collect();
                        *self = Self::Indexed(Box::new(index));
                    }
                }
            }
            Self::Indexed(entries) => {
                entries.insert(key, record);
            }
        }
    }

    fn get(&self, key: &Utf16String) -> Option<usize> {
        match self {
            Self::Small(entries) => entries.iter().find(|(name, _)| name == key).map(|(_, record)| *record),
            Self::Indexed(entries) => entries.get(key).copied(),
        }
    }
}

/// A JSON Parse Record is a Record value used to describe the initial state of a value parsed from JSON text.
/// https://tc39.es/ecma262/#sec-json-parse-record
struct JSONParseRecord {
    // NB: In place of the spec's [[ParseNode]] field, we capture the source text
    //     matched by the parse node up front. It is present only when [[Value]] is
    //     a primitive, since the reviver context only exposes "source" for those.
    source: Option<Utf16String>,
    // [[Elements]]: if [[Value]] is an Array, the records for its elements; else empty.
    elements: Vec<usize>,
    // [[Entries]]: if [[Value]] is a non-Array Object, the records for its entries; else empty.
    entries: JSONPropertyRecords,
}

/// The JSON Parse Records of one text, by index, the root record first. Their [[Value]]s are kept in a marked list,
/// which keeps them alive while the reviver may detach them from the object graph.
pub struct JSONParseRecords<'vm> {
    // [[Value]]: the value produced by evaluation of [[ParseNode]].
    values: MarkedVec<'vm, Value>,
    records: Vec<JSONParseRecord>,
}

impl<'vm> JSONParseRecords<'vm> {
    pub const ROOT: usize = 0;

    pub fn new(vm: &'vm Vm) -> Self {
        let mut records = Self {
            values: MarkedVec::new(vm),
            records: Vec::new(),
        };
        records.create();
        records
    }

    fn create(&mut self) -> usize {
        self.values.push(Value::UNDEFINED);
        self.records.push(JSONParseRecord {
            source: None,
            elements: Vec::new(),
            entries: JSONPropertyRecords::Small(Vec::new()),
        });
        self.records.len() - 1
    }

    fn value(&self, record: usize) -> Value {
        self.values.get(record).expect("the record exists")
    }

    fn set_value(&mut self, record: usize, value: Value) {
        self.values.set(record, value);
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

    fn append_quoted_escaped_for_json(&mut self, view: Utf16View<'_>) {
        if !self.overflowed {
            self.overflowed = self
                .text
                .try_append_quoted_escaped_for_json(view, MAX_STRING_LENGTH)
                .is_none();
        }
    }

    fn finish(&self) -> Option<Utf16String> {
        (!self.overflowed).then(|| self.text.to_utf16_string())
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
    fn append_serialized_key(&self, builder: &mut StringifyBuilder, keys: Utf16View<'_>, first: bool) {
        if self.key_length == 0 {
            self.append_uncached_key(builder, first);
            return;
        }
        let skip = usize::from(first);
        let start = usize::from(self.key_start) + skip;
        let length = usize::from(self.key_length) - skip;
        if builder.can_append(length) {
            builder.text.append_short(keys.substring_view(start, length));
        }
    }

    #[inline(never)]
    fn append_uncached_key(&self, builder: &mut StringifyBuilder, first: bool) {
        if !first {
            builder.append_ascii(",");
        }
        builder.append_quoted_escaped_for_json(Utf16View::of_fly_string(self.property.as_string()));
        builder.append_ascii(":");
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
            keys.append_ascii(",");
            if keys
                .try_append_quoted_escaped_for_json(
                    Utf16View::of_fly_string(property_key.as_string()),
                    u16::MAX as usize - 1,
                )
                .is_some()
            {
                keys.append_ascii(":");
            } else {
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
    keys: Utf16View<'_>,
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
    keys: Utf16View<'_>,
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

/// Unescape a JSON string, properly handling \uXXXX escape sequences including lone surrogates.
/// simdjson validates UTF-8 strictly and rejects lone surrogates, but JSON allows them.
/// Returns None on malformed escape sequences.
fn unescape_json_string(raw: &[u8]) -> Option<Utf16String> {
    let mut builder: Vec<u16> = Vec::with_capacity(raw.len());

    let mut position = 0;
    let remaining = |position: usize| raw.len() - position;

    let consume_hex4 = |position: &mut usize| -> Option<u16> {
        if remaining(*position) < 4 {
            return None;
        }
        let mut value: u16 = 0;
        for _ in 0..4 {
            let character = raw[*position];
            *position += 1;
            value <<= 4;
            value |= u16::from(char::from(character).to_digit(16)? as u8);
        }
        Some(value)
    };

    while position < raw.len() {
        if raw[position] == b'\\' {
            position += 1;
            if position == raw.len() {
                return None;
            }
            let escaped = raw[position];
            position += 1;
            match escaped {
                b'"' => builder.push(u16::from(b'"')),
                b'\\' => builder.push(u16::from(b'\\')),
                b'/' => builder.push(u16::from(b'/')),
                b'b' => builder.push(0x08),
                b'f' => builder.push(0x0C),
                b'n' => builder.push(u16::from(b'\n')),
                b'r' => builder.push(u16::from(b'\r')),
                b't' => builder.push(u16::from(b'\t')),
                b'u' => builder.push(consume_hex4(&mut position)?),
                _ => return None,
            }
        } else {
            // Non-escaped character - copy UTF-8 code point to UTF-16
            let character = u32::from(raw[position]);
            position += 1;
            if character & 0x80 == 0 {
                // ASCII
                builder.push(character as u16);
            } else if character & 0xE0 == 0xC0 {
                // 2-byte UTF-8
                if position == raw.len() {
                    return None;
                }
                let character2 = u32::from(raw[position]);
                position += 1;
                let code_point = ((character & 0x1F) << 6) | (character2 & 0x3F);
                builder.push(code_point as u16);
            } else if character & 0xF0 == 0xE0 {
                // 3-byte UTF-8
                if remaining(position) < 2 {
                    return None;
                }
                let character2 = u32::from(raw[position]);
                let character3 = u32::from(raw[position + 1]);
                position += 2;
                let code_point = ((character & 0x0F) << 12) | ((character2 & 0x3F) << 6) | (character3 & 0x3F);
                builder.push(code_point as u16);
            } else if character & 0xF8 == 0xF0 {
                // 4-byte UTF-8 (needs surrogate pair)
                if remaining(position) < 3 {
                    return None;
                }
                let character2 = u32::from(raw[position]);
                let character3 = u32::from(raw[position + 1]);
                let character4 = u32::from(raw[position + 2]);
                position += 3;
                let code_point = ((character & 0x07) << 18)
                    | ((character2 & 0x3F) << 12)
                    | ((character3 & 0x3F) << 6)
                    | (character4 & 0x3F);
                let code_point = char::from_u32(code_point)?;
                let mut buffer = [0u16; 2];
                builder.extend_from_slice(code_point.encode_utf16(&mut buffer));
            } else {
                return None;
            }
        }
    }

    Some(Utf16String::from_utf16(&builder))
}

struct JSONTextBytes<'a> {
    text: Utf16View<'a>,
    /// The text as UTF-8 with each lone surrogate written as a \uXXXX escape, then SIMDJSON_PADDING zero bytes.
    utf8: Vec<u8>,
    length: usize,
    byte_to_code_unit_offsets: Vec<usize>,
}

impl JSONTextBytes<'_> {
    fn bytes(&self) -> &[u8] {
        &self.utf8[..self.length]
    }

    /// The text of a string or key without escapes, which `bytes` holds between two quotes, as UTF-8 that is not
    /// validated again.
    fn unescaped_text<'a>(&self, bytes: &'a [u8]) -> &'a str {
        assert!(self.bytes().as_ptr_range().contains(&bytes.as_ptr()) || bytes.is_empty());
        debug_assert!(core::str::from_utf8(bytes).is_ok());
        // SAFETY: The text is UTF-8 by construction, and `bytes` runs between two of its ASCII quotes.
        unsafe { core::str::from_utf8_unchecked(bytes) }
    }

    fn byte_offset_to_code_unit_offset(&self, byte_offset: usize) -> usize {
        if self.text.has_ascii_storage() {
            return byte_offset;
        }
        assert!(byte_offset < self.byte_to_code_unit_offsets.len());
        self.byte_to_code_unit_offsets[byte_offset]
    }

    /// The offset of a token simdjson returned, which is a part of these bytes.
    fn offset_of(&self, token: &[u8]) -> usize {
        let offset = token.as_ptr().addr() - self.utf8.as_ptr().addr();
        assert!(offset + token.len() <= self.utf8.len());
        offset
    }
}

/// An entry of the cache of the property keys of a text, by their raw bytes.
struct JSONPropertyKeyCacheEntry {
    raw_key: Vec<u8>,
    key: Option<NonSymbolPropertyKey>,
}

struct JSONPropertyKeyCache {
    entries: Vec<JSONPropertyKeyCacheEntry>,
}

/// AK's pair_int_hash().
fn pair_int_hash(key1: u32, key2: u32) -> u32 {
    let mut key = (u64::from(key1) << 32) | u64::from(key2);
    key ^= key >> 33;
    key = key.wrapping_mul(0xff51_afd7_ed55_8ccd);
    key ^= key >> 33;
    key = key.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    key ^= key >> 33;
    key as u32
}

impl JSONPropertyKeyCache {
    const ENTRY_COUNT: usize = 128;

    fn new() -> Self {
        Self {
            entries: (0..Self::ENTRY_COUNT)
                .map(|_| JSONPropertyKeyCacheEntry {
                    raw_key: Vec::new(),
                    key: None,
                })
                .collect(),
        }
    }

    fn entry_for(&mut self, raw_key: &[u8]) -> &mut JSONPropertyKeyCacheEntry {
        let mut ends = 0;
        if let (Some(first), Some(last)) = (raw_key.first(), raw_key.last()) {
            ends = (u32::from(*first) << 8) | u32::from(*last);
        }
        &mut self.entries[pair_int_hash(raw_key.len() as u32, ends) as usize % Self::ENTRY_COUNT]
    }
}

struct JSONParseState<'text, 'records, 'vm> {
    text: &'text JSONTextBytes<'text>,
    property_keys: JSONPropertyKeyCache,
    records: Option<&'records mut JSONParseRecords<'vm>>,
}

impl<'vm> JSONParseState<'_, '_, 'vm> {
    fn records(&mut self) -> &mut JSONParseRecords<'vm> {
        self.records
            .as_deref_mut()
            .expect("there are records when a value has one")
    }
}

fn append_code_unit_offsets(
    offsets: &mut Vec<usize>,
    byte_count: usize,
    code_unit_count: usize,
    code_unit_offset: &mut usize,
) {
    for _ in 1..byte_count {
        offsets.push(*code_unit_offset);
    }
    offsets.push(*code_unit_offset + code_unit_count);
    *code_unit_offset += code_unit_count;
}

fn append_code_unit_offsets_of_utf8(offsets: &mut Vec<usize>, utf8: &[u8], code_unit_offset: &mut usize) {
    let mut index = 0;
    while index < utf8.len() {
        let byte_count = match utf8[index] {
            0xF0.. => 4,
            0xE0.. => 3,
            0xC0.. => 2,
            _ => 1,
        };
        append_code_unit_offsets(
            offsets,
            byte_count,
            if byte_count == 4 { 2 } else { 1 },
            code_unit_offset,
        );
        index += byte_count;
    }
}

fn json_text_bytes(text: Utf16View<'_>) -> Option<JSONTextBytes<'_>> {
    let maximum_length = if text.has_ascii_storage() {
        text.length_in_code_units()
    } else {
        3 * text.length_in_code_units()
    };
    let mut utf8 = Vec::with_capacity(maximum_length + simdjson::SIMDJSON_PADDING);
    let mut offsets = Vec::new();

    match text {
        Utf16View::Ascii(bytes) => utf8.extend_from_slice(bytes),
        Utf16View::Latin1(bytes) => {
            let mut code_unit_offset = 0;
            offsets.push(0);
            for &byte in bytes {
                let mut buffer = [0; 4];
                utf8.extend_from_slice(char::from(byte).encode_utf8(&mut buffer).as_bytes());
            }
            append_code_unit_offsets_of_utf8(&mut offsets, &utf8, &mut code_unit_offset);
        }
        Utf16View::Utf16(code_units) => {
            let mut code_unit_offset = 0;
            offsets.push(0);

            let mut remaining = code_units;
            loop {
                let length_before = utf8.len();
                let valid_code_units = ak::append_utf16_as_utf8_up_to_unpaired_surrogate(&mut utf8, remaining);
                append_code_unit_offsets_of_utf8(&mut offsets, &utf8[length_before..], &mut code_unit_offset);
                if valid_code_units == remaining.len() {
                    break;
                }

                let preceding_backslashes = utf8.iter().rev().take_while(|byte| **byte == b'\\').count();
                if preceding_backslashes % 2 != 0 {
                    return None;
                }
                let length_before = utf8.len();
                utf8.extend_from_slice(format!("\\u{:04X}", remaining[valid_code_units]).as_bytes());
                append_code_unit_offsets(&mut offsets, utf8.len() - length_before, 1, &mut code_unit_offset);
                remaining = &remaining[valid_code_units + 1..];
            }
        }
    }

    let length = utf8.len();
    utf8.resize(length + simdjson::SIMDJSON_PADDING, 0);
    Some(JSONTextBytes {
        text,
        utf8,
        length,
        byte_to_code_unit_offsets: offsets,
    })
}

// The source text matched by a primitive parse node, used by JSON.parse revivers.
fn json_token_source(json_text: &JSONTextBytes<'_>, raw: &[u8]) -> Utf16String {
    let is_ascii_space = |byte: u8| matches!(byte, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r');
    let mut start = 0;
    let mut end = raw.len();
    while start < end && is_ascii_space(raw[start]) {
        start += 1;
    }
    while end > start && is_ascii_space(raw[end - 1]) {
        end -= 1;
    }

    let token_offset = json_text.offset_of(raw);
    let token_start = token_offset + start;
    let token_end = token_offset + end;
    assert!(token_end <= json_text.bytes().len());

    let code_unit_start = json_text.byte_offset_to_code_unit_offset(token_start);
    let code_unit_end = json_text.byte_offset_to_code_unit_offset(token_end);
    json_text
        .text
        .substring_view(code_unit_start, code_unit_end - code_unit_start)
        .to_utf16_string()
}

/// The simdjson values the parser handles alike: a document, or a value inside one.
trait SimdjsonValueOrDocument<'a> {
    fn get_double(&self) -> simdjson::SimdjsonResult<f64>;
    fn get_raw_json_string(&self) -> simdjson::SimdjsonResult<simdjson::RawJsonString>;
    fn get_array(&self) -> simdjson::SimdjsonResult<simdjson::Array<'_, 'a>>;
    fn get_object(&self) -> simdjson::SimdjsonResult<simdjson::Object<'_, 'a>>;
    fn is_document(&self) -> bool;
    fn at_end(&self) -> bool;
}

impl<'a> SimdjsonValueOrDocument<'a> for simdjson::ValueIterator<'_, 'a> {
    fn get_double(&self) -> simdjson::SimdjsonResult<f64> {
        simdjson::ValueIterator::get_double(self)
    }

    fn get_raw_json_string(&self) -> simdjson::SimdjsonResult<simdjson::RawJsonString> {
        simdjson::ValueIterator::get_raw_json_string(self)
    }

    fn get_array(&self) -> simdjson::SimdjsonResult<simdjson::Array<'_, 'a>> {
        simdjson::ValueIterator::get_array(self)
    }

    fn get_object(&self) -> simdjson::SimdjsonResult<simdjson::Object<'_, 'a>> {
        simdjson::ValueIterator::get_object(self)
    }

    fn is_document(&self) -> bool {
        false
    }

    fn at_end(&self) -> bool {
        unreachable!("only documents have an end")
    }
}

impl<'a> SimdjsonValueOrDocument<'a> for simdjson::Document<'a> {
    fn get_double(&self) -> simdjson::SimdjsonResult<f64> {
        simdjson::Document::get_double(self)
    }

    fn get_raw_json_string(&self) -> simdjson::SimdjsonResult<simdjson::RawJsonString> {
        simdjson::Document::get_raw_json_string(self)
    }

    fn get_array(&self) -> simdjson::SimdjsonResult<simdjson::Array<'_, 'a>> {
        simdjson::Document::get_array(self)
    }

    fn get_object(&self) -> simdjson::SimdjsonResult<simdjson::Object<'_, 'a>> {
        simdjson::Document::get_object(self)
    }

    fn is_document(&self) -> bool {
        true
    }

    fn at_end(&self) -> bool {
        simdjson::Document::at_end(self)
    }
}

fn ensure_simdjson_fully_parsed<'a, T: SimdjsonValueOrDocument<'a>>(vm: &Vm, value: &T) -> ThrowCompletionOr<()> {
    if value.is_document() && !value.at_end() {
        return json_malformed(vm);
    }
    Ok(())
}

fn parse_simdjson_number<'a, T: SimdjsonValueOrDocument<'a>>(
    vm: &Vm,
    value: &T,
    raw_sv: &[u8],
) -> ThrowCompletionOr<Value> {
    match value.get_double() {
        Ok(double_value) => {
            ensure_simdjson_fully_parsed(vm, value)?;
            return Ok(Value::from_f64(double_value));
        }
        Err(simdjson::ErrorCode::NumberError) => {}
        Err(_) => return json_malformed(vm),
    }

    let end_before_trailing_json_whitespace = raw_sv
        .iter()
        .rposition(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
        .map_or(0, |index| index + 1);
    let raw_sv = &raw_sv[..end_before_trailing_json_whitespace];

    // Validate JSON number format (parse_first_number is more lenient than spec)
    // - No leading zeros (except "0" or "0.xxx")
    // - No trailing decimal point (e.g., "1." is invalid)
    let mut i = 0;
    if i < raw_sv.len() && raw_sv[i] == b'-' {
        i += 1;
    }
    if i < raw_sv.len() && raw_sv[i] == b'0' && i + 1 < raw_sv.len() && raw_sv[i + 1].is_ascii_digit() {
        // Leading zero
        return json_malformed(vm);
    }
    while i < raw_sv.len() && raw_sv[i].is_ascii_digit() {
        i += 1;
    }
    if i < raw_sv.len() && raw_sv[i] == b'.' {
        i += 1;
        if i >= raw_sv.len() || !raw_sv[i].is_ascii_digit() {
            // Trailing decimal
            return json_malformed(vm);
        }
    }

    // Handle overflow to infinity (e.g., 1e309)
    // simdjson returns NUMBER_ERROR for numbers that overflow double
    // Use parse_first_number as fallback - it handles overflow correctly
    let raw_code_units: Vec<u16> = raw_sv.iter().map(|byte| u16::from(*byte)).collect();
    if let Some(result) = parse_first_number_f64(&raw_code_units)
        && result.characters_parsed == raw_sv.len()
    {
        return Ok(Value::from_f64(result.value));
    }

    json_malformed(vm)
}

fn parse_simdjson_string<'a, T: SimdjsonValueOrDocument<'a>>(
    vm: &Vm,
    json_text: &JSONTextBytes<'_>,
    value: &T,
) -> ThrowCompletionOr<Value> {
    // Use get_raw_json_string() to get the raw JSON string content (without quotes, with escapes),
    // then unescape ourselves to properly handle lone surrogates like \uD800 which simdjson rejects.
    let Ok(raw_string) = value.get_raw_json_string() else {
        return json_malformed(vm);
    };
    let raw = &json_text.utf8[raw_string.raw..];
    let remaining = &json_text.bytes()[raw_string.raw..];

    // Find the length by looking for the closing quote (simdjson validated the structure)
    let quote_offset = remaining
        .iter()
        .position(|byte| *byte == b'"')
        .expect("simdjson validated the structure");
    let candidate = &remaining[..quote_offset];

    let Some(backslash_offset) = candidate.iter().position(|byte| *byte == b'\\') else {
        let candidate = json_text.unescaped_text(candidate);
        return Ok(Value::from_string(PrimitiveString::create(
            vm,
            Utf16String::from_utf8(candidate),
        )));
    };

    let mut length = backslash_offset;
    while raw[length] != b'"' {
        if raw[length] == b'\\' {
            // Skip escaped character
            length += 1;
        }
        length += 1;
    }
    let Some(unescaped) = unescape_json_string(&raw[..length]) else {
        return json_malformed(vm);
    };
    Ok(Value::from_string(PrimitiveString::create(vm, unescaped)))
}

fn json_property_key(
    vm: &Vm,
    state: &mut JSONParseState<'_, '_, '_>,
    raw_key: &[u8],
) -> ThrowCompletionOr<PropertyKey> {
    let entry = state.property_keys.entry_for(raw_key);
    if let Some(key) = &entry.key
        && entry.raw_key == raw_key
    {
        return Ok(PropertyKey::from(key.clone()));
    }

    let key = if raw_key.contains(&b'\\') {
        let Some(unescaped_key) = unescape_json_string(raw_key) else {
            return json_malformed(vm);
        };
        NonSymbolPropertyKey::from(&unescaped_key)
    } else {
        NonSymbolPropertyKey::from(Utf16FlyString::from_utf8(state.text.unescaped_text(raw_key)))
    };
    let entry = state.property_keys.entry_for(raw_key);
    entry.raw_key = raw_key.to_vec();
    entry.key = Some(key.clone());
    Ok(PropertyKey::from(key))
}

fn parse_simdjson_array<'a, T: SimdjsonValueOrDocument<'a>>(
    vm: &Vm,
    state: &mut JSONParseState<'_, '_, '_>,
    value: &T,
    record: Option<usize>,
) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("JSON is parsed in a realm");

    let Ok(simdjson_array) = value.get_array() else {
        return json_malformed(vm);
    };

    let array = Array::create(vm, realm, 0, None).must();
    let mut index: u64 = 0;

    while simdjson_array.is_open() {
        let Ok(element_value) = simdjson_array.current() else {
            return json_malformed(vm);
        };
        let element_record = record.map(|_| state.records().create());
        let parsed = parse_simdjson_value(vm, state, element_value, element_record)?;
        array.define_direct_property(vm, &PropertyKey::from_number(index), parsed, DEFAULT_ATTRIBUTES);
        index += 1;
        if let (Some(record), Some(element_record)) = (record, element_record) {
            state.records().records[record].elements.push(element_record);
        }
        simdjson_array.advance();
    }

    ensure_simdjson_fully_parsed(vm, value)?;
    if let Some(record) = record {
        state.records().set_value(record, Value::from_object(array));
    }
    Ok(Value::from_object(array))
}

fn parse_simdjson_object<'a, T: SimdjsonValueOrDocument<'a>>(
    vm: &Vm,
    state: &mut JSONParseState<'_, '_, '_>,
    value: &T,
    record: Option<usize>,
) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("JSON is parsed in a realm");

    let Ok(simdjson_object) = value.get_object() else {
        return json_malformed(vm);
    };

    let object = Object::create(vm, realm, Some(realm.object_prototype()));

    while simdjson_object.is_open() {
        let Ok(field) = simdjson_object.current() else {
            return json_malformed(vm);
        };
        // Use escaped_key() to get the raw JSON key (with escapes), then unescape ourselves
        let raw_key = field.escaped_key();
        let key = json_property_key(vm, state, raw_key)?;
        let field_value = field.value();
        let entry_record = record.map(|_| state.records().create());
        let parsed = parse_simdjson_value(vm, state, field_value, entry_record)?;
        object.define_direct_property(vm, &key, parsed, DEFAULT_ATTRIBUTES);
        if let (Some(record), Some(entry_record)) = (record, entry_record) {
            state.records().records[record]
                .entries
                .insert(key.to_utf16_string(), entry_record);
        }
        simdjson_object.advance();
    }

    ensure_simdjson_fully_parsed(vm, value)?;
    if let Some(record) = record {
        state.records().set_value(record, Value::from_object(object));
    }
    Ok(Value::from_object(object))
}

fn set_primitive_record(state: &mut JSONParseState<'_, '_, '_>, record: Option<usize>, value: Value, token: &[u8]) {
    let Some(record) = record else {
        return;
    };
    let source = json_token_source(state.text, token);
    let records = state.records();
    records.set_value(record, value);
    records.records[record].source = Some(source);
}

fn parse_simdjson_value(
    vm: &Vm,
    state: &mut JSONParseState<'_, '_, '_>,
    value: simdjson::ValueIterator<'_, '_>,
    record: Option<usize>,
) -> ThrowCompletionOr<Value> {
    // NB: Deeply nested texts would otherwise run out of stack.
    if vm.did_reach_stack_space_limit() {
        return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
    }

    // NB: raw_json_token() must be captured before the value is consumed by the get_* calls below.
    match value.type_() {
        simdjson::JsonType::Null => {
            let token = value.raw_json_token();
            if value.is_null() != Ok(true) {
                return json_malformed(vm);
            }
            set_primitive_record(state, record, Value::NULL, token);
            Ok(Value::NULL)
        }
        simdjson::JsonType::Boolean => {
            let token = value.raw_json_token();
            let Ok(boolean_value) = value.get_bool() else {
                return json_malformed(vm);
            };
            set_primitive_record(state, record, Value::from_bool(boolean_value), token);
            Ok(Value::from_bool(boolean_value))
        }
        simdjson::JsonType::Number => {
            let raw = value.raw_json_token();
            let parsed = parse_simdjson_number(vm, &value, raw)?;
            set_primitive_record(state, record, parsed, raw);
            Ok(parsed)
        }
        simdjson::JsonType::String => {
            let token = value.raw_json_token();
            let parsed = parse_simdjson_string(vm, state.text, &value)?;
            set_primitive_record(state, record, parsed, token);
            Ok(parsed)
        }
        simdjson::JsonType::Array => parse_simdjson_array(vm, state, &value, record),
        simdjson::JsonType::Object => parse_simdjson_object(vm, state, &value, record),
        simdjson::JsonType::Unknown => json_malformed(vm),
    }
}

fn parse_simdjson_document(
    vm: &Vm,
    state: &mut JSONParseState<'_, '_, '_>,
    document: &simdjson::Document<'_>,
    record: Option<usize>,
) -> ThrowCompletionOr<Value> {
    let json_type = document.type_();

    // NB: raw_json_token() must be captured before the value is consumed by the get_* calls below.
    let raw_token = document.raw_json_token();

    match json_type {
        simdjson::JsonType::Null => {
            if document.is_null().is_err() {
                return json_malformed(vm);
            }
            if !document.at_end() {
                return json_malformed(vm);
            }
            set_primitive_record(state, record, Value::NULL, document.raw_json_token());
            Ok(Value::NULL)
        }
        simdjson::JsonType::Boolean => {
            let Ok(boolean_value) = document.get_bool() else {
                return json_malformed(vm);
            };
            let boolean_literal: &[u8] = if boolean_value { b"true" } else { b"false" };
            if !raw_token.starts_with(boolean_literal) {
                return json_malformed(vm);
            }
            if !document.at_end() {
                return json_malformed(vm);
            }
            set_primitive_record(state, record, Value::from_bool(boolean_value), raw_token);
            Ok(Value::from_bool(boolean_value))
        }
        simdjson::JsonType::Number => {
            if state.text.offset_of(raw_token) + raw_token.len() != state.text.bytes().len() {
                return json_malformed(vm);
            }
            let parsed = parse_simdjson_number(vm, document, raw_token)?;
            set_primitive_record(state, record, parsed, raw_token);
            Ok(parsed)
        }
        simdjson::JsonType::String => {
            let string_token = document.raw_json_token();
            let parsed = parse_simdjson_string(vm, state.text, document)?;
            set_primitive_record(state, record, parsed, string_token);
            Ok(parsed)
        }
        simdjson::JsonType::Array => parse_simdjson_array(vm, state, document, record),
        simdjson::JsonType::Object => parse_simdjson_object(vm, state, document, record),
        simdjson::JsonType::Unknown => json_malformed(vm),
    }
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
        stringify_cache.last_text_length.set(state.builder.len());
        // NB: A builder that starts with UTF-16 storage keeps it, so the storage of the text itself tells whether the
        //     text needed it.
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
        let value = holder.get(vm, key)?;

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
                let key_string = Value::from_string(PrimitiveString::create(vm, key.to_utf16_string()));
                value = call(vm, to_json, value, &[key_string])?;
            }
        }

        // 3. If state.[[ReplacerFunction]] is not undefined, then
        if let Some(replacer_function) = state.replacer_function {
            // a. Set value to ? Call(state.[[ReplacerFunction]], holder, « key, value »).
            let key_string = Value::from_string(PrimitiveString::create(vm, key.to_utf16_string()));
            let holder = holder.expect("a replacer function has a holder to see");
            value = call_function_object(vm, replacer_function, Value::from_object(holder), &[key_string, value])?;
        }

        // 4. If Type(value) is Object, then
        if value.is_object() {
            let value_object = value.as_object();

            // a. If value has an [[IsRawJSON]] internal slot, then
            if value_object.is::<RawJSONObject>() {
                // i. Return ! Get(value, "rawJSON").
                let raw_json = value_object.get(vm, &NAMES.rawJSON).must();
                state.builder.append(raw_json.as_string().utf16_string_view());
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
            if !omit_comma {
                state.builder.append_ascii(",");
            }
            state
                .builder
                .append_quoted_escaped_for_json(Utf16View::of_fly_string(key.as_string()));
            state.builder.append_ascii(":");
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

    fn serialize_json_own_properties(
        vm: &Vm,
        state: &mut StringifyState<'_>,
        object: Gc<Object>,
        first: &mut bool,
    ) -> ThrowCompletionOr<()> {
        let property_list = MarkedVec::with_capacity(vm, object.own_properties_count());
        object.for_each_own_property_with_enumerability(vm, |property_key, enumerable| {
            if enumerable {
                property_list.push(property_key.clone());
            }
            Ok(())
        })?;
        for index in 0..property_list.len() {
            Self::check_text_length(vm, state)?;
            let property = property_list.get(index).expect("the index is in bounds");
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
        let realm = vm.current_realm().expect("JSON is parsed in a realm");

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
            return parse_json_text(vm, realm, json_string);
        }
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
        Self::internalize_json_property(
            vm,
            root,
            &root_name,
            reviver.as_function(),
            &root_record,
            Some(JSONParseRecords::ROOT),
        )
    }

    // 25.5.1.1 ParseJSON ( text ), https://tc39.es/ecma262/#sec-ParseJSON
    pub fn parse_json(
        vm: &Vm,
        text: Utf16View<'_>,
        root_record: Option<&mut JSONParseRecords<'_>>,
    ) -> ThrowCompletionOr<Value> {
        // 1. If StringToCodePoints(text) is not a valid JSON text as specified in ECMA-404, throw a SyntaxError exception.
        // NB: Per ECMA-404, the BOM is not valid JSON whitespace. simdjson silently skips it, so we must reject it explicitly.
        if text.length_in_code_units() >= 1 && text.code_unit_at(0) == 0xFEFF {
            return json_malformed(vm);
        }

        // OPTIMIZATION: Without a reviver, nothing needs the parse nodes but their values, so the values are made while
        //               the text is read.
        if root_record.is_none() {
            let realm = vm.current_realm().expect("JSON is parsed in a realm");
            return parse_json_text(vm, realm, text);
        }

        let Some(text_bytes) = json_text_bytes(text) else {
            return json_malformed(vm);
        };

        let Ok(document) = simdjson::iterate(&text_bytes.utf8, text_bytes.length) else {
            return json_malformed(vm);
        };

        let record = root_record.is_some().then_some(JSONParseRecords::ROOT);
        let mut state = JSONParseState {
            text: &text_bytes,
            property_keys: JSONPropertyKeyCache::new(),
            records: root_record,
        };

        // 2. Let scriptString be the string-concatenation of "(", text, and ");".
        // 3. Let script be ParseText(scriptString, Script).
        // 4. NOTE: The early error rules defined in 13.2.5.1 have special handling for the above invocation of ParseText.
        // 5. Assert: script is a Parse Node.
        // 6. Let result be ! Evaluation of script.
        let result = parse_simdjson_document(vm, &mut state, &document, record)?;

        // 7. NOTE: The PropertyDefinitionEvaluation semantics defined in 13.2.5.5 have special handling for the above evaluation.
        // 8. Assert: result is either a String, a Number, a Boolean, an Object that is defined by either an ArrayLiteral or an ObjectLiteral, or null.

        // 9. Return result.
        Ok(result)
    }

    // 25.5.1.1 InternalizeJSONProperty ( holder, name, reviver, parseRecord ), https://tc39.es/ecma262/#sec-internalizejsonproperty
    fn internalize_json_property(
        vm: &Vm,
        holder: Gc<Object>,
        name: &PropertyKey,
        reviver: Gc<FunctionObject>,
        records: &JSONParseRecords<'_>,
        parse_record: Option<usize>,
    ) -> ThrowCompletionOr<Value> {
        // NB: A reviver can replace a value with an arbitrarily deep object graph, which would otherwise run out of
        //     stack.
        if vm.did_reach_stack_space_limit() {
            return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }

        let realm = vm.current_realm().expect("JSON is parsed in a realm");

        // 1. Let value be ? Get(holder, name).
        let value = holder.get(vm, name)?;

        // 2. Let context be OrdinaryObjectCreate(%Object.prototype%).
        let context = Object::create(vm, realm, Some(realm.object_prototype()));

        // 3. If parseRecord is a JSON Parse Record and SameValue(parseRecord.[[Value]], value) is true, then
        // NB: An empty List of records is represented as None here.
        let mut element_records: Option<&[usize]> = None;
        let mut entry_records = None;
        if let Some(parse_record) = parse_record
            && same_value(records.value(parse_record), value)
        {
            let parse_record = &records.records[parse_record];

            // a. If value is not an Object, then
            if !value.is_object() {
                // i. Let parseNode be parseRecord.[[ParseNode]].
                // ii. Assert: parseNode is neither an ArrayLiteral Parse Node nor an ObjectLiteral Parse Node.
                // iii. Let sourceText be the source text matched by parseNode.
                // iv. Perform ! CreateDataPropertyOrThrow(context, "source", CodePointsToString(sourceText)).
                // NB: We captured sourceText while parsing rather than from a retained parse node.
                let source = parse_record
                    .source
                    .clone()
                    .expect("a primitive's record has its source");
                context
                    .create_data_property_or_throw(
                        vm,
                        &NAMES.source,
                        Value::from_string(PrimitiveString::create(vm, source)),
                    )
                    .must();
            }
            // b. Let elementRecords be parseRecord.[[Elements]].
            element_records = Some(&parse_record.elements);
            // c. Let entryRecords be parseRecord.[[Entries]].
            entry_records = Some(&parse_record.entries);
        }
        // 4. Else,
        //     a. Let elementRecords be a new empty List.
        //     b. Let entryRecords be a new empty List.

        // 5. If value is an Object, then
        if value.is_object() {
            // a. Let isArray be ? IsArray(value).
            let is_array = value.is_array(vm)?;

            let value_object = value.as_object();
            let process_property = |key: &PropertyKey, child_record: Option<usize>| -> ThrowCompletionOr<()> {
                // i/ii/iii. Let newElement be ? InternalizeJSONProperty(value, propertyKey, reviver, elementRecord/entryRecord).
                let new_element =
                    Self::internalize_json_property(vm, value_object, key, reviver, records, child_record)?;
                // If newElement is undefined, perform ? value.[[Delete]](propertyKey).
                if new_element.is_undefined() {
                    value_object.internal_delete(vm, key)?;
                }
                // Else, perform ? CreateDataProperty(value, propertyKey, newElement).
                else {
                    value_object.create_data_property(vm, key, new_element, None, None)?;
                }
                Ok(())
            };

            // b. If isArray is true, then
            if is_array {
                // i. Let elementRecordsLength be the number of elements in elementRecords.
                let element_records_length = element_records.map_or(0, <[usize]>::len);
                // ii. Let length be ? LengthOfArrayLike(value).
                let length = length_of_array_like(vm, &value_object)?;
                // iii-iv. Repeat, while index < length,
                for index in 0..length {
                    // 2. If index < elementRecordsLength, let elementRecord be elementRecords[index]; else let elementRecord be empty.
                    let element_record = element_records
                        .filter(|_| index < element_records_length as u64)
                        .map(|element_records| element_records[index as usize]);
                    process_property(&PropertyKey::from_number(index), element_record)?;
                }
            }
            // c. Else,
            else {
                // i. Let keys be ? EnumerableOwnProperties(value, key).
                let keys = value_object.enumerable_own_property_names(vm, PropertyKind::Key)?;
                // ii. For each String propertyKey of keys, do
                for index in 0..keys.len() {
                    let property_key = keys.get(index).expect("the index is in bounds");
                    let key = property_key.as_string().utf16_string();
                    // 1. If there exists an element entry of entryRecords such that entry.[[Key]] is propertyKey,
                    //    let entryRecord be entry; else let entryRecord be empty.
                    let entry_record = entry_records.and_then(|entries| entries.get(&key));
                    process_property(&PropertyKey::from(&key), entry_record)?;
                }
            }
        }

        // 6. Return ? Call(reviver, holder, « name, value, context »).
        let name_string = Value::from_string(PrimitiveString::create(vm, name.to_utf16_string()));
        call_function_object(
            vm,
            reviver,
            Value::from_object(holder),
            &[name_string, value, Value::from_object(context)],
        )
    }

    // 25.5.3 JSON.rawJSON ( text ), https://tc39.es/ecma262/#sec-json.rawjson
    fn raw_json(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("JSON.rawJSON runs in a realm");

        // 1. Let jsonString be ? ToString(text).
        let json_string = vm.argument(0).to_utf16_string(vm)?;
        let json_string_view = Utf16View::of_string(&json_string);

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
        let object = RawJSONObject::create(vm, realm, None);

        // 9. Perform ! CreateDataPropertyOrThrow(obj, "rawJSON", jsonString).
        object
            .create_data_property_or_throw(
                vm,
                &NAMES.rawJSON,
                Value::from_string(PrimitiveString::create(vm, json_string)),
            )
            .must();

        // 10. Perform ! SetIntegrityLevel(obj, frozen).
        object.set_integrity_level(vm, IntegrityLevel::Frozen).must();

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
