/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The JSON text parser of JSON.parse without a reviver. It reads the code units of the text once and makes the values
//! of the parse nodes as it goes, since nothing but the result needs the parse nodes when there is no reviver to give
//! their source text to.

use core::cell::{Cell, RefCell};
use core::hash::{Hash, Hasher};

use ak::{Utf16FlyString, Utf16String};

use crate::gc::gc_ref_cell::ref_cell_for_trace;
use crate::gc::sweep::Sweep;
use crate::gc::visitor::{Trace, Visitor};
use crate::gc::weak::{GcWeak, SweptAfterCollection};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::array::Array;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::object::MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY;
use crate::runtime::primitive_string::{INLINE_STRING_CAPACITY, PrimitiveString};
use crate::runtime::property_attributes::DEFAULT_ATTRIBUTES;
use crate::runtime::property_key::{NonSymbolPropertyKey, PropertyKey};
use crate::runtime::realm::Realm;
use crate::runtime::shape::Shape;
use crate::utf16::{Utf16View, is_json_special_code_unit, json_special_code_unit_lanes};

/// The code units of a JSON text: ASCII bytes or UTF-16 code units.
trait CodeUnit: Copy + Eq + Into<u32> + 'static {
    fn make_string(units: &[Self]) -> Utf16String;
    fn make_primitive_string(vm: &Vm, units: &[Self]) -> Gc<PrimitiveString>;
    fn make_fly_string(units: &[Self]) -> Utf16FlyString;
    fn equals_utf16_view(units: &[Self], view: Utf16View<'_>) -> bool;

    /// The position of the first unit at or after `position` that is a quotation mark, a reverse solidus or a
    /// control character, or the length of `units` if there is none.
    fn skip_ordinary_string_units(units: &[Self], position: usize) -> usize;
}

/// Whether two runs of `len` bytes are equal.
///
/// OPTIMIZATION: Property keys and the text before a predicted value are short, so up to 32 bytes are compared as
///               words that overlap, which costs less than a call that compares a length it does not know.
///
/// # Safety
/// `lhs` and `rhs` must be valid for reads of `len` bytes.
#[inline(always)]
unsafe fn equal_bytes_inline(lhs: *const u8, rhs: *const u8, len: usize) -> bool {
    // SAFETY: Caller guarantees `lhs` and `rhs` are valid for `len` bytes.
    unsafe {
        match len {
            0 => true,
            1 => *lhs == *rhs,
            2..=3 => {
                lhs.cast::<u16>().read_unaligned() == rhs.cast::<u16>().read_unaligned()
                    && *lhs.add(len - 1) == *rhs.add(len - 1)
            }
            4..=7 => {
                lhs.cast::<u32>().read_unaligned() == rhs.cast::<u32>().read_unaligned()
                    && lhs.add(len - 4).cast::<u32>().read_unaligned()
                        == rhs.add(len - 4).cast::<u32>().read_unaligned()
            }
            8..=16 => {
                lhs.cast::<u64>().read_unaligned() == rhs.cast::<u64>().read_unaligned()
                    && lhs.add(len - 8).cast::<u64>().read_unaligned()
                        == rhs.add(len - 8).cast::<u64>().read_unaligned()
            }
            17..=32 => {
                let first = (lhs.cast::<u64>().read_unaligned() ^ rhs.cast::<u64>().read_unaligned())
                    | (lhs.add(8).cast::<u64>().read_unaligned() ^ rhs.add(8).cast::<u64>().read_unaligned());
                let last = (lhs.add(len - 16).cast::<u64>().read_unaligned()
                    ^ rhs.add(len - 16).cast::<u64>().read_unaligned())
                    | (lhs.add(len - 8).cast::<u64>().read_unaligned()
                        ^ rhs.add(len - 8).cast::<u64>().read_unaligned());
                (first | last) == 0
            }
            _ => ak::slice_from_raw_parts(lhs, len) == ak::slice_from_raw_parts(rhs, len),
        }
    }
}

#[inline(always)]
fn slices_equal_fast<C: CodeUnit>(lhs: &[C], rhs: &[C]) -> bool {
    if lhs.len() != rhs.len() {
        return false;
    }
    let byte_len = core::mem::size_of_val(lhs);
    // SAFETY: `CodeUnit` is only implemented for `u8` and `u16`, which have no padding bytes.
    unsafe { equal_bytes_inline(lhs.as_ptr().cast::<u8>(), rhs.as_ptr().cast::<u8>(), byte_len) }
}

impl CodeUnit for u8 {
    fn make_string(units: &[u8]) -> Utf16String {
        Utf16String::from_ascii(units)
    }

    fn make_primitive_string(vm: &Vm, units: &[u8]) -> Gc<PrimitiveString> {
        PrimitiveString::create_from_ascii(vm, units)
    }

    fn make_fly_string(units: &[u8]) -> Utf16FlyString {
        Utf16FlyString::from_utf8(core::str::from_utf8(units).expect("the text is ASCII"))
    }

    #[inline(always)]
    fn equals_utf16_view(units: &[u8], view: Utf16View<'_>) -> bool {
        match view {
            Utf16View::Ascii(bytes) | Utf16View::Latin1(bytes) => slices_equal_fast(units, bytes),
            Utf16View::Utf16(code_units) => {
                units.len() == code_units.len()
                    && units
                        .iter()
                        .zip(code_units)
                        .all(|(&byte, &unit)| u16::from(byte) == unit)
            }
        }
    }

    fn skip_ordinary_string_units(units: &[u8], mut position: usize) -> usize {
        let (chunks, remainder) = units[position..].as_chunks::<8>();
        for (index, chunk) in chunks.iter().enumerate() {
            let word = u64::from_le_bytes(*chunk);
            let special_lanes = json_special_code_unit_lanes(word, 0x0101_0101_0101_0101);
            if special_lanes != 0 {
                return position + index * 8 + (special_lanes.trailing_zeros() / 8) as usize;
            }
        }
        position += chunks.len() * 8;
        for &byte in remainder {
            if is_json_special_code_unit(u32::from(byte)) {
                break;
            }
            position += 1;
        }
        position
    }
}

impl CodeUnit for u16 {
    fn make_string(units: &[u16]) -> Utf16String {
        Utf16String::from_utf16(units)
    }

    fn make_primitive_string(vm: &Vm, units: &[u16]) -> Gc<PrimitiveString> {
        if units.len() <= INLINE_STRING_CAPACITY {
            let mut ascii = [0u8; INLINE_STRING_CAPACITY];
            let mut all_ascii = true;
            for (destination, &unit) in ascii.iter_mut().zip(units) {
                if unit >= 0x80 {
                    all_ascii = false;
                    break;
                }
                *destination = unit as u8;
            }
            if all_ascii {
                return PrimitiveString::create_from_ascii(vm, &ascii[..units.len()]);
            }
        }
        PrimitiveString::create(vm, Utf16String::from_utf16(units))
    }

    fn make_fly_string(units: &[u16]) -> Utf16FlyString {
        Utf16FlyString::from_utf16(units)
    }

    #[inline(always)]
    fn equals_utf16_view(units: &[u16], view: Utf16View<'_>) -> bool {
        match view {
            Utf16View::Utf16(code_units) => slices_equal_fast(units, code_units),
            Utf16View::Ascii(bytes) | Utf16View::Latin1(bytes) => {
                units.len() == bytes.len() && bytes.iter().zip(units).all(|(&byte, &unit)| u16::from(byte) == unit)
            }
        }
    }

    fn skip_ordinary_string_units(units: &[u16], mut position: usize) -> usize {
        let (chunks, remainder) = units[position..].as_chunks::<4>();
        for (index, chunk) in chunks.iter().enumerate() {
            let word = u64::from(chunk[0])
                | (u64::from(chunk[1]) << 16)
                | (u64::from(chunk[2]) << 32)
                | (u64::from(chunk[3]) << 48);
            let special_lanes = json_special_code_unit_lanes(word, 0x0001_0001_0001_0001);
            if special_lanes != 0 {
                return position + index * 4 + (special_lanes.trailing_zeros() / 16) as usize;
            }
        }
        position += chunks.len() * 4;
        for &unit in remainder {
            if is_json_special_code_unit(u32::from(unit)) {
                break;
            }
            position += 1;
        }
        position
    }
}

/// What JSON.parse keeps between the texts it parses: the property keys and the shapes of the objects of the texts it
/// parsed last, which later texts usually share, and the values of the arrays and objects it has not finished making.
#[derive(Default)]
pub struct JsonParseCache {
    /// The elements of the arrays and the values of the properties of the objects that are being parsed, which the
    /// VM keeps alive until their array or object is made.
    values: RefCell<Vec<Value>>,
    tables: Cell<Option<Box<JsonParseTables>>>,
    strings: StringValueCache,
}

impl JsonParseCache {
    /// Takes the string values that died in this collection out of the cache of them.
    pub(crate) fn remove_dead_strings(&self, sweep: &Sweep<'_>) {
        self.strings.remove_dead_strings(sweep);
    }
}

// SAFETY: The values being parsed are the only cells the cache keeps alive; its keys are strings, its shapes are
// weak, and each collection takes the dead ones out of its string values.
unsafe impl Trace for JsonParseCache {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Nothing writes the values while a collection traces them.
        unsafe { ref_cell_for_trace(&self.values) }.trace(visitor);
    }
}

#[derive(Default)]
struct JsonParseTables {
    keys: KeyCache,
    shapes: ShapeCache,
    /// The keys of the properties of the objects that are being parsed.
    property_keys: Vec<NonSymbolPropertyKey>,
}

/// Parses `text` as a JSON text, and returns the value of its parse node as ParseJSON does, or throws a SyntaxError
/// if it is not a valid JSON text as specified in ECMA-404.
pub fn parse_json_text(vm: &Vm, realm: Gc<Realm>, text: Utf16View<'_>) -> ThrowCompletionOr<Value> {
    let cache = vm.json_parse_cache();
    let mut tables = cache.tables.take().unwrap_or_default();
    let first_value = cache.values.borrow().len();
    let first_key = tables.property_keys.len();
    let result = match text {
        Utf16View::Ascii(bytes) => Parser::new(vm, realm, &mut tables, bytes).parse_text(),
        // NB: The byte parser makes its strings with ASCII storage, so Latin-1 is parsed as UTF-16.
        Utf16View::Latin1(_) => {
            text.with_utf16_code_units(|code_units| Parser::new(vm, realm, &mut tables, code_units).parse_text())
        }
        Utf16View::Utf16(code_units) => Parser::new(vm, realm, &mut tables, code_units).parse_text(),
    };
    // NB: A text that is not valid leaves the values and keys of what it did not finish.
    cache.values.borrow_mut().truncate(first_value);
    tables.property_keys.truncate(first_key);
    cache.tables.set(Some(tables));
    result
}

fn json_malformed<T>(vm: &Vm) -> ThrowCompletionOr<T> {
    vm.throw_completion(ErrorKind::SyntaxError, ErrorType::JsonMalformed, &[])
}

/// Whether `units` are the code units of `key`.
fn are_code_units_of<C: CodeUnit>(units: &[C], key: &PropertyKey) -> bool {
    C::equals_utf16_view(units, Utf16View::of_fly_string(key.as_string()))
}

/// For ASCII text the two words hold the entire value, padded with zeros. For UTF-16 text they
/// hold a sample of the value, so a hit must also compare the string itself.
#[derive(Clone, Copy, Default)]
struct StringValueEntry {
    units: [u64; 2],
    length: u8,
    string: Option<Gc<PrimitiveString>>,
}

// SAFETY: Entries live in the string value cache of the VM, which the VM sweeps after each collection (see
// JsonParseCache::remove_dead_strings()).
unsafe impl SweptAfterCollection for StringValueEntry {}

/// The short string values that JSON.parse made last, by their code units, in a table indexed by a hash of them, so
/// that a value that repeats in a text or between texts, such as "active" or "en", is one string. The table does not
/// keep the strings alive: each collection takes out the ones that died in it (see remove_dead_strings()).
struct StringValueCache {
    entries: Box<[Cell<StringValueEntry>; Self::ENTRY_COUNT]>,
}

impl Default for StringValueCache {
    fn default() -> Self {
        Self {
            entries: Box::new(
                [const {
                    Cell::new(StringValueEntry {
                        units: [0; 2],
                        length: 0,
                        string: None,
                    })
                }; Self::ENTRY_COUNT],
            ),
        }
    }
}

impl StringValueCache {
    const ENTRY_COUNT: usize = 512;
    /// NB: Longer values rarely repeat, and cost more to look up than they save.
    const MAX_CACHED_LENGTH: usize = 16;

    fn get_or_create<C: CodeUnit>(&self, vm: &Vm, units: &[C]) -> Gc<PrimitiveString> {
        if units.is_empty() {
            return vm.empty_string();
        }
        if units.len() == 1 {
            let unit: u32 = units[0].into();
            if unit < 0x80 {
                return vm.single_ascii_character_string(unit as u8);
            }
        }
        if size_of::<C>() == 2 && (4..=32).contains(&units.len()) {
            // Use the first and last four code units as a fingerprint. This also distinguishes values
            // that differ only by a numeric suffix, without packing each UTF-16 code unit into a byte.
            let word = |units: &[C]| {
                let unit = |i: usize| u64::from(Into::<u32>::into(units[i]));
                unit(0) | (unit(1) << 16) | (unit(2) << 32) | (unit(3) << 48)
            };
            let packed = [word(units), word(&units[units.len() - 4..])];
            let entry = self.entry(packed, units.len());
            let cached = entry.get();
            if cached.units == packed
                && let Some(string) = cached.string
                && C::equals_utf16_view(units, string.utf16_string_view())
            {
                return string;
            }

            let string = C::make_primitive_string(vm, units);
            // Zero is never the length of a cached ASCII value.
            entry.set(StringValueEntry {
                units: packed,
                length: 0,
                string: Some(string),
            });
            return string;
        }
        if units.len() > Self::MAX_CACHED_LENGTH {
            return C::make_primitive_string(vm, units);
        }

        let mut bytes = [0u8; Self::MAX_CACHED_LENGTH];
        let mut all_units = 0u32;
        for (byte, &unit) in bytes.iter_mut().zip(units) {
            let unit: u32 = unit.into();
            all_units |= unit;
            *byte = unit as u8;
        }
        if all_units >= 0x80 {
            return C::make_primitive_string(vm, units);
        }
        let packed = u128::from_le_bytes(bytes);
        let packed = [packed as u64, (packed >> 64) as u64];
        let length = units.len() as u8;

        let entry = self.entry(packed, units.len());
        let cached = entry.get();
        if cached.units == packed
            && cached.length == length
            && let Some(string) = cached.string
        {
            return string;
        }

        let string = PrimitiveString::create_from_ascii(vm, &bytes[..units.len()]);
        entry.set(StringValueEntry {
            units: packed,
            length,
            string: Some(string),
        });
        string
    }

    fn entry(&self, packed: [u64; 2], length: usize) -> &Cell<StringValueEntry> {
        let hash = (packed[0] ^ packed[1].rotate_left(29) ^ length as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        &self.entries[(hash >> 55) as usize]
    }

    fn remove_dead_strings(&self, sweep: &Sweep<'_>) {
        for entry in self.entries.iter() {
            // NB: The table forgets strings that move.
            if entry.get().string.is_some_and(|string| sweep.is_dead_or_moving(string)) {
                entry.set(StringValueEntry::default());
            }
        }
    }
}

/// Property keys by their code units, in a small table indexed by a hash of them.
struct KeyCache {
    entries: Box<[Option<NonSymbolPropertyKey>; KeyCache::ENTRY_COUNT]>,
}

impl Default for KeyCache {
    fn default() -> Self {
        Self {
            entries: Box::new([const { None }; KeyCache::ENTRY_COUNT]),
        }
    }
}

impl KeyCache {
    const ENTRY_COUNT: usize = 64;

    fn slot<C: CodeUnit>(units: &[C]) -> usize {
        let (Some(first), Some(last)) = (units.first(), units.last()) else {
            return 0;
        };
        let middle: u32 = units[units.len() / 2].into();
        let hash = (units.len() as u32)
            .wrapping_mul(0x9E37_79B9)
            .wrapping_add((*first).into())
            .wrapping_mul(0x85EB_CA6B)
            .wrapping_add(middle)
            .wrapping_mul(0xC2B2_AE35)
            .wrapping_add((*last).into());
        (hash ^ (hash >> 15)) as usize % Self::ENTRY_COUNT
    }

    fn key<C: CodeUnit>(&mut self, units: &[C]) -> NonSymbolPropertyKey {
        let entry = &mut self.entries[Self::slot(units)];
        if let Some(key) = entry
            && are_code_units_of(units, key)
        {
            return key.clone();
        }
        let key = NonSymbolPropertyKey::from(C::make_fly_string(units));
        // NB: Array indices are not kept, since they are numbers rather than strings.
        if key.is_string() {
            *entry = Some(key.clone());
        }
        key
    }
}

/// The shapes of objects by their keys, in a small table indexed by a hash of them. The shapes are weak, so that the
/// table never keeps a realm alive.
struct ShapeCache {
    entries: Box<[Option<ShapeCacheEntry>; ShapeCache::ENTRY_COUNT]>,
}

struct ShapeCacheEntry {
    keys: Box<[NonSymbolPropertyKey]>,
    shape: GcWeak<Shape>,
}

impl Default for ShapeCache {
    fn default() -> Self {
        Self {
            entries: Box::new([const { None }; ShapeCache::ENTRY_COUNT]),
        }
    }
}

impl ShapeCache {
    const ENTRY_COUNT: usize = 16;

    fn slot(keys: &[NonSymbolPropertyKey]) -> usize {
        let mut hasher = KeysHasher(keys.len() as u64);
        keys.hash(&mut hasher);
        hasher.finish() as usize % Self::ENTRY_COUNT
    }

    /// The shape of an object of `realm` with the properties `keys` in that order, as data properties with the default
    /// attributes, made by put transitions from the shape of new objects. Returns None for keys that an object
    /// cannot have in that shape: a key that repeats, an array index, or more keys than a shape takes.
    fn shape_for_keys(&mut self, vm: &Vm, realm: Gc<Realm>, keys: &[NonSymbolPropertyKey]) -> Option<Gc<Shape>> {
        if keys.len() > MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY as usize {
            return None;
        }
        let slot = Self::slot(keys);
        if let Some(entry) = &self.entries[slot]
            && let Some(shape) = entry.shape.get()
            && shape.realm() == realm
            && *entry.keys == *keys
        {
            return Some(shape);
        }

        let mut shape = realm.new_object_shape();
        for key in keys {
            if key.is_number() || shape.lookup(key).is_some() {
                return None;
            }
            shape = shape.create_put_transition(vm, key, DEFAULT_ATTRIBUTES);
        }
        self.entries[slot] = Some(ShapeCacheEntry {
            keys: keys.into(),
            shape: GcWeak::new(vm.heap(), shape),
        });
        Some(shape)
    }
}

/// Mixes the bits of property keys, which are interned, for the slot of their shape.
struct KeysHasher(u64);

impl Hasher for KeysHasher {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }
}

/// Where a property of a predicted object is in the text.
#[derive(Clone, Copy, Default)]
struct PredictedProperty {
    /// Where the key starts, after its quotation mark.
    key_start: u32,
    key_length: u16,
    /// How many code units there are from the quotation mark before the key to the value.
    prefix_length: u16,
}

/// The shape of the object that was parsed last at a nesting depth, with where its properties are in the text. The
/// next object at that depth likely has the same keys in the same order, as the elements of an array of records do.
/// Its text is then compared with the text before each value of the predicted object, and it gets the shape without
/// a lookup of its keys.
#[derive(Clone, Copy)]
struct PredictedObjectShape {
    shape: Gc<Shape>,
    property_count: u8,
    properties: [PredictedProperty; Self::MAX_PROPERTIES],
}

impl PredictedObjectShape {
    const MAX_PROPERTIES: usize = 12;
}

/// How many predictions there are. The nesting depths share them, each depth with the ones that are a multiple of
/// this many levels away.
const PREDICTED_OBJECT_SLOTS: usize = 4;

struct Parser<'a, 'vm, C: CodeUnit> {
    vm: &'vm Vm,
    realm: Gc<Realm>,
    tables: &'a mut JsonParseTables,
    values: &'vm RefCell<Vec<Value>>,
    strings: &'vm StringValueCache,
    units: &'a [C],
    position: usize,
    object_depth: usize,
    predicted_objects: [Option<PredictedObjectShape>; PREDICTED_OBJECT_SLOTS],
}

/// Where a string of the text is, with what tells how to make its value.
struct StringToken {
    start: usize,
    end: usize,
    has_escapes: bool,
}

impl<'a, 'vm, C: CodeUnit> Parser<'a, 'vm, C> {
    fn new(vm: &'vm Vm, realm: Gc<Realm>, tables: &'a mut JsonParseTables, units: &'a [C]) -> Self {
        Self {
            vm,
            realm,
            tables,
            values: &vm.json_parse_cache().values,
            strings: &vm.json_parse_cache().strings,
            units,
            position: 0,
            object_depth: 0,
            predicted_objects: [None; PREDICTED_OBJECT_SLOTS],
        }
    }

    fn peek(&self) -> Option<u32> {
        self.units.get(self.position).map(|unit| (*unit).into())
    }

    fn skip_whitespace(&mut self) {
        // NB: JSON whitespace is only tab, line feed, carriage return and space.
        while let Some(unit) = self.peek()
            && matches!(unit, 0x09 | 0x0A | 0x0D | 0x20)
        {
            self.position += 1;
        }
    }

    fn consume(&mut self, expected: u8) -> ThrowCompletionOr<()> {
        if self.peek() != Some(u32::from(expected)) {
            return json_malformed(self.vm);
        }
        self.position += 1;
        Ok(())
    }

    fn consume_literal(&mut self, literal: &[u8]) -> ThrowCompletionOr<()> {
        for byte in literal {
            self.consume(*byte)?;
        }
        Ok(())
    }

    fn parse_text(mut self) -> ThrowCompletionOr<Value> {
        self.skip_whitespace();
        let value = self.parse_value()?;
        self.skip_whitespace();
        if self.position != self.units.len() {
            return json_malformed(self.vm);
        }
        Ok(value)
    }

    fn parse_value(&mut self) -> ThrowCompletionOr<Value> {
        match self.peek() {
            Some(0x7B) => self.parse_object(),
            Some(0x5B) => self.parse_array(),
            Some(0x22) => {
                let token = self.scan_string()?;
                if !token.has_escapes {
                    return Ok(Value::from_string(
                        self.strings.get_or_create(self.vm, &self.units[token.start..token.end]),
                    ));
                }
                Ok(Value::from_string(PrimitiveString::create(
                    self.vm,
                    self.make_string(&token)?,
                )))
            }
            Some(0x74) => {
                self.consume_literal(b"true")?;
                Ok(Value::TRUE)
            }
            Some(0x66) => {
                self.consume_literal(b"false")?;
                Ok(Value::FALSE)
            }
            Some(0x6E) => {
                self.consume_literal(b"null")?;
                Ok(Value::NULL)
            }
            Some(0x2D | 0x30..=0x39) => self.parse_number(),
            _ => json_malformed(self.vm),
        }
    }

    fn parse_object(&mut self) -> ThrowCompletionOr<Value> {
        // NB: Deeply nested texts would otherwise run out of stack.
        if self.vm.did_reach_stack_space_limit() {
            return self
                .vm
                .throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }

        self.position += 1;
        let first_key = self.tables.property_keys.len();
        let first_value = self.values.borrow().len();
        self.skip_whitespace();
        if self.peek() == Some(0x7D) {
            self.position += 1;
            return Ok(Value::from_object(Object::create(
                self.vm,
                self.realm,
                Some(self.realm.object_prototype()),
            )));
        }

        let depth_slot = self.object_depth & (PREDICTED_OBJECT_SLOTS - 1);
        self.object_depth += 1;
        let result = self.parse_non_empty_object(depth_slot, first_key, first_value);
        self.object_depth -= 1;
        result
    }

    fn parse_non_empty_object(
        &mut self,
        depth_slot: usize,
        first_key: usize,
        first_value: usize,
    ) -> ThrowCompletionOr<Value> {
        let mut partial_match = None;

        // OPTIMIZATION: While the text has what the predicted object has before each of its values, only the values
        //               are parsed.
        if let Some(predicted) = &self.predicted_objects[depth_slot] {
            let shape = predicted.shape;
            let property_count = usize::from(predicted.property_count);
            let properties = predicted.properties;
            let mut matched_count = 0usize;
            let mut bailed_at_separator = false;

            for (index, property) in properties[..property_count].iter().enumerate() {
                let prefix_start = property.key_start as usize - 1;
                let prefix_len = usize::from(property.prefix_length);
                let Some(candidate) = self.units.get(self.position..self.position + prefix_len) else {
                    break;
                };
                if !slices_equal_fast(candidate, &self.units[prefix_start..prefix_start + prefix_len]) {
                    break;
                }
                self.position += prefix_len;
                self.skip_whitespace();
                let value = self.parse_value()?;
                self.values.borrow_mut().push(value);
                matched_count = index + 1;

                self.skip_whitespace();
                let next = self.peek();

                if index + 1 < property_count {
                    if next == Some(0x2C) {
                        self.position += 1;
                        self.skip_whitespace();
                    } else {
                        bailed_at_separator = true;
                        break;
                    }
                } else if next == Some(0x7D) {
                    self.position += 1;
                    let object = Object::create_with_premade_shape(self.vm, shape);
                    let mut values = self.values.borrow_mut();
                    for (offset, &value) in values[first_value..].iter().enumerate() {
                        object.initialize_direct(offset as u32, value);
                    }
                    values.truncate(first_value);
                    return Ok(Value::from_object(object));
                } else {
                    bailed_at_separator = true;
                    break;
                }
            }

            if matched_count > 0 {
                partial_match = Some((properties, matched_count, bailed_at_separator));
            }
        }

        // NB: From here on the object is parsed one key at a time, after the properties that matched the prediction,
        //     and is what the next object at this depth is predicted from.
        let mut recorded_properties = [PredictedProperty::default(); PredictedObjectShape::MAX_PROPERTIES];
        let mut recorded_count = 0usize;
        let mut can_predict = true;

        if let Some((properties, matched_count, bailed_at_separator)) = partial_match {
            recorded_properties[..matched_count].copy_from_slice(&properties[..matched_count]);
            recorded_count = matched_count;
            for property in &properties[..matched_count] {
                let start = property.key_start as usize;
                let end = start + usize::from(property.key_length);
                let key = self.tables.keys.key(&self.units[start..end]);
                self.tables.property_keys.push(key);
            }
            // NB: The prediction can end after a value, when the object has more or fewer properties than predicted.
            if bailed_at_separator {
                match self.peek() {
                    Some(0x2C) => {
                        self.position += 1;
                        self.skip_whitespace();
                    }
                    Some(0x7D) => {
                        self.position += 1;
                        let (object, shape) = self.create_object(first_key, first_value);
                        self.tables.property_keys.truncate(first_key);
                        self.values.borrow_mut().truncate(first_value);
                        self.predicted_objects[depth_slot] = shape.map(|shape| PredictedObjectShape {
                            shape,
                            property_count: recorded_count as u8,
                            properties: recorded_properties,
                        });
                        return Ok(Value::from_object(object));
                    }
                    _ => return json_malformed(self.vm),
                }
            }
        }

        loop {
            if self.peek() != Some(0x22) {
                return json_malformed(self.vm);
            }
            let opening_quote = self.position;
            let token = self.scan_string()?;
            let key = if token.has_escapes {
                can_predict = false;
                NonSymbolPropertyKey::from(&self.make_string(&token)?)
            } else {
                self.tables.keys.key(&self.units[token.start..token.end])
            };
            self.skip_whitespace();
            self.consume(b':')?;
            self.skip_whitespace();
            let after_colon_ws = self.position;

            if can_predict {
                if recorded_count < PredictedObjectShape::MAX_PROPERTIES
                    && let Ok(key_start) = u32::try_from(token.start)
                    && let Ok(key_length) = u16::try_from(token.end - token.start)
                    && let Ok(prefix_length) = u16::try_from(after_colon_ws - opening_quote)
                {
                    recorded_properties[recorded_count] = PredictedProperty {
                        key_start,
                        key_length,
                        prefix_length,
                    };
                    recorded_count += 1;
                } else {
                    can_predict = false;
                }
            }

            let value = self.parse_value()?;
            self.tables.property_keys.push(key);
            self.values.borrow_mut().push(value);
            self.skip_whitespace();
            match self.peek() {
                Some(0x2C) => {
                    self.position += 1;
                    self.skip_whitespace();
                }
                Some(0x7D) => {
                    self.position += 1;
                    break;
                }
                _ => return json_malformed(self.vm),
            }
        }

        let (object, shape) = self.create_object(first_key, first_value);
        self.tables.property_keys.truncate(first_key);
        self.values.borrow_mut().truncate(first_value);
        self.predicted_objects[depth_slot] = if can_predict {
            shape.map(|shape| PredictedObjectShape {
                shape,
                property_count: recorded_count as u8,
                properties: recorded_properties,
            })
        } else {
            None
        };
        Ok(Value::from_object(object))
    }

    /// Creates the object of the properties parsed last, whose keys and values start at `first_key` and
    /// `first_value`, returning the premade shape if one was used.
    fn create_object(&mut self, first_key: usize, first_value: usize) -> (Gc<Object>, Option<Gc<Shape>>) {
        let tables = &mut *self.tables;
        let keys = &tables.property_keys[first_key..];
        if let Some(shape) = tables.shapes.shape_for_keys(self.vm, self.realm, keys) {
            let object = Object::create_with_premade_shape(self.vm, shape);
            for (offset, value) in self.values.borrow()[first_value..].iter().enumerate() {
                object.initialize_direct(offset as u32, *value);
            }
            return (object, Some(shape));
        }

        // NB: Keys that repeat or are array indices, and too many keys, take the generic path.
        let object = Object::create(self.vm, self.realm, Some(self.realm.object_prototype()));
        for (index, key) in keys.iter().enumerate() {
            let value = self.values.borrow()[first_value + index];
            object.define_direct_property(self.vm, key, value, DEFAULT_ATTRIBUTES);
        }
        (object, None)
    }

    fn parse_array(&mut self) -> ThrowCompletionOr<Value> {
        // NB: Deeply nested texts would otherwise run out of stack.
        if self.vm.did_reach_stack_space_limit() {
            return self
                .vm
                .throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }

        self.position += 1;
        let first_value = self.values.borrow().len();
        self.skip_whitespace();
        if self.peek() == Some(0x5D) {
            self.position += 1;
            return Ok(Value::from_object(Array::create(self.vm, self.realm, 0, None).must()));
        }
        loop {
            let value = self.parse_value()?;
            self.values.borrow_mut().push(value);
            self.skip_whitespace();
            match self.peek() {
                Some(0x2C) => {
                    self.position += 1;
                    self.skip_whitespace();
                }
                Some(0x5D) => {
                    self.position += 1;
                    break;
                }
                _ => return json_malformed(self.vm),
            }
        }

        // NB: The elements become the packed indexed storage of the array in one step.
        let array = Array::create(self.vm, self.realm, 0, None).must();
        array.set_indexed_property_elements(&self.values.borrow()[first_value..]);
        self.values.borrow_mut().truncate(first_value);
        Ok(Value::from_object(array))
    }

    /// Finds the end of the string whose opening quote is at the current position, and moves past its closing quote.
    fn scan_string(&mut self) -> ThrowCompletionOr<StringToken> {
        let start = self.position + 1;
        let mut position = start;
        let mut has_escapes = false;
        loop {
            let Some(unit) = self.units.get(position).map(|unit| (*unit).into()) else {
                return json_malformed(self.vm);
            };
            match unit {
                0x22 => break,
                0x5C => {
                    has_escapes = true;
                    position += 2;
                }
                0x00..=0x1F => return json_malformed(self.vm),
                _ => position = C::skip_ordinary_string_units(self.units, position + 1),
            }
        }
        self.position = position + 1;
        Ok(StringToken {
            start,
            end: position,
            has_escapes,
        })
    }

    fn make_string(&self, token: &StringToken) -> ThrowCompletionOr<Utf16String> {
        let units = &self.units[token.start..token.end];
        if !token.has_escapes {
            return Ok(C::make_string(units));
        }

        let mut code_units: Vec<u16> = Vec::with_capacity(units.len());
        let mut index = 0;
        while index < units.len() {
            let unit: u32 = units[index].into();
            index += 1;
            if unit != 0x5C {
                code_units.push(unit as u16);
                continue;
            }
            let Some(escaped) = units.get(index).map(|unit| (*unit).into()) else {
                return json_malformed(self.vm);
            };
            index += 1;
            let code_unit = match escaped {
                0x22 => 0x22,
                0x5C => 0x5C,
                0x2F => 0x2F,
                0x62 => 0x08,
                0x66 => 0x0C,
                0x6E => 0x0A,
                0x72 => 0x0D,
                0x74 => 0x09,
                0x75 => {
                    let Some(hex_digits) = units.get(index..index + 4) else {
                        return json_malformed(self.vm);
                    };
                    index += 4;
                    let mut code_unit: u32 = 0;
                    for digit in hex_digits {
                        let Some(value) = char::from_u32((*digit).into()).and_then(|digit| digit.to_digit(16)) else {
                            return json_malformed(self.vm);
                        };
                        code_unit = (code_unit << 4) | value;
                    }
                    code_unit
                }
                _ => return json_malformed(self.vm),
            };
            code_units.push(code_unit as u16);
        }
        Ok(Utf16String::from_utf16(&code_units))
    }

    #[inline]
    fn parse_number(&mut self) -> ThrowCompletionOr<Value> {
        /// The powers of ten that a double holds exactly, up to the one that the digits below can need.
        const POWERS_OF_TEN: [f64; 16] = [
            1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
        ];
        /// NB: A number of this many decimal digits is below 2^53, so a double holds it exactly.
        const MAX_EXACT_DIGITS: usize = 15;

        let start = self.position;
        let units = self.units;
        let unit_at = |position: usize| -> Option<u32> { units.get(position).map(|unit| (*unit).into()) };
        let digit_at = |position: usize| -> Option<u64> {
            unit_at(position)
                .filter(|unit| (0x30..=0x39).contains(unit))
                .map(|unit| u64::from(unit - 0x30))
        };
        let mut position = start;

        let is_negative = unit_at(position) == Some(0x2D);
        if is_negative {
            position += 1;
        }

        // Integer part: 0, or a digit other than 0 followed by digits.
        // NB: The digits are collected as a number while they are found, which is the number they spell as long as
        //     there are few enough of them. More of them wrap, and are parsed again below.
        let integer_start = position;
        let Some(mut digits) = digit_at(position) else {
            return json_malformed(self.vm);
        };
        position += 1;
        if digits != 0 {
            while let Some(digit) = digit_at(position) {
                digits = digits.wrapping_mul(10).wrapping_add(digit);
                position += 1;
            }
        }
        let integer_digit_count = position - integer_start;

        let mut fraction_digit_count = 0;
        if unit_at(position) == Some(0x2E) {
            position += 1;
            let fraction_start = position;
            while let Some(digit) = digit_at(position) {
                digits = digits.wrapping_mul(10).wrapping_add(digit);
                position += 1;
            }
            fraction_digit_count = position - fraction_start;
            if fraction_digit_count == 0 {
                return json_malformed(self.vm);
            }
        }
        let mut has_exponent = false;
        if matches!(unit_at(position), Some(0x45 | 0x65)) {
            has_exponent = true;
            position += 1;
            if matches!(unit_at(position), Some(0x2B | 0x2D)) {
                position += 1;
            }
            if digit_at(position).is_none() {
                return json_malformed(self.vm);
            }
            while digit_at(position).is_some() {
                position += 1;
            }
        }
        self.position = position;

        if !has_exponent {
            // OPTIMIZATION: An integer of up to nine digits is exactly its value, which needs no float parsing.
            if fraction_digit_count == 0 && integer_digit_count <= 9 {
                let value = digits as i32;
                if is_negative {
                    if value == 0 {
                        return Ok(Value::from_f64(-0.0));
                    }
                    return Ok(Value::from_i32(-value));
                }
                return Ok(Value::from_i32(value));
            }

            // OPTIMIZATION: A double holds the digits and the power of ten of the fraction exactly when there are few
            //               enough digits, and then dividing the one by the other rounds once, to the number the
            //               literal means.
            if integer_digit_count + fraction_digit_count <= MAX_EXACT_DIGITS {
                let value = digits as f64 / POWERS_OF_TEN[fraction_digit_count];
                return Ok(Value::from_f64(if is_negative { -value } else { value }));
            }
        }

        // NB: The units of a number are ASCII digits and signs, so each one is a byte of its literal.
        let units = &self.units[start..self.position];
        let mut buffer = [0u8; 64];
        let mut long_literal = Vec::new();
        let literal = match buffer.get_mut(..units.len()) {
            Some(bytes) => bytes,
            None => {
                long_literal.resize(units.len(), 0);
                &mut long_literal[..]
            }
        };
        for (byte, unit) in literal.iter_mut().zip(units) {
            *byte = (*unit).into() as u8;
        }
        let value: f64 = core::str::from_utf8(literal)
            .ok()
            .and_then(|literal| literal.parse().ok())
            .expect("a JSON number is a valid float literal");
        Ok(Value::from_f64(value))
    }
}
