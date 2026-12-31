/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The JSON text parser of JSON.parse. It reads the code units of the text once and makes the values
//! of the parse nodes as it goes. Only a reviver needs the source ranges and the original values.

use core::cell::{Cell, RefCell};
use core::hash::{Hash, Hasher};

use ak::{Utf16FlyString, Utf16String};
use smallvec::SmallVec;

use crate::gc::gc_ref_cell::ref_cell_for_trace;
use crate::gc::sweep::Sweep;
use crate::gc::visitor::{Trace, Visitor};
use crate::gc::weak::{GcWeak, SweptAfterCollection};
use crate::interpreter::vm::Vm;
use crate::json_number;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::shape::MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY;
use crate::layout::value::Value;
use crate::runtime::array::Array;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::json_object::JSONParseRecords;
use crate::runtime::primitive_string::{InlineString, PrimitiveString};
use crate::runtime::property_attributes::DEFAULT_ATTRIBUTES;
use crate::runtime::property_key::{NonSymbolPropertyKey, PropertyKey, StringMayBeNumber};
use crate::runtime::realm::Realm;
use crate::runtime::shape::Shape;
use crate::utf16::{
    Utf16View, is_json_special_code_unit, latin1_json_special_code_unit_position, utf16_json_special_code_unit_position,
};

/// An unescaped value in an ASCII text needs no second scan to decide how to store it.
#[derive(Clone, Copy)]
enum StringContents {
    Ascii,
    Unknown,
}

/// The code units of a JSON text: Latin-1 bytes or UTF-16 code units.
trait CodeUnit: Copy + Eq + Hash + From<u8> + Into<u32> + TryFrom<u16> + 'static {
    fn view(units: &[Self]) -> Utf16View<'_>;

    /// The value and length of a run of digits in the next eight units, if supported.
    fn digit_chunk(_units: &[Self]) -> Option<(u64, usize)> {
        None
    }

    /// Convert a validated decimal literal when its digits or exponent need the full float parser.
    fn parse_float_literal(units: &[Self]) -> f64;

    /// The first `length` code units of `source` are the unescaped string.
    fn unescaped_string(parser: &Parser<'_, '_, Self>, source: &[Self], length: usize) -> Gc<PrimitiveString> {
        parser
            .strings
            .get_or_create(parser.vm, &source[..length], parser.contents)
    }

    fn make_primitive_string(vm: &Vm, units: &[Self], contents: StringContents) -> Gc<PrimitiveString>;
    /// Try packing the first length units of source directly into a fly string.
    /// The caller can supply the rest of the text for a full-width load.
    fn try_make_short_fly_string(source: &[Self], length: usize) -> Option<Utf16FlyString>;
    fn make_fly_string(units: &[Self]) -> Utf16FlyString;
    fn equals_utf16_view(units: &[Self], view: Utf16View<'_>) -> bool;

    /// Read the ends of a string value in whole words, including any numeric suffix.
    fn fingerprint(units: &[Self]) -> [u64; 2];

    /// The position of the first unit at or after `position` that is a quotation mark, a reverse solidus or a
    /// control character, or the length of `units` if there is none.
    fn skip_ordinary_string_units(units: &[Self], position: usize) -> usize;
}

/// OPTIMIZATION: Property names and the text before a predicted value are short. Compare them
///               with fixed-size loads from both ends, overlapping if necessary.
#[inline(always)]
fn slices_equal_fast<C: CodeUnit>(lhs: &[C], rhs: &[C]) -> bool {
    #[inline(always)]
    fn equal_ends<const N: usize, C: CodeUnit>(lhs: &[C], rhs: &[C]) -> bool {
        (lhs.first_chunk::<N>() == rhs.first_chunk::<N>()) & (lhs.last_chunk::<N>() == rhs.last_chunk::<N>())
    }

    if lhs.len() != rhs.len() {
        return false;
    }
    match lhs.len() {
        0 => true,
        1 => lhs[0] == rhs[0],
        2..=3 => equal_ends::<2, _>(lhs, rhs),
        4..=7 => equal_ends::<4, _>(lhs, rhs),
        8..=16 => equal_ends::<8, _>(lhs, rhs),
        17..=32 if size_of::<C>() == 1 => equal_ends::<16, _>(lhs, rhs),
        _ => lhs == rhs,
    }
}

impl CodeUnit for u8 {
    fn view(units: &[Self]) -> Utf16View<'_> {
        Utf16View::Latin1(units)
    }

    #[inline(always)]
    fn digit_chunk(units: &[u8]) -> Option<(u64, usize)> {
        json_number::digit_chunk(units)
    }

    fn parse_float_literal(units: &[u8]) -> f64 {
        core::str::from_utf8(units)
            .expect("a JSON number is ASCII")
            .parse()
            .expect("a JSON number is a valid float literal")
    }

    #[inline(always)]
    fn unescaped_string(parser: &Parser<'_, '_, Self>, source: &[u8], length: usize) -> Gc<PrimitiveString> {
        // OPTIMIZATION: The VM already caches strings that fit in a word. Read that word
        //               from the input and mask out the bytes after the string.
        if (2..size_of::<usize>()).contains(&length)
            && let Some(word) = source.first_chunk::<{ size_of::<usize>() }>()
            && let Some(string) = PrimitiveString::try_create_from_short_ascii(parser.vm, word, length)
        {
            return string;
        }
        parser
            .strings
            .get_or_create(parser.vm, &source[..length], parser.contents)
    }

    fn make_primitive_string(vm: &Vm, units: &[u8], contents: StringContents) -> Gc<PrimitiveString> {
        if units.len() <= InlineString::MAX_BYTE_LENGTH {
            if matches!(contents, StringContents::Ascii) || units.is_ascii() {
                if units.len() < size_of::<usize>() {
                    return PrimitiveString::create_from_ascii(vm, units);
                }
                return InlineString::create(vm, Utf16View::Ascii(units));
            }
            return InlineString::create(vm, Utf16View::Latin1(units));
        }
        PrimitiveString::create(vm, Utf16String::from_latin1(units))
    }

    #[inline(always)]
    fn try_make_short_fly_string(source: &[u8], length: usize) -> Option<Utf16FlyString> {
        Utf16FlyString::try_from_short_ascii_prefix(source, length)
    }

    fn make_fly_string(units: &[u8]) -> Utf16FlyString {
        if units.is_ascii() {
            Utf16View::Ascii(units).to_utf16_fly_string()
        } else {
            Utf16View::Latin1(units).to_utf16_fly_string()
        }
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

    fn fingerprint(units: &[u8]) -> [u64; 2] {
        if let (Some(first), Some(last)) = (units.first_chunk(), units.last_chunk()) {
            return [u64::from_ne_bytes(*first), u64::from_ne_bytes(*last)];
        }
        if let (Some(first), Some(last)) = (units.first_chunk(), units.last_chunk()) {
            return [
                u64::from(u32::from_ne_bytes(*first)),
                u64::from(u32::from_ne_bytes(*last)),
            ];
        }
        short_fingerprint(units)
    }

    #[inline(always)]
    fn skip_ordinary_string_units(units: &[u8], position: usize) -> usize {
        position + latin1_json_special_code_unit_position(&units[position..])
    }
}

impl CodeUnit for u16 {
    fn view(units: &[Self]) -> Utf16View<'_> {
        Utf16View::Utf16(units)
    }

    fn parse_float_literal(units: &[u16]) -> f64 {
        let bytes: SmallVec<[u8; 64]> = units.iter().map(|&unit| unit as u8).collect();
        u8::parse_float_literal(&bytes)
    }

    fn make_primitive_string(vm: &Vm, units: &[u16], _contents: StringContents) -> Gc<PrimitiveString> {
        const CAPACITY: usize = InlineString::MAX_BYTE_LENGTH / size_of::<u16>();
        if units.len() <= CAPACITY {
            let largest = units.iter().copied().max().unwrap_or_default();
            if largest > 0xff {
                return InlineString::create(vm, Utf16View::Utf16(units));
            }
            let mut bytes = [0u8; CAPACITY];
            let bytes = &mut bytes[..units.len()];
            for (byte, &unit) in bytes.iter_mut().zip(units) {
                *byte = unit as u8;
            }
            if largest > 0x7f {
                return InlineString::create(vm, Utf16View::Latin1(bytes));
            }
            return u8::make_primitive_string(vm, bytes, StringContents::Ascii);
        }
        PrimitiveString::create(vm, Utf16String::from_utf16(units))
    }

    #[inline(always)]
    fn try_make_short_fly_string(source: &[u16], length: usize) -> Option<Utf16FlyString> {
        // OPTIMIZATION: Saturate wide characters to a non-ASCII byte. The
        //               prefix mask will discard any lanes past the name.
        let &word = source.first_chunk::<8>()?;
        let clamped = wide::u16x8::from_array(word).min(wide::u16x8::splat(255));
        let lanes = bytemuck::cast(clamped);
        let bytes: [u8; 16] = bytemuck::cast(wide::u8x16::narrow_i16x8(lanes, lanes));
        Utf16FlyString::try_from_short_ascii_prefix(&bytes, length)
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

    fn fingerprint(units: &[u16]) -> [u64; 2] {
        let word = |&[a, b, c, d]: &[u16; 4]| {
            u64::from(a) | (u64::from(b) << 16) | (u64::from(c) << 32) | (u64::from(d) << 48)
        };
        if let (Some(first), Some(last)) = (units.first_chunk(), units.last_chunk()) {
            return [word(first), word(last)];
        }
        short_fingerprint(units)
    }

    fn skip_ordinary_string_units(units: &[u16], position: usize) -> usize {
        utf16_json_special_code_unit_position::<false>(&units[position..])
            .map_or(units.len(), |offset| position + offset)
    }
}

/// Pack up to three code units in a single word.
fn short_fingerprint<C: CodeUnit>(units: &[C]) -> [u64; 2] {
    debug_assert!(units.len() < 4);
    let mut word = 0;
    for &unit in units {
        word = (word << 16) | u64::from(Into::<u32>::into(unit));
    }
    [word, 0]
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
    /// Give back the buffers that can be as large as the largest array or object parsed by this VM.
    pub(crate) fn release_idle_memory(&self) {
        // NB: A parser takes its tables out of the cache until it finishes. Its values stay in the cache so the
        //     collector can trace them, and the parser may have borrowed them when the collection started.
        self.tables.set(None);
        if let Ok(mut values) = self.values.try_borrow_mut()
            && values.is_empty()
        {
            *values = Vec::new();
        }
    }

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
    /// Reuse only the storage between parses. Predictions describe the current text.
    predictions: [ObjectPrediction; PREDICTED_OBJECT_SLOTS],
}

/// A reviver's source string is often a short number whose digits do not recur.
pub(super) fn create_json_string(vm: &Vm, text: Utf16View<'_>) -> Gc<PrimitiveString> {
    match text {
        Utf16View::Ascii(bytes) if (2..size_of::<usize>()).contains(&bytes.len()) => InlineString::create(vm, text),
        Utf16View::Ascii(bytes) => u8::make_primitive_string(vm, bytes, StringContents::Ascii),
        Utf16View::Latin1(bytes) => u8::make_primitive_string(vm, bytes, StringContents::Unknown),
        Utf16View::Utf16(units) => u16::make_primitive_string(vm, units, StringContents::Unknown),
    }
}

/// Parses `text` as a JSON text, and returns the value of its parse node as ParseJSON does, or throws a SyntaxError
/// if it is not a valid JSON text as specified in ECMA-404.
pub(super) fn parse_json_text<'vm>(
    vm: &'vm Vm,
    realm: Gc<Realm>,
    text: Utf16View<'_>,
    records: Option<&mut JSONParseRecords<'vm>>,
) -> ThrowCompletionOr<Value> {
    // OPTIMIZATION: Specialize the recursive descent so ordinary parses pay nothing
    //               for collecting the source ranges and original values.
    match records {
        Some(records) => parse_text::<true>(vm, realm, text, Some(records)),
        None => parse_text::<false>(vm, realm, text, None),
    }
}

fn parse_text<'vm, const CAPTURE: bool>(
    vm: &'vm Vm,
    realm: Gc<Realm>,
    text: Utf16View<'_>,
    records: Option<&mut JSONParseRecords<'vm>>,
) -> ThrowCompletionOr<Value> {
    let cache = vm.json_parse_cache();
    let mut tables = cache.tables.take().unwrap_or_default();
    let first_value = cache.values.borrow().len();
    let first_key = tables.property_keys.len();
    let result = match text {
        Utf16View::Ascii(bytes) => {
            Parser::new(vm, realm, &mut tables, bytes, StringContents::Ascii, records).parse_text::<CAPTURE>()
        }
        Utf16View::Latin1(bytes) => {
            Parser::new(vm, realm, &mut tables, bytes, StringContents::Unknown, records).parse_text::<CAPTURE>()
        }
        Utf16View::Utf16(code_units) => {
            Parser::new(vm, realm, &mut tables, code_units, StringContents::Unknown, records).parse_text::<CAPTURE>()
        }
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

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum CachedStringLength {
    #[default]
    Empty,
    Latin1(u8),
    Utf16(u8),
}

/// The two words hold up to 16 bytes of text verbatim or samples of a longer value.
/// The length distinguishes Latin-1 and UTF-16 inputs with the same fingerprint.
#[derive(Clone, Copy, Default)]
struct StringValueEntry {
    units: [u64; 2],
    length: CachedStringLength,
    string: Option<Gc<PrimitiveString>>,
}

// SAFETY: Entries live in the string value cache of the VM, which the VM sweeps after each collection (see
// JsonParseCache::remove_dead_strings()).
unsafe impl SweptAfterCollection for StringValueEntry {}

/// The short string values that JSON.parse made last, by their code units, in a table indexed by a hash of them, so
/// that a value that repeats in a text or between texts, such as "active" or "en", is one string. The table does not
/// keep the strings alive: each collection takes out the ones that died in it (see remove_dead_strings()).
///
/// OPTIMIZATION: Each hash has a set of two entries, the one that was made last first. With one entry, two values with
///               the same hash that both repeat would replace each other every time.
struct StringValueCache {
    sets: Box<[[Cell<StringValueEntry>; 2]; Self::SET_COUNT]>,
}

impl Default for StringValueCache {
    fn default() -> Self {
        Self {
            sets: Box::new(
                [const {
                    [const {
                        Cell::new(StringValueEntry {
                            units: [0; 2],
                            length: CachedStringLength::Empty,
                            string: None,
                        })
                    }; 2]
                }; Self::SET_COUNT],
            ),
        }
    }
}

impl StringValueCache {
    const SET_COUNT: usize = 256;

    fn get_or_create<C: CodeUnit>(&self, vm: &Vm, units: &[C], contents: StringContents) -> Gc<PrimitiveString> {
        if units.is_empty() {
            return vm.empty_string();
        }
        if units.len() == 1 {
            let unit: u32 = units[0].into();
            if let Ok(byte) = u8::try_from(unit) {
                return vm.single_latin1_character_string(byte);
            }
        }
        // The cache stores the length in one byte. Compare the full value on a fingerprint hit.
        if units.len() > u8::MAX as usize {
            return C::make_primitive_string(vm, units, contents);
        }

        let mut packed = C::fingerprint(units);
        if core::mem::size_of_val(units) > 16 {
            // NB: URLs and paths often share both ends, so mix in the middle as well.
            let middle = units.len() / 2 - 4 / size_of::<C>();
            packed[0] ^= C::fingerprint(&units[middle..])[0].rotate_left(17);
        }
        let length = if size_of::<C>() == 1 {
            CachedStringLength::Latin1(units.len() as u8)
        } else {
            CachedStringLength::Utf16(units.len() as u8)
        };
        let set = self.set(packed, units.len());
        for entry in set {
            let cached = entry.get();
            if cached.units == packed
                && cached.length == length
                && let Some(string) = cached.string
                // The fingerprint covers the whole value up to 16 bytes.
                && (core::mem::size_of_val(units) <= 16 || C::equals_utf16_view(units, string.utf16_string_view()))
            {
                return string;
            }
        }

        let string = C::make_primitive_string(vm, units, contents);
        let [newest, older] = set;
        older.set(newest.get());
        newest.set(StringValueEntry {
            units: packed,
            length,
            string: Some(string),
        });
        string
    }

    fn set(&self, packed: [u64; 2], length: usize) -> &[Cell<StringValueEntry>; 2] {
        let hash = (packed[0] ^ packed[1].rotate_left(29) ^ length as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        &self.sets[(hash >> 56) as usize]
    }

    fn remove_dead_strings(&self, sweep: &Sweep<'_>) {
        for entry in self.sets.as_flattened() {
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

    /// The name starts at the beginning of source and spans length code units.
    fn decoded_key<C: CodeUnit>(&mut self, units: &[C]) -> NonSymbolPropertyKey {
        match C::view(units).as_array_index() {
            Some(index) => NonSymbolPropertyKey::from(index),
            None => self.named_key(units, units.len()),
        }
    }

    /// The caller has already checked whether the decoded key is an array index.
    #[inline(always)]
    fn named_key<C: CodeUnit>(&mut self, source: &[C], length: usize) -> NonSymbolPropertyKey {
        // OPTIMIZATION: A short ASCII name is already its own interned key.
        if length < size_of::<usize>()
            && let Some(name) = C::try_make_short_fly_string(source, length)
        {
            return Self::make_named_key(name);
        }
        self.cached_key(&source[..length])
    }

    fn make_named_key(name: Utf16FlyString) -> NonSymbolPropertyKey {
        NonSymbolPropertyKey::new(PropertyKey::from_fly_string(name, StringMayBeNumber::No))
            .expect("a string property key cannot be a symbol")
    }

    fn cached_key<C: CodeUnit>(&mut self, units: &[C]) -> NonSymbolPropertyKey {
        let entry = &mut self.entries[Self::slot(units)];
        if let Some(key) = entry
            && are_code_units_of(units, key)
        {
            return key.clone();
        }
        let key = Self::make_named_key(C::make_fly_string(units));
        *entry = Some(key.clone());
        key
    }
}

/// The spelling of the keys and where each value goes if they match. Distinct named keys
/// allow copying values straight into the object's slots, leaving the destinations empty.
#[derive(Default)]
struct ObjectPrediction {
    prefixes: Vec<PropertyPrefix>,
    destinations: Vec<PropertyDestination>,
}

#[derive(Clone, Copy)]
enum PropertyDestination {
    Named(u32),
    Indexed(u32),
}

impl ObjectPrediction {
    fn key(&self, shape: Gc<Shape>, index: usize) -> NonSymbolPropertyKey {
        let offset = match self.destinations.get(index) {
            None => index as u32,
            Some(&destination) => match destination {
                PropertyDestination::Named(offset) => offset,
                PropertyDestination::Indexed(index) => return NonSymbolPropertyKey::from(index),
            },
        };
        let (key, _) = shape.property_at_enum_index(offset);
        NonSymbolPropertyKey::new(key).expect("a JSON key is never a symbol")
    }

    #[inline(always)]
    fn create_object(&self, vm: &Vm, shape: Gc<Shape>, values: &[Value]) -> Gc<Object> {
        if self.destinations.is_empty() {
            let object = Object::create_with_premade_shape(vm, shape);
            object.initialize_direct_values(values);
            return object;
        }
        self.create_object_with_destinations(vm, shape, values)
    }

    #[inline(never)]
    fn create_object_with_destinations(&self, vm: &Vm, shape: Gc<Shape>, values: &[Value]) -> Gc<Object> {
        let destinations = &self.destinations;
        let object = if destinations
            .iter()
            .any(|destination| matches!(destination, PropertyDestination::Indexed(_)))
        {
            Object::create_with_premade_shape_for_indexed_elements(vm, shape)
        } else {
            Object::create_with_premade_shape(vm, shape)
        };
        // OPTIMIZATION: JSON.stringify emits array indices in ascending order, before named keys.
        //               Initialize a consecutive run starting at zero in one copy.
        let mut indexed_count = 0;
        while let Some(&PropertyDestination::Indexed(index)) = destinations.get(indexed_count)
            && index as usize == indexed_count
        {
            indexed_count += 1;
        }
        if indexed_count != 0 {
            object.set_packed_indexed_property_elements(&values[..indexed_count]);
        }
        for (&destination, &value) in destinations[indexed_count..].iter().zip(&values[indexed_count..]) {
            match destination {
                PropertyDestination::Named(offset) => object.initialize_direct(offset, value),
                PropertyDestination::Indexed(index) => object.indexed_put(index, value, DEFAULT_ATTRIBUTES),
            }
        }
        object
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

    /// The shape and value destinations for the keys of a JSON object in source order.
    fn shape_for_keys(
        &mut self,
        vm: &Vm,
        realm: Gc<Realm>,
        keys: &[NonSymbolPropertyKey],
        destinations: &mut Vec<PropertyDestination>,
    ) -> Gc<Shape> {
        destinations.clear();
        debug_assert!(keys.len() <= MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY as usize);
        let slot = Self::slot(keys);
        if let Some(entry) = &self.entries[slot]
            && let Some(shape) = entry.shape.get()
            && shape.realm() == realm
            && *entry.keys == *keys
        {
            return shape;
        }

        let mut shape = realm.new_object_shape();
        for (index, key) in keys.iter().enumerate() {
            let destination = if key.is_number() {
                PropertyDestination::Indexed(key.as_number())
            } else if let Some(metadata) = shape.lookup(key) {
                PropertyDestination::Named(metadata.offset)
            } else {
                let offset = shape.property_count();
                shape = shape.create_put_transition(vm, key, DEFAULT_ATTRIBUTES);
                if destinations.is_empty() {
                    continue;
                }
                PropertyDestination::Named(offset)
            };

            // The first repeated name or array index ends the one-to-one mapping between
            // source positions and named slots. Record the earlier destinations only now.
            if destinations.is_empty() {
                destinations.reserve(keys.len());
                destinations.extend((0..index as u32).map(PropertyDestination::Named));
            }
            destinations.push(destination);
        }
        if !destinations.is_empty() {
            return shape;
        }
        self.entries[slot] = Some(ShapeCacheEntry {
            keys: keys.into(),
            shape: GcWeak::new(vm.heap(), shape),
        });
        shape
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

/// The text leading up to a value in a predicted object. The first prefix starts
/// at the key's opening quote. Later prefixes include the preceding comma.
struct PropertyPrefix {
    start: u32,
    end: u32,
}

/// Keep several predictions at a nesting depth so that different kinds of records can alternate.
pub(super) const PREDICTED_OBJECT_SLOTS: usize = u16::BITS as usize;

struct Parser<'a, 'vm, C: CodeUnit> {
    vm: &'vm Vm,
    realm: Gc<Realm>,
    tables: &'a mut JsonParseTables,
    records: Option<&'a mut JSONParseRecords<'vm>>,
    values: &'vm RefCell<Vec<Value>>,
    strings: &'vm StringValueCache,
    units: &'a [C],
    contents: StringContents,
    position: usize,
    decoded: DecodedString<C>,
    depth: usize,
    active_predictions: u16,
    // NB: The shapes stay on the stack where the collector can see them.
    predicted_shapes: [Option<Gc<Shape>>; PREDICTED_OBJECT_SLOTS],
}

/// A JSON string is either a slice of the input or the decoded contents of the parser's scratch buffer.
enum StringToken<'a, C> {
    Unescaped(&'a [C]),
    Escaped,
}

/// Copy ordinary runs in the input width. Only a Unicode escape in a
/// Latin-1 text can require wider storage, even for an unpaired surrogate.
enum DecodedString<C> {
    InputWidth(Vec<C>),
    Widened(Vec<u16>),
}

impl<C: CodeUnit> DecodedString<C> {
    fn clear_and_reserve(&mut self, capacity: usize) {
        match self {
            Self::InputWidth(units) => {
                units.clear();
                units.reserve(capacity);
            }
            Self::Widened(units) => {
                units.clear();
                units.reserve(capacity);
            }
        }
    }

    fn append(&mut self, units: &[C]) {
        match self {
            Self::InputWidth(output) => output.extend_from_slice(units),
            Self::Widened(output) => C::view(units).as_ak_view().append_to(output),
        }
    }

    fn push(&mut self, code_unit: u16) {
        match self {
            Self::InputWidth(output) => {
                if let Ok(unit) = C::try_from(code_unit) {
                    output.push(unit);
                } else {
                    let mut wide = Vec::with_capacity(output.capacity());
                    C::view(output).as_ak_view().append_to(&mut wide);
                    wide.push(code_unit);
                    *self = Self::Widened(wide);
                }
            }
            Self::Widened(output) => output.push(code_unit),
        }
    }
}

impl<'a, 'vm, C: CodeUnit> Parser<'a, 'vm, C> {
    fn new(
        vm: &'vm Vm,
        realm: Gc<Realm>,
        tables: &'a mut JsonParseTables,
        units: &'a [C],
        contents: StringContents,
        records: Option<&'a mut JSONParseRecords<'vm>>,
    ) -> Self {
        Self {
            vm,
            realm,
            tables,
            records,
            values: &vm.json_parse_cache().values,
            strings: &vm.json_parse_cache().strings,
            units,
            contents,
            position: 0,
            decoded: DecodedString::InputWidth(Vec::new()),
            depth: 0,
            active_predictions: 0,
            predicted_shapes: [None; PREDICTED_OBJECT_SLOTS],
        }
    }

    fn peek(&self) -> Option<u32> {
        self.units.get(self.position).map(|unit| (*unit).into())
    }

    #[inline(always)]
    fn peek_after_whitespace(&mut self) -> Option<u32> {
        loop {
            let unit = self.peek()?;
            // NB: JSON whitespace is only tab, line feed, carriage return and space.
            if !matches!(unit, 0x09 | 0x0A | 0x0D | 0x20) {
                return Some(unit);
            }
            self.position += 1;
        }
    }

    fn consume_literal<const N: usize>(&mut self, literal: &[u8; N]) -> ThrowCompletionOr<()> {
        if !self.units[self.position..].starts_with(&literal.map(C::from)) {
            return json_malformed(self.vm);
        }
        self.position += N;
        Ok(())
    }

    fn parse_text<const CAPTURE: bool>(mut self) -> ThrowCompletionOr<Value> {
        let value = self.parse_value::<CAPTURE>(0)?;
        if self.peek_after_whitespace().is_some() {
            return json_malformed(self.vm);
        }
        Ok(value)
    }

    /// OPTIMIZATION: Most values are strings, numbers and literals. This is inlined where objects and arrays read their
    ///               values, so that only the objects and arrays in them need a call and a stack frame.
    #[inline(always)]
    fn parse_value<const CAPTURE: bool>(&mut self, property_index: usize) -> ThrowCompletionOr<Value> {
        let first = self.peek_after_whitespace();
        let start = self.position;
        let record = if CAPTURE && matches!(first, Some(0x7B | 0x5B)) {
            self.records
                .as_deref_mut()
                .expect("capture is enabled")
                .start_container()
        } else {
            0
        };
        let value = match first {
            Some(0x7B) => self.parse_object::<CAPTURE>(property_index, record),
            Some(0x5B) => self.parse_array::<CAPTURE>(),
            Some(0x22) => {
                let source = &self.units[self.position + 1..];
                let string = match self.scan_string()? {
                    StringToken::Unescaped(units) => C::unescaped_string(self, source, units.len()),
                    StringToken::Escaped => match &self.decoded {
                        DecodedString::InputWidth(units) => {
                            self.strings.get_or_create(self.vm, units, StringContents::Unknown)
                        }
                        DecodedString::Widened(units) => {
                            self.strings.get_or_create(self.vm, units, StringContents::Unknown)
                        }
                    },
                };
                Ok(Value::from_string(string))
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
            Some(first @ (0x2D | 0x30..=0x39)) => self.parse_number(first),
            _ => json_malformed(self.vm),
        }?;
        if CAPTURE {
            self.records
                .as_deref_mut()
                .expect("capture is enabled")
                .finish(record, value, start..self.position);
        }
        Ok(value)
    }

    #[inline(never)]
    fn parse_object<const CAPTURE: bool>(&mut self, property_index: usize, record: usize) -> ThrowCompletionOr<Value> {
        // NB: Deeply nested texts would otherwise run out of stack.
        if self.vm.did_reach_stack_space_limit() {
            return self
                .vm
                .throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }

        self.position += 1;
        let first_key = self.tables.property_keys.len();
        let first_value = self.values.borrow().len();
        if self.peek_after_whitespace() == Some(0x7D) {
            self.position += 1;
            return Ok(Value::from_object(Object::create(
                self.vm,
                self.realm,
                Some(self.realm.object_prototype()),
            )));
        }

        // Separate parents and children by using alternating slots at successive depths.
        // Siblings often differ in the first name or their position in the containing object.
        // A collision only loses a prediction. All keys are compared in full below.
        let prefix = self.units[self.position..]
            .first_chunk::<4>()
            .map_or(0, |&[_, a, b, c]| a.into() ^ (b.into() << 8) ^ (c.into() << 16));
        let hash = prefix.wrapping_mul(0x9E37_79B9) >> (u32::BITS - (PREDICTED_OBJECT_SLOTS / 2).ilog2());
        let slot = ((hash as usize ^ property_index) * 2 + self.depth) % PREDICTED_OBJECT_SLOTS;
        // OPTIMIZATION: Leave an outer object's prediction in place during nested parses. On a
        //               collision, use a free slot if there is one. When all slots are in use, a
        //               nested object can still match a prediction but must not overwrite it.
        let previous = self.active_predictions;
        let slot = if previous & (1 << slot) != 0 && previous != u16::MAX {
            (!previous).ilog2() as usize
        } else {
            slot
        };
        self.active_predictions |= 1 << slot;
        self.depth += 1;
        let result = self.parse_non_empty_object::<CAPTURE>(record, slot, first_key, first_value, previous != u16::MAX);
        self.depth -= 1;
        self.active_predictions = previous;
        result
    }

    fn parse_non_empty_object<const CAPTURE: bool>(
        &mut self,
        record: usize,
        slot: usize,
        first_key: usize,
        first_value: usize,
        learn: bool,
    ) -> ThrowCompletionOr<Value> {
        // OPTIMIZATION: As long as each property prefix matches the previous object's text,
        //               only the values need parsing.
        let mut matched_count = 0;
        if let Some(shape) = self.predicted_shapes[slot] {
            while let Some(property) = self.tables.predictions[slot].prefixes.get(matched_count) {
                let prefix = &self.units[property.start as usize..property.end as usize];
                let Some(candidate) = self.units[self.position..].get(..prefix.len()) else {
                    break;
                };
                if !slices_equal_fast(candidate, prefix) {
                    break;
                }
                self.position += prefix.len();
                let value = self.parse_value::<CAPTURE>(matched_count)?;
                self.values.borrow_mut().push(value);
                matched_count += 1;
            }

            // The prefix of each property after the first includes its comma. Only the closing
            // brace needs a separate check when the whole prediction matched.
            if matched_count == self.tables.predictions[slot].prefixes.len()
                && self.peek_after_whitespace() == Some(0x7D)
            {
                self.position += 1;
                if CAPTURE {
                    self.records
                        .as_deref_mut()
                        .expect("capture is enabled")
                        .use_predicted_keys(record, slot);
                }
                let object =
                    self.tables.predictions[slot].create_object(self.vm, shape, &self.values.borrow()[first_value..]);
                self.values.borrow_mut().truncate(first_value);
                return Ok(Value::from_object(object));
            }

            // Recover only the keys whose prefixes matched, in source order.
            for index in 0..matched_count {
                self.tables
                    .property_keys
                    .push(self.tables.predictions[slot].key(shape, index));
            }
        }

        // Keep the matched prefixes and learn the remaining ones as we parse the keys.
        if learn {
            self.predicted_shapes[slot] = None;
            self.tables.predictions[slot].prefixes.truncate(matched_count);
        }
        loop {
            let prefix_start = self.position;
            let next = if self.tables.property_keys.len() != first_key {
                match self.peek_after_whitespace() {
                    Some(0x2C) => {
                        self.position += 1;
                        self.peek_after_whitespace()
                    }
                    Some(0x7D) => {
                        self.position += 1;
                        break;
                    }
                    _ => return json_malformed(self.vm),
                }
            } else {
                self.peek()
            };
            if next != Some(0x22) {
                return json_malformed(self.vm);
            }
            let key = if let Some(key) = self.try_parse_index_key() {
                key
            } else {
                let source = &self.units[self.position + 1..];
                match self.scan_string()? {
                    StringToken::Unescaped(units) => self.tables.keys.named_key(source, units.len()),
                    StringToken::Escaped => match &self.decoded {
                        DecodedString::InputWidth(units) => self.tables.keys.decoded_key(units),
                        DecodedString::Widened(units) => self.tables.keys.decoded_key(units),
                    },
                }
            };
            if self.peek_after_whitespace() != Some(0x3A) {
                return json_malformed(self.vm);
            }
            self.position += 1;

            if learn
                && self.tables.predictions[slot].prefixes.len()
                    < MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY as usize
                && let Ok(start) = u32::try_from(prefix_start)
                && let Ok(end) = u32::try_from(self.position)
            {
                self.tables.predictions[slot]
                    .prefixes
                    .push(PropertyPrefix { start, end });
            }

            let value = self.parse_value::<CAPTURE>(self.tables.property_keys.len() - first_key)?;
            self.tables.property_keys.push(key);
            self.values.borrow_mut().push(value);
        }

        let keys = &self.tables.property_keys[first_key..];
        if CAPTURE {
            self.records
                .as_deref_mut()
                .expect("capture is enabled")
                .set_keys(record, keys, learn.then_some(slot));
        }
        let object = if keys.len() <= MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY as usize {
            let mut temporary;
            let prediction = if learn {
                &mut self.tables.predictions[slot]
            } else {
                temporary = ObjectPrediction::default();
                &mut temporary
            };
            let shape = self
                .tables
                .shapes
                .shape_for_keys(self.vm, self.realm, keys, &mut prediction.destinations);
            if learn && prediction.prefixes.len() == keys.len() {
                self.predicted_shapes[slot] = Some(shape);
            }
            prediction.create_object(self.vm, shape, &self.values.borrow()[first_value..])
        } else {
            self.create_large_object(keys, &self.values.borrow()[first_value..])
        };
        self.tables.property_keys.truncate(first_key);
        self.values.borrow_mut().truncate(first_value);
        Ok(Value::from_object(object))
    }

    #[inline(never)]
    fn create_large_object(&self, keys: &[NonSymbolPropertyKey], values: &[Value]) -> Gc<Object> {
        // OPTIMIZATION: JSON.stringify emits indices before named properties, in ascending order.
        //               A consecutive run starting at zero can be installed in one copy.
        let mut prefix = 0;
        while let Some(key) = keys.get(prefix)
            && key.is_number()
            && key.as_number() as usize == prefix
        {
            prefix += 1;
        }
        // NB: The first mismatch needs to be a forward jump for a permutation to be possible.
        if let Some(key) = keys.get(prefix)
            && key.is_number()
            && (prefix + 1..keys.len()).contains(&(key.as_number() as usize))
            && keys.last().is_some_and(|key| key.is_number())
            && let Some(object) = self.try_create_dense_object(keys, values)
        {
            return object;
        }
        let remaining = &keys[prefix..];
        let (shape, offsets) = if remaining.is_empty() {
            (self.realm.new_object_shape(), Vec::new())
        } else {
            Shape::create_for_default_properties(self.vm, self.realm, remaining)
        };
        let object = if prefix != 0 {
            let object = Object::create_with_premade_shape_for_indexed_elements(self.vm, shape);
            object.set_packed_indexed_property_elements(&values[..prefix]);
            object
        } else {
            Object::create_with_premade_shape(self.vm, shape)
        };

        // OPTIMIZATION: Only the suffix starting at the first duplicate or array
        //               index needs individual writes. Later values replace earlier ones.
        let (named, remainder) = values[prefix..].split_at(remaining.len() - offsets.len());
        if !named.is_empty() {
            object.initialize_direct_values(named);
        }
        for ((key, &value), offset) in remaining[named.len()..].iter().zip(remainder).zip(offsets) {
            if key.is_number() {
                object.indexed_put(offset, value, DEFAULT_ATTRIBUTES);
            } else {
                object.initialize_direct(offset, value);
            }
        }
        object
    }

    /// Try a permutation of all indices from zero through the last property. Only use
    /// packed storage if the indices are unique and in range, which also rules out holes.
    #[inline(never)]
    fn try_create_dense_object(&self, keys: &[NonSymbolPropertyKey], values: &[Value]) -> Option<Gc<Object>> {
        // NB: A position in the input fits in u32. Use the number of properties to bound
        //     the scratch space, so even an index near u32::MAX cannot grow it.
        let mut positions = vec![u32::MAX; keys.len()];
        for (index, key) in keys.iter().enumerate() {
            if !key.is_number() {
                return None;
            }
            let slot = positions.get_mut(key.as_number() as usize)?;
            if *slot != u32::MAX {
                return None;
            }
            *slot = index as u32;
        }
        let object = Object::create_with_premade_shape_for_indexed_elements(self.vm, self.realm.new_object_shape());
        object.set_indexed_property_elements_from(positions.iter().map(|&position| values[position as usize]));
        Some(object)
    }

    #[inline(never)]
    fn parse_array<const CAPTURE: bool>(&mut self) -> ThrowCompletionOr<Value> {
        // NB: Deeply nested texts would otherwise run out of stack.
        if self.vm.did_reach_stack_space_limit() {
            return self
                .vm
                .throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }

        self.position += 1;
        let first_value = self.values.borrow().len();
        if self.peek_after_whitespace() == Some(0x5D) {
            self.position += 1;
            return Ok(Value::from_object(Array::create(self.vm, self.realm, 0, None).must()));
        }
        self.depth += 1;
        let last = loop {
            let value = self.parse_value::<CAPTURE>(0)?;
            match self.peek_after_whitespace() {
                Some(0x2C) => {
                    self.position += 1;
                    self.values.borrow_mut().push(value);
                }
                Some(0x5D) => {
                    self.position += 1;
                    break value;
                }
                _ => return json_malformed(self.vm),
            }
        };
        self.depth -= 1;

        // OPTIMIZATION: A single element can go straight from the stack into the array.
        let array = Array::create(self.vm, self.realm, 0, None).must();
        if self.values.borrow().len() == first_value {
            array.set_packed_indexed_property_elements(&[last]);
        } else {
            self.values.borrow_mut().push(last);
            array.set_packed_indexed_property_elements(&self.values.borrow()[first_value..]);
            self.values.borrow_mut().truncate(first_value);
        }
        Ok(Value::from_object(array))
    }

    /// Read a canonical decimal array index and its closing quote in one pass. Otherwise
    /// leave the cursor on the opening quote, including for names with escape sequences.
    #[inline(always)]
    fn try_parse_index_key(&mut self) -> Option<NonSymbolPropertyKey> {
        let start = self.position + 1;
        let (&first, rest) = self.units[start..].split_first()?;
        let first = first.into().wrapping_sub(0x30);
        if first > 9 {
            return None;
        }
        // NB: At most ten decimal digits and the closing quote can match.
        //     Even an extra digit before a mismatch fits in u64.
        let mut index = u64::from(first);
        for (offset, &unit) in rest.iter().take(10).enumerate() {
            if unit.into() == 0x22 {
                if index >= u64::from(u32::MAX) {
                    return None;
                }
                self.position = start + offset + 2;
                return Some(NonSymbolPropertyKey::from(index as u32));
            }
            let digit = unit.into().wrapping_sub(0x30);
            if digit > 9 || first == 0 {
                return None;
            }
            index = index * 10 + u64::from(digit);
        }
        None
    }

    /// Scan once up to the closing quote or the first escape. Only the latter needs a buffer.
    #[inline(always)]
    fn scan_string(&mut self) -> ThrowCompletionOr<StringToken<'a, C>> {
        let start = self.position + 1;
        let end = C::skip_ordinary_string_units(self.units, start);
        match self.units.get(end).map(|&unit| unit.into()) {
            Some(0x22) => {
                self.position = end + 1;
                Ok(StringToken::Unescaped(&self.units[start..end]))
            }
            Some(0x5C) => {
                self.decode_escapes(start, end)?;
                Ok(StringToken::Escaped)
            }
            _ => json_malformed(self.vm),
        }
    }

    /// Keep ordinary runs together and reuse the same buffer for all escaped names and values in this text.
    #[inline(never)]
    fn decode_escapes(&mut self, start: usize, first_escape: usize) -> ThrowCompletionOr<()> {
        const SIMPLE_ESCAPES: [u8; 256] = {
            let mut table = [0; 256];
            table[b'"' as usize] = b'"';
            table[b'\\' as usize] = b'\\';
            table[b'/' as usize] = b'/';
            table[b'b' as usize] = 0x08;
            table[b'f' as usize] = 0x0C;
            table[b'n' as usize] = b'\n';
            table[b'r' as usize] = b'\r';
            table[b't' as usize] = b'\t';
            table
        };
        const HEX_DIGITS: [u8; 256] = {
            let mut table = [0xff; 256];
            let mut digit = 0;
            while digit < 16 {
                if digit < 10 {
                    table[b'0' as usize + digit] = digit as u8;
                } else {
                    table[b'a' as usize + digit - 10] = digit as u8;
                    table[b'A' as usize + digit - 10] = digit as u8;
                }
                digit += 1;
            }
            table
        };

        // NB: Zero is neither a hex digit nor a single-character escape. Map out-of-range code
        //     units there so that they fail the same check as any other invalid code unit.
        let index = |unit: C| usize::from(u8::try_from(unit.into()).unwrap_or_default());

        let tail = C::view(&self.units[first_escape..]).as_ak_view();
        // The next quote may itself be escaped. Use its offset only to estimate the capacity.
        let estimate = if tail.len() < 32 {
            tail.len()
        } else if let Some(quote) = tail.position(|unit| unit == u16::from(b'"')) {
            quote
        } else {
            return json_malformed(self.vm);
        };
        self.decoded.clear_and_reserve(first_escape - start + estimate);
        let mut position = start;
        for offset in tail.matching_positions(|unit| is_json_special_code_unit(u32::from(unit))) {
            let special = first_escape + offset;
            // A quoted backslash or quotation mark was consumed with the preceding escape.
            if special < position {
                continue;
            }
            if special > position {
                self.decoded.append(&self.units[position..special]);
            }
            match self.units[special].into() {
                0x22 => {
                    self.position = special + 1;
                    return Ok(());
                }
                0x5C => {}
                _ => return json_malformed(self.vm),
            }
            let Some(&escaped) = self.units.get(special + 1) else {
                return json_malformed(self.vm);
            };
            position = special + 2;
            let unit = if escaped == C::from(b'u') {
                let Some(digits) = self.units[position..].first_chunk::<4>() else {
                    return json_malformed(self.vm);
                };
                position += 4;
                let [a, b, c, d] = digits.map(|digit| HEX_DIGITS[index(digit)]);
                if a | b | c | d >= 16 {
                    return json_malformed(self.vm);
                }
                (u16::from(a) << 12) | (u16::from(b) << 8) | (u16::from(c) << 4) | u16::from(d)
            } else {
                let decoded = SIMPLE_ESCAPES[index(escaped)];
                if decoded == 0 {
                    return json_malformed(self.vm);
                }
                u16::from(decoded)
            };
            self.decoded.push(unit);
        }
        json_malformed(self.vm)
    }

    #[inline(always)]
    fn parse_number(&mut self, first: u32) -> ThrowCompletionOr<Value> {
        let negative = first == 0x2D;
        let integer_start = self.position + usize::from(negative);
        let mut digits = if negative {
            let Some(digit) = self.digit_at(integer_start) else {
                return json_malformed(self.vm);
            };
            digit
        } else {
            u64::from(first - 0x30)
        };
        let mut position = integer_start + 1;
        if digits != 0 {
            while let Some(digit) = self.digit_at(position) {
                digits = digits.wrapping_mul(10).wrapping_add(digit);
                position += 1;
            }
        }

        // OPTIMIZATION: Keep small integers in the caller and leave fractional parts,
        //               exponents and long literals to a separate function.
        let integer_length = position - integer_start;
        let next = self.units.get(position).map(|&unit| unit.into());
        if integer_length <= 9 && !matches!(next, Some(0x2E | 0x45 | 0x65)) {
            self.position = position;
            if negative && digits == 0 {
                return Ok(Value::from_f64(-0.0));
            }
            let value = digits as i32;
            return Ok(Value::from_i32(if negative { -value } else { value }));
        }
        self.parse_decimal(position, digits, integer_length, negative)
    }

    #[inline(always)]
    fn digit_at(&self, position: usize) -> Option<u64> {
        let digit = self.units.get(position).map(|&unit| unit.into())?.wrapping_sub(0x30);
        (digit < 10).then_some(u64::from(digit))
    }

    #[inline(always)]
    fn fraction_digits(&self, mut position: usize, mut digits: u64) -> (usize, u64) {
        const POWERS_OF_TEN: [u64; 9] = [1, 10, 100, 1_000, 10_000, 100_000, 1_000_000, 10_000_000, 100_000_000];
        while let Some((chunk, length)) = C::digit_chunk(&self.units[position..]) {
            digits = digits.wrapping_mul(POWERS_OF_TEN[length]).wrapping_add(chunk);
            position += length;
            if length < 8 {
                return (position, digits);
            }
        }
        while let Some(digit) = self.digit_at(position) {
            digits = digits.wrapping_mul(10).wrapping_add(digit);
            position += 1;
        }
        (position, digits)
    }

    #[inline(never)]
    fn parse_decimal(
        &mut self,
        mut position: usize,
        mut digits: u64,
        integer_length: usize,
        negative: bool,
    ) -> ThrowCompletionOr<Value> {
        let unit_at = |position: usize| self.units.get(position).map(|&unit| unit.into());
        let mut fraction_length = 0;
        if unit_at(position) == Some(0x2E) {
            position += 1;
            let fraction_start = position;
            (position, digits) = self.fraction_digits(position, digits);
            fraction_length = position - fraction_start;
            if fraction_length == 0 {
                return json_malformed(self.vm);
            }
        }

        let mut exponent = 0;
        if matches!(unit_at(position), Some(0x45 | 0x65)) {
            position += 1;
            let sign = unit_at(position);
            if matches!(sign, Some(0x2B | 0x2D)) {
                position += 1;
            }
            let exponent_start = position;
            while let Some(digit) = self.digit_at(position) {
                // NB: An exponent this large is outside the fast path even with 19 fractional digits.
                exponent = (exponent * 10 + digit as i32).min(100);
                position += 1;
            }
            if position == exponent_start {
                return json_malformed(self.vm);
            }
            if sign == Some(0x2D) {
                exponent = -exponent;
            }
        }
        let start = self.position;
        self.position = position;

        // NB: Up to 19 digits fit in u64. Longer inputs may have wrapped while accumulating
        //     the significand, so always use the full literal for those.
        if integer_length + fraction_length <= 19
            && let Some(value) = json_number::scale_significand(digits, exponent - fraction_length as i32)
        {
            return Ok(Value::from_f64(if negative { -value } else { value }));
        }
        Ok(Value::from_f64(C::parse_float_literal(&self.units[start..position])))
    }
}
