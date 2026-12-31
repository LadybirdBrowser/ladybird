/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::{Utf16FlyString, Utf16String};
use libgc_api::Trace;
use libjs_abi::Builtin;
use smallvec::SmallVec;

use crate::bytecode::executable::StaticPropertyLookupCacheSite;
use crate::gc::class::{GcCell, define_cell};
use crate::gc::root::MarkedVec;
use crate::interpreter::vm::{StringReplacementSlot, Vm};
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{
    TemplateMatch, append_replacement_part, call, call_function_object, checked_js_string_length_product,
    checked_js_string_length_sum, construct, max_js_string_length, replace_with_template, require_object_coercible,
};
use crate::runtime::array::Array;
use crate::runtime::common_property_names::NAMES;
#[cfg(feature = "jit")]
use crate::runtime::completion::Must;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::intl::abstract_operations::{canonicalize_locale_list, lookup_matching_locale_by_prefix};
use crate::runtime::intl::collator::Collator;
use crate::runtime::intl::collator_compare_function::compare_strings;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::{NewElements, define_object_class};
use crate::runtime::primitive_string::{INLINE_STRING_CAPACITY, MIN_SHARED_REPLACEMENT_LENGTH, PrimitiveString};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
#[cfg(feature = "jit")]
use crate::runtime::regexp_object::regexp_create_of_strings;
use crate::runtime::regexp_object::{RegExpFlags, RegExpObject, regexp_create};
#[cfg(feature = "jit")]
use crate::runtime::regexp_prototype::LiteralReplacement;
use crate::runtime::regexp_prototype::RegExpPrototype;
use crate::runtime::static_properties::{alias, intrinsic, method, number, static_property_table};
use crate::runtime::string_iterator::StringIterator;
use crate::runtime::string_object::{STRING_OBJECT_METHODS, StringObject};
use crate::runtime::value_conversions::MAX_ARRAY_LIKE_INDEX;
use crate::unicode::intl as unicode_intl;
use crate::unicode::{self, NormalizationForm, normalize};
use crate::utf16::{TrimMode, Utf16StringBuilder, Utf16View};
use ak::character_types::is_unicode_surrogate;
use ak::unicode_utils::{decode_utf16_surrogate_pair, is_utf16_high_surrogate, is_utf16_low_surrogate};

/// The CodePoint record CodePointAt returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodePoint {
    pub is_unpaired_surrogate: bool,
    pub code_point: u32,
    pub code_unit_count: usize,
}

/// %String.prototype%, which is a String exotic object whose [[StringData]] is the empty String.
#[repr(C)]
#[derive(Trace)]
pub struct StringPrototype {
    base: StringObject,
}

define_object_class!(StringPrototype, extends: [StringObject, Object], methods: {
    initialize: StringPrototype::initialize,
    ..STRING_OBJECT_METHODS
});

#[inline(always)]
fn primitive_string_from(vm: &Vm) -> ThrowCompletionOr<Gc<PrimitiveString>> {
    let this_value = require_object_coercible(vm, vm.this_value())?;
    this_value.to_primitive_string(vm)
}

/// ToString(searchString) for the functions that throw a TypeError if IsRegExp(searchString) is true.
fn search_string_that_is_no_regexp(vm: &Vm, search_string: Value) -> ThrowCompletionOr<Gc<PrimitiveString>> {
    if search_string.is_regexp(vm)? {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::IsNotA,
            &[&"searchString", &"string, but a regular expression"],
        );
    }
    search_string.to_primitive_string(vm)
}

fn substring_value(vm: &Vm, string: Gc<PrimitiveString>, code_unit_offset: usize, code_unit_length: usize) -> Value {
    Value::from_string(PrimitiveString::create_from_substring(
        vm,
        string,
        code_unit_offset,
        code_unit_length,
    ))
}

// OPTIMIZATION: For a full search from either end, search the pieces
//               separately and copy just the text around the join.
const MAX_NEEDLE_ACROSS_PIECES: usize = 32;

#[inline]
fn find_in_string<const REVERSE: bool>(string: &PrimitiveString, needle: Utf16View<'_>, start: usize) -> Option<usize> {
    if string.is_rope_or_repetition() {
        let length = needle.length_in_code_units();
        let last = string.length_in_utf16_code_units().checked_sub(length)?;
        if start == if REVERSE { last } else { 0 } {
            if length == 1 {
                return string.find_unit_in_pieces::<REVERSE>(needle);
            }
            if (2..=MAX_NEEDLE_ACROSS_PIECES).contains(&length) {
                return find_across_pieces::<REVERSE>(string, needle);
            }
        }
    }
    if REVERSE {
        string_last_index_of(string.utf16_string_view(), needle, start)
    } else {
        string_index_of(string.utf16_string_view(), needle, start)
    }
}

#[inline(never)]
fn find_across_pieces<const REVERSE: bool>(string: &PrimitiveString, needle: Utf16View<'_>) -> Option<usize> {
    let find = |text: Utf16View<'_>| {
        if REVERSE {
            text.as_ak_view().rfind(needle.as_ak_view())
        } else {
            text.as_ak_view().find(needle.as_ak_view())
        }
    };
    let length = string.length_in_utf16_code_units();
    let overlap = needle.length_in_code_units() - 1;
    let mut buffer = [0; 2 * (MAX_NEEDLE_ACROSS_PIECES - 1)];
    let pattern = string.repeated_pattern();
    let (left, right) = if let Some(pattern) = pattern {
        let period = pattern.length_in_utf16_code_units();
        if period < overlap {
            // NB: The needle can span several copies. Cover one full period
            //     of possible starts at the appropriate end of the string.
            let window = &mut buffer[..length.min(period + overlap)];
            let base = if REVERSE { length - window.len() } else { 0 };
            let view = pattern.utf16_string_view();
            for (index, unit) in window.iter_mut().enumerate() {
                *unit = view.code_unit_at((base + index) % period);
            }
            return find(Utf16View::Utf16(window)).map(|at| base + at);
        }
        (pattern, pattern)
    } else if let Some(halves) = string.halves_without_ropes() {
        halves
    } else {
        return find(string.utf16_string_view());
    };

    let left_length = left.length_in_utf16_code_units();
    let right_length = right.length_in_utf16_code_units();
    let join = if REVERSE { length - right_length } else { left_length };
    let first = if REVERSE { right } else { left };
    if let Some(at) = find(first.utf16_string_view()) {
        return Some(if REVERSE { join + at } else { at });
    }

    // NB: Every match in this window crosses the join. Search it with
    //     the same SIMD code as the two pieces, including mixed widths.
    let before = left_length.min(overlap);
    let after = right_length.min(overlap);
    let prefix = left.utf16_string_view().substring_view(left_length - before, before);
    let suffix = right.utf16_string_view().substring_view(0, after);
    let window = &mut buffer[..before + after];
    for (unit, input) in window.iter_mut().zip(prefix.code_units().chain(suffix.code_units())) {
        *unit = input;
    }
    if let Some(at) = find(Utf16View::Utf16(window)) {
        return Some(join - before + at);
    }

    // NB: In a repetition the other piece has already been searched.
    if pattern.is_some() {
        None
    } else if REVERSE {
        find(left.utf16_string_view())
    } else {
        find(right.utf16_string_view()).map(|at| join + at)
    }
}

// 6.1.4.1 StringIndexOf ( string, searchValue, fromIndex ), https://tc39.es/ecma262/#sec-stringindexof
pub fn string_index_of(string: Utf16View<'_>, search_value: Utf16View<'_>, from_index: usize) -> Option<usize> {
    // 1. Let len be the length of string.
    let string_length = string.length_in_code_units();

    // 3. Let searchLen be the length of searchValue.
    let search_length = search_value.length_in_code_units();

    // 2. If searchValue is the empty String and fromIndex ≤ len, return fromIndex.
    if search_length == 0 && from_index <= string_length {
        return Some(from_index);
    }

    // OPTIMIZATION: If the needle is longer than the haystack, don't bother searching :^)
    if search_length > string_length {
        return None;
    }

    // 4. For each integer i such that fromIndex ≤ i ≤ len - searchLen, in ascending order, do
    //    a. Let candidate be the substring of string from i to i + searchLen.
    //    b. If candidate is searchValue, return i.
    // 5. Return -1.
    string.find_code_unit_offset(search_value, from_index)
}

// 6.1.4.2 StringLastIndexOf ( string, searchValue, fromIndex ), https://tc39.es/ecma262/#sec-stringlastindexof
pub fn string_last_index_of(string: Utf16View<'_>, search_value: Utf16View<'_>, from_index: usize) -> Option<usize> {
    // 1. Let len be the length of string.
    let string_length = string.length_in_code_units();

    // 2. Let searchLen be the length of searchValue.
    let search_length = search_value.length_in_code_units();

    // 3. Assert: fromIndex + searchLen ≤ len.
    let end = from_index
        .checked_add(search_length)
        .expect("a search fits in the string");
    assert!(end <= string_length);

    // 4. For each integer i such that 0 ≤ i ≤ fromIndex, in descending order, do
    //    a. Let candidate be the substring of string from i to i + searchLen.
    //    b. If candidate is searchValue, return i.
    // 5. Return NOT-FOUND.
    string
        .substring_view(0, end)
        .as_ak_view()
        .rfind(search_value.as_ak_view())
}

// 7.2.9 Static Semantics: IsStringWellFormedUnicode ( string )
pub(crate) fn is_string_well_formed_unicode(string: &PrimitiveString) -> bool {
    // OPTIMIZATION: A pair can form across a pattern boundary, but that still
    //               leaves an unpaired low surrogate at the start and a high one at the end.
    let pattern = string.repeated_pattern();
    pattern.as_deref().unwrap_or(string).utf16_string_view().validate()
}

pub fn code_point_at(string: Utf16View<'_>, position: usize) -> CodePoint {
    code_point_at_with(string.length_in_code_units(), position, |i| string.code_unit_at(i))
}

/// Read only the units needed for one code point, even when the primitive string is deferred.
pub(crate) fn primitive_string_code_point_at(string: &PrimitiveString, position: usize) -> u32 {
    code_point_at_with(string.length_in_utf16_code_units(), position, |i| {
        if i == position {
            string.code_unit_at(i)
        } else {
            string.code_unit_after_lead_surrogate(i)
        }
    })
    .code_point
}

// 11.1.4 CodePointAt ( string, position ), https://tc39.es/ecma262/#sec-codepointat
fn code_point_at_with(size: usize, position: usize, read_unit: impl Fn(usize) -> u16) -> CodePoint {
    // 1. Let size be the length of string.
    // 2. Assert: position ≥ 0 and position < size.
    assert!(position < size);

    // 3. Let first be the code unit at index position within string.
    let first = read_unit(position);

    // 4. Let cp be the code point whose numeric value is that of first.
    let code_point = u32::from(first);

    // 5. If first is not a leading surrogate or trailing surrogate, then
    if !is_unicode_surrogate(code_point) {
        // a. Return the Record { [[CodePoint]]: cp, [[CodeUnitCount]]: 1, [[IsUnpairedSurrogate]]: false }.
        return CodePoint {
            is_unpaired_surrogate: false,
            code_point,
            code_unit_count: 1,
        };
    }

    // 6. If first is a trailing surrogate or position + 1 = size, then
    if is_utf16_low_surrogate(first) || position + 1 == size {
        // a. Return the Record { [[CodePoint]]: cp, [[CodeUnitCount]]: 1, [[IsUnpairedSurrogate]]: true }.
        return CodePoint {
            is_unpaired_surrogate: true,
            code_point,
            code_unit_count: 1,
        };
    }

    // 7. Let second be the code unit at index position + 1 within string.
    let second = read_unit(position + 1);

    // 8. If second is not a trailing surrogate, then
    if !is_utf16_low_surrogate(second) {
        // a. Return the Record { [[CodePoint]]: cp, [[CodeUnitCount]]: 1, [[IsUnpairedSurrogate]]: true }.
        return CodePoint {
            is_unpaired_surrogate: true,
            code_point,
            code_unit_count: 1,
        };
    }

    // 9. Set cp to UTF16SurrogatePairToCodePoint(first, second).
    // 10. Return the Record { [[CodePoint]]: cp, [[CodeUnitCount]]: 2, [[IsUnpairedSurrogate]]: false }.
    CodePoint {
        is_unpaired_surrogate: false,
        code_point: decode_utf16_surrogate_pair(first, second),
        code_unit_count: 2,
    }
}

/// ToIntegerOrInfinity for a position in a string. No string is long enough to distinguish
/// indices outside the i32 range, even when counting from the end.
fn to_string_index(vm: &Vm, value: Value) -> ThrowCompletionOr<i32> {
    const { assert!(crate::utf16::MAX_STRING_LENGTH <= i32::MAX as usize) };
    if value.is_int32() {
        return Ok(value.as_i32());
    }
    // A cast truncates toward zero, converts NaN to zero and saturates on overflow.
    Ok(value.to_number(vm)?.as_f64() as i32)
}

/// `value` clamped to the range from 0 to `max`, converted to an index.
fn clamp_to_index(value: i32, max: usize) -> usize {
    (value.max(0) as usize).min(max)
}

/// Clamp an index to the string, counting a negative index from its end.
fn relative_string_index(index: i32, length: usize) -> usize {
    if index < 0 {
        (length as i32 + index).max(0) as usize
    } else {
        (index as usize).min(length)
    }
}

/// The RegExp object String.prototype.match, matchAll and search hand to their symbol method, where they find the
/// builtin of the realm without running code: `regexp` itself, if `RegExpPrototype::unmodified_regexp()` takes it, or for
/// a string, the RegExp object they make of it with the flags `flags`, as RegExpCreate makes it, which throws for patterns
/// that are no valid regular expression. Such an object has the shape RegExp objects of the realm are made with.
#[inline(always)]
fn regexp_to_match_with(
    vm: &Vm,
    realm: Gc<Realm>,
    regexp: Value,
    flags: &str,
) -> ThrowCompletionOr<Option<Gc<RegExpObject>>> {
    if !regexp.is_string() {
        return Ok(RegExpPrototype::unmodified_regexp(vm, realm, regexp));
    }
    if !realm_watchpoints::regexp_primordial_properties_are_unchanged(vm, realm) {
        return Ok(None);
    }
    let flags = Value::from_string(PrimitiveString::create_from_fly_string(
        vm,
        &Utf16FlyString::from_utf8(flags),
    ));
    Ok(Some(regexp_create(vm, regexp, flags)?))
}

/// regexp_to_match_with() for JIT code, which takes only what the realm already knows (see
/// `RegExpPrototype::known_unmodified_regexp()`), and gives None where RegExpCreate throws.
#[cfg(feature = "jit")]
fn known_regexp_to_match_with(vm: &Vm, realm: Gc<Realm>, regexp: Value, flags: &str) -> Option<Gc<RegExpObject>> {
    if !regexp.is_string() {
        return RegExpPrototype::known_unmodified_regexp(realm, regexp);
    }
    if !realm_watchpoints::regexp_primordial_properties_are_known_unchanged(realm) {
        return None;
    }
    regexp_create_of_strings(vm, regexp.as_string().utf16_string(), Utf16String::from_utf8(flags))
}

/// Whether replacing occurrences in `string` with `replacement` can make no string longer than the longest string: the
/// replacement of every occurrence, of which there is one more than the code units of the string at most, cannot.
#[cfg(feature = "jit")]
fn replacing_cannot_overflow(string: Gc<PrimitiveString>, replacement: Gc<PrimitiveString>) -> bool {
    let string_length = string.length_in_utf16_code_units();
    let replacement_length = replacement.length_in_utf16_code_units();
    string_length.saturating_add((string_length + 1).saturating_mul(replacement_length)) <= max_js_string_length()
}

/// Whether replacing occurrences of a string pattern in `string` with the string `replacement` throws nothing, as it
/// makes no string longer than the longest string. GetSubstitution makes at most `string` of each $ substitution pattern
/// in the replacement, which takes two code units, so a replacement takes at most its length times that of `string`.
/// OPTIMIZATION: That holds for the strings of most calls, which then need no search for $ in the replacement.
#[cfg(feature = "jit")]
fn replacing_string_pattern_cannot_throw(string: Gc<PrimitiveString>, replacement: Gc<PrimitiveString>) -> bool {
    let string_length = string.length_in_utf16_code_units();
    let replacement_length = replacement.length_in_utf16_code_units();
    // NB: Below 2^9 code units each, the result is shorter than 2^9 + 2^9 * 2^9 * 2^9 code units, which fits.
    if (string_length | replacement_length) < 1 << 9 {
        return true;
    }
    let substituted_length = replacement_length.saturating_mul(string_length.max(1));
    if string_length.saturating_add((string_length + 1).saturating_mul(substituted_length)) <= max_js_string_length() {
        return true;
    }
    replacing_cannot_overflow(string, replacement)
        && !replacement.utf16_string_view().contains_code_unit(u16::from(b'$'))
}

/// The native functions of String.prototype builtins that JIT code knows.
pub(crate) static CONCAT_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::concat);
pub(crate) static IS_WELL_FORMED_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::is_well_formed);
pub(crate) static TO_WELL_FORMED_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::to_well_formed);
pub(crate) static NORMALIZE_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::normalize);
pub(crate) static REPEAT_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::repeat);
pub(crate) static PAD_START_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::pad_start);
pub(crate) static PAD_END_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::pad_end);
pub(crate) static LOCALE_COMPARE_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::locale_compare);
pub(crate) static TO_LOCALE_LOWERCASE_FUNCTION: RawNativeFunctionPointer =
    raw_native!(StringPrototype::to_locale_lowercase);
pub(crate) static TO_LOCALE_UPPERCASE_FUNCTION: RawNativeFunctionPointer =
    raw_native!(StringPrototype::to_locale_uppercase);
pub(crate) static MATCH_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::match_);
pub(crate) static MATCH_ALL_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::match_all);
pub(crate) static SEARCH_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::search);
pub(crate) static REPLACE_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::replace);
pub(crate) static REPLACE_ALL_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::replace_all);
pub(crate) static SPLIT_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::split);
pub(crate) static INDEX_OF_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::index_of);
pub(crate) static TO_LOWERCASE_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::to_lowercase);
pub(crate) static TO_UPPERCASE_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::to_uppercase);
pub(crate) static LAST_INDEX_OF_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::last_index_of);
pub(crate) static INCLUDES_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::includes);
pub(crate) static STARTS_WITH_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::starts_with);
pub(crate) static ENDS_WITH_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::ends_with);
pub(crate) static SLICE_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::slice);
pub(crate) static SUBSTRING_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::substring);
pub(crate) static SUBSTR_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::substr);
/// %String.prototype%[@@iterator], which is_symbol_iterator_function() looks for.
pub(crate) static SYMBOL_ITERATOR_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::symbol_iterator);
pub(crate) static TRIM_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::trim);
pub(crate) static TRIM_START_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::trim_start);
pub(crate) static TRIM_END_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::trim_end);

/// %String.prototype.toString%, which is_to_string_function() looks for.
pub(crate) static TO_STRING_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::to_string);

/// %String.prototype.valueOf%, which is_value_of_function() looks for.
pub(crate) static VALUE_OF_FUNCTION: RawNativeFunctionPointer = raw_native!(StringPrototype::value_of);

// OPTIMIZATION: The tag and attribute are always literals. Assemble the fixed parts of CreateHTML at compile time.
macro_rules! create_html {
    ($vm:expr, $string:expr, $tag:literal) => {
        create_html($vm, $string, concat!("<", $tag, ">"), concat!("</", $tag, ">"), None)
    };
    ($vm:expr, $string:expr, $tag:literal, $attribute:literal, $value:expr) => {
        create_html(
            $vm,
            $string,
            concat!("<", $tag, " ", $attribute, "=\""),
            concat!("</", $tag, ">"),
            Some($value),
        )
    };
}

impl StringPrototype {
    /// Whether `value` is %String.prototype.toString% of some realm.
    pub fn is_to_string_function(vm: &Vm, value: Value) -> bool {
        value.is_function() && is_raw_native_function_running(vm, value.as_function(), TO_STRING_FUNCTION)
    }

    /// Whether `value` is %String.prototype.valueOf% of some realm.
    pub fn is_value_of_function(vm: &Vm, value: Value) -> bool {
        value.is_function() && is_raw_native_function_running(vm, value.as_function(), VALUE_OF_FUNCTION)
    }

    /// Whether `value` is %String.prototype%[@@iterator] of some realm.
    pub fn is_symbol_iterator_function(vm: &Vm, value: Value) -> bool {
        value.is_function() && is_raw_native_function_running(vm, value.as_function(), SYMBOL_ITERATOR_FUNCTION)
    }

    /// `S.indexOf(searchString, position)` of the string `S`, a string
    /// `searchString` and an integral `position`, which runs no code.
    #[inline]
    pub fn index_of_string(string: Gc<PrimitiveString>, search_string: Gc<PrimitiveString>, position: i32) -> Value {
        // 6. Let len be the length of S.
        // 7. Let start be the result of clamping pos between 0 and len.
        let start = clamp_to_index(position, string.length_in_utf16_code_units());

        // 8. Return 𝔽(StringIndexOf(S, searchStr, start)).
        let index = find_in_string::<false>(&string, search_string.utf16_string_view(), start);
        index.map_or(Value::from_i32(-1), |index| Value::from_f64(index as f64))
    }

    /// `S.toLowerCase()` of the string `S`, which runs no code.
    pub fn to_lowercase_string(vm: &Vm, string: Gc<PrimitiveString>) -> ThrowCompletionOr<Value> {
        Self::map_case::<false>(vm, string)
    }

    /// `S.toUpperCase()` of the string `S`, which runs no code.
    pub fn to_uppercase_string(vm: &Vm, string: Gc<PrimitiveString>) -> ThrowCompletionOr<Value> {
        Self::map_case::<true>(vm, string)
    }

    fn map_case<const UPPERCASE: bool>(vm: &Vm, string: Gc<PrimitiveString>) -> ThrowCompletionOr<Value> {
        if let Some(mapped) = string.try_map_inline_case::<UPPERCASE>(vm) {
            return Ok(Value::from_string(mapped));
        }
        // OPTIMIZATION: Only final sigma needs surrounding context in default casing.
        //               Check the total length after expansions like ß to SS.
        if let Some(pattern) = repeated_code_point_pattern(&string)
            && (UPPERCASE || !pattern.utf16_string_view().contains_code_unit(0x03a3))
        {
            let mapped = Self::map_case::<UPPERCASE>(vm, pattern)?.as_string();
            if mapped.as_ptr() == pattern.as_ptr() {
                return Ok(Value::from_string(string));
            }
            let count = string.length_in_utf16_code_units() / pattern.length_in_utf16_code_units();
            checked_js_string_length_product(
                vm,
                mapped.length_in_utf16_code_units(),
                count,
                ErrorType::StringSizeMustNotOverflow,
            )?;
            return Ok(Value::from_string(PrimitiveString::create_repeated(vm, mapped, count)));
        }
        let original = string.utf16_string_in_place();
        let mapped = if UPPERCASE {
            original.try_to_uppercase(crate::utf16::MAX_STRING_LENGTH)
        } else {
            original.try_to_lowercase(crate::utf16::MAX_STRING_LENGTH)
        };
        let Some(mapped) = mapped else {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::StringSizeMustNotOverflow, &[]);
        };
        if original.raw_identity() == mapped.raw_identity() {
            return Ok(Value::from_string(string));
        }
        Ok(Value::from_utf16_string(vm, mapped))
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<StringPrototype> {
        realm.create_object(vm, |_| StringPrototype {
            base: StringObject::new(vm, realm, Self::CLASS, vm.empty_string(), realm.object_prototype()),
        })
    }

    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // NB: The property that every String object has (see StringObject::initialize()).
                number("length", 0.0),
                // 22.1.3 Properties of the String Prototype Object, https://tc39.es/ecma262/#sec-properties-of-the-string-prototype-object
                method("at", raw_native!(StringPrototype::at), 1).with_builtin(Builtin::StringPrototypeAt),
                method("charAt", raw_native!(StringPrototype::char_at), 1).with_builtin(Builtin::StringPrototypeCharAt),
                method("charCodeAt", raw_native!(StringPrototype::char_code_at), 1)
                    .with_builtin(Builtin::StringPrototypeCharCodeAt),
                method("codePointAt", raw_native!(StringPrototype::code_point_at), 1)
                    .with_builtin(Builtin::StringPrototypeCodePointAt),
                method("concat", CONCAT_FUNCTION, 1),
                method("endsWith", ENDS_WITH_FUNCTION, 1),
                method("includes", INCLUDES_FUNCTION, 1),
                method("indexOf", INDEX_OF_FUNCTION, 1),
                method("isWellFormed", IS_WELL_FORMED_FUNCTION, 0),
                method("lastIndexOf", LAST_INDEX_OF_FUNCTION, 1),
                method("localeCompare", LOCALE_COMPARE_FUNCTION, 1),
                method("match", MATCH_FUNCTION, 1),
                method("matchAll", MATCH_ALL_FUNCTION, 1),
                method("normalize", NORMALIZE_FUNCTION, 0),
                method("padEnd", PAD_END_FUNCTION, 1),
                method("padStart", PAD_START_FUNCTION, 1),
                method("repeat", REPEAT_FUNCTION, 1),
                method("replace", REPLACE_FUNCTION, 2),
                method("replaceAll", REPLACE_ALL_FUNCTION, 2),
                method("search", SEARCH_FUNCTION, 1),
                method("slice", SLICE_FUNCTION, 2),
                method("split", SPLIT_FUNCTION, 2),
                method("startsWith", STARTS_WITH_FUNCTION, 1),
                method("substring", SUBSTRING_FUNCTION, 2),
                method("toLocaleLowerCase", TO_LOCALE_LOWERCASE_FUNCTION, 0),
                method("toLocaleUpperCase", TO_LOCALE_UPPERCASE_FUNCTION, 0),
                method("toLowerCase", TO_LOWERCASE_FUNCTION, 0),
                method("toString", TO_STRING_FUNCTION, 0),
                method("toUpperCase", TO_UPPERCASE_FUNCTION, 0),
                method("toWellFormed", TO_WELL_FORMED_FUNCTION, 0),
                method("trim", TRIM_FUNCTION, 0),
                method("trimEnd", TRIM_END_FUNCTION, 0),
                method("trimStart", TRIM_START_FUNCTION, 0),
                method("valueOf", VALUE_OF_FUNCTION, 0),
                method("@@iterator", SYMBOL_ITERATOR_FUNCTION, 0),
                // B.2.2 Additional Properties of the String.prototype Object, https://tc39.es/ecma262/#sec-additional-properties-of-the-string.prototype-object
                method("substr", SUBSTR_FUNCTION, 2),
                method("anchor", raw_native!(StringPrototype::anchor), 1),
                method("big", raw_native!(StringPrototype::big), 0),
                method("blink", raw_native!(StringPrototype::blink), 0),
                method("bold", raw_native!(StringPrototype::bold), 0),
                method("fixed", raw_native!(StringPrototype::fixed), 0),
                method("fontcolor", raw_native!(StringPrototype::fontcolor), 1),
                method("fontsize", raw_native!(StringPrototype::fontsize), 1),
                method("italics", raw_native!(StringPrototype::italics), 0),
                method("link", raw_native!(StringPrototype::link), 1),
                method("small", raw_native!(StringPrototype::small), 0),
                method("strike", raw_native!(StringPrototype::strike), 0),
                method("sub", raw_native!(StringPrototype::sub), 0),
                method("sup", raw_native!(StringPrototype::sup), 0),
                alias("trimLeft", "trimStart"),
                alias("trimRight", "trimEnd"),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().string_constructor(vm))
                }),
            ]),
        );
    }

    // 22.1.3.1 String.prototype.at ( index ), https://tc39.es/ecma262/#sec-string.prototype.at
    fn at(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? ToObject(this value).
        let string = primitive_string_from(vm)?;
        // 2. Let len be ? LengthOfArrayLike(O).
        let length = string.length_in_utf16_code_units() as i32;

        // 3. Let relativeIndex be ? ToIntegerOrInfinity(index).
        let relative_index = to_string_index(vm, vm.argument(0))?;

        // 4. If relativeIndex ≥ 0, then
        let index = if relative_index >= 0 {
            // a. Let k be relativeIndex.
            relative_index
        }
        // 5. Else,
        else {
            // a. Let k be len + relativeIndex.
            length + relative_index
        };

        // 6. If k < 0 or k ≥ len, return undefined.
        if index < 0 || index >= length {
            return Ok(Value::UNDEFINED);
        }

        // 7. Return ? Get(O, ! ToString(𝔽(k))).
        Ok(substring_value(vm, string, index as usize, 1))
    }

    // 22.1.3.2 String.prototype.charAt ( pos ), https://tc39.es/ecma262/#sec-string.prototype.charat
    fn char_at(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 3. Let position be ? ToIntegerOrInfinity(pos).
        let position = to_string_index(vm, vm.argument(0))?;

        // 4. Let size be the length of S.
        // 5. If position < 0 or position ≥ size, return the empty String.
        if position < 0 || position >= string.length_in_utf16_code_units() as i32 {
            return Ok(Value::from_string(vm.empty_string()));
        }

        // 6. Return the substring of S from position to position + 1.
        Ok(substring_value(vm, string, position as usize, 1))
    }

    // 22.1.3.3 String.prototype.charCodeAt ( pos ), https://tc39.es/ecma262/#sec-string.prototype.charcodeat
    fn char_code_at(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 3. Let position be ? ToIntegerOrInfinity(pos).
        let position = to_string_index(vm, vm.argument(0))?;

        // 4. Let size be the length of S.
        // 5. If position < 0 or position ≥ size, return NaN.
        if position < 0 || position >= string.length_in_utf16_code_units() as i32 {
            return Ok(Value::from_f64(f64::NAN));
        }

        // 6. Return the Number value for the numeric value of the code unit at index position within the String S.
        Ok(Value::from_i32(i32::from(string.code_unit_at(position as usize))))
    }

    // 22.1.3.4 String.prototype.codePointAt ( pos ), https://tc39.es/ecma262/#sec-string.prototype.codepointat
    fn code_point_at(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 3. Let position be ? ToIntegerOrInfinity(pos).
        let position = to_string_index(vm, vm.argument(0))?;

        // 4. Let size be the length of S.
        // 5. If position < 0 or position ≥ size, return undefined.
        if position < 0 || position >= string.length_in_utf16_code_units() as i32 {
            return Ok(Value::UNDEFINED);
        }

        // 6. Let cp be CodePointAt(S, position).
        let code_point = primitive_string_code_point_at(&string, position as usize);

        // 7. Return 𝔽(cp.[[CodePoint]]).
        Ok(Value::from_i32(code_point as i32))
    }

    // 22.1.3.5 String.prototype.concat ( ...args ), https://tc39.es/ecma262/#sec-string.prototype.concat
    fn concat(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        let object = require_object_coercible(vm, vm.this_value())?;

        // 2. Let S be ? ToString(O).
        let string = object.to_primitive_string(vm)?;

        // 3. Let R be S.
        let mut result = string;

        // 4. For each element next of args, do
        for i in 0..vm.argument_count() {
            // a. Let nextString be ? ToString(next).
            let next_string = vm.argument(i).to_primitive_string(vm)?;

            // b. Set R to the string-concatenation of R and nextString.
            result = PrimitiveString::create_from_concatenation(vm, result, next_string)?;
        }

        // 5. Return R.
        Ok(Value::from_string(result))
    }

    // 22.1.3.7 String.prototype.endsWith ( searchString [ , endPosition ] ), https://tc39.es/ecma262/#sec-string.prototype.endswith
    fn ends_with(vm: &Vm) -> ThrowCompletionOr<Value> {
        let search_string_value = vm.argument(0);
        let end_position = vm.argument(1);

        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 3. Let isRegExp be ? IsRegExp(searchString).
        // 4. If isRegExp is true, throw a TypeError exception.
        // 5. Let searchStr be ? ToString(searchString).
        let search_string = search_string_that_is_no_regexp(vm, search_string_value)?;

        // 6. Let len be the length of S.
        // 7. If endPosition is undefined, let pos be len; else let pos be ? ToIntegerOrInfinity(endPosition).
        let position = if end_position.is_undefined() {
            i32::MAX
        } else {
            to_string_index(vm, end_position)?
        };

        Ok(Value::from_bool(Self::ends_with_string(
            string,
            search_string,
            position,
        )))
    }

    /// `S.endsWith(searchStr, pos)` of the string `S`, a string `searchStr` and an integral `pos`, which runs no code.
    #[inline]
    pub fn ends_with_string(string: Gc<PrimitiveString>, search_string: Gc<PrimitiveString>, position: i32) -> bool {
        // 6. Let len be the length of S.
        let string_length = string.length_in_utf16_code_units();

        // 8. Let end be the result of clamping pos between 0 and len.
        let end = clamp_to_index(position, string_length);

        // 9. Let searchLength be the length of searchStr.
        let search_length = search_string.length_in_utf16_code_units();

        // 10. If searchLength = 0, return true.
        if search_length == 0 {
            return true;
        }

        // 12. If start < 0, return false.
        if search_length > end {
            return false;
        }

        // 11. Let start be end - searchLength.
        let start = end - search_length;

        // 13. Let substring be the substring of S from start to end.
        // 14. If substring is searchStr, return true.
        // 15. Return false.
        string.substring_equals(start, &search_string)
    }

    // 22.1.3.8 String.prototype.includes ( searchString [ , position ] ), https://tc39.es/ecma262/#sec-string.prototype.includes
    fn includes(vm: &Vm) -> ThrowCompletionOr<Value> {
        let search_string_value = vm.argument(0);
        let position = vm.argument(1);

        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 3. Let isRegExp be ? IsRegExp(searchString).
        // 4. If isRegExp is true, throw a TypeError exception.
        // 5. Let searchStr be ? ToString(searchString).
        let search_string = search_string_that_is_no_regexp(vm, search_string_value)?;

        // 6. Let pos be ? ToIntegerOrInfinity(position).
        // 7. Assert: If position is undefined, then pos is 0.
        let position = to_string_index(vm, position)?;

        Ok(Value::from_bool(Self::includes_string(string, search_string, position)))
    }

    /// `S.includes(searchStr, pos)` of the string `S`, a string `searchStr` and an integral `pos`, which runs no code.
    #[inline]
    pub fn includes_string(string: Gc<PrimitiveString>, search_string: Gc<PrimitiveString>, position: i32) -> bool {
        // 8. Let len be the length of S.
        // 9. Let start be the result of clamping pos between 0 and len.
        let start = clamp_to_index(position, string.length_in_utf16_code_units());

        // 10. Let index be StringIndexOf(S, searchStr, start).
        let index = find_in_string::<false>(&string, search_string.utf16_string_view(), start);

        // 11. If index ≠ -1, return true.
        // 12. Return false.
        index.is_some()
    }

    // 22.1.3.9 String.prototype.indexOf ( searchString [ , position ] ), https://tc39.es/ecma262/#sec-string.prototype.indexof
    fn index_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 3. Let searchStr be ? ToString(searchString).
        let search_string = vm.argument(0).to_primitive_string(vm)?;

        // 4. Let pos be ? ToIntegerOrInfinity(position).
        // 5. Assert: If position is undefined, then pos is 0.
        let position = to_string_index(vm, vm.argument(1))?;

        Ok(Self::index_of_string(string, search_string, position))
    }

    // 22.1.3.10 String.prototype.isWellFormed ( ), https://tc39.es/ecma262/#sec-string.prototype.iswellformed
    fn is_well_formed(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 3. Return IsStringWellFormedUnicode(S).
        Ok(Value::from_bool(is_string_well_formed_unicode(&string)))
    }

    // 22.1.3.11 String.prototype.lastIndexOf ( searchString [ , position ] ), https://tc39.es/ecma262/#sec-string.prototype.lastindexof
    fn last_index_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be the this value.
        // 2. Perform ? RequireObjectCoercible(O).
        // 3. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 4. Let searchStr be ? ToString(searchString).
        let search_string = vm.argument(0).to_primitive_string(vm)?;

        // 5. Let numPos be ? ToNumber(position).
        // 6. Assert: If position is undefined, then numPos is NaN.
        let position = vm.argument(1).to_number(vm)?;

        // 7. If numPos is NaN, let pos be +∞; otherwise let pos be ! ToIntegerOrInfinity(numPos).
        let pos = if position.is_nan() {
            i32::MAX
        } else {
            position.as_f64() as i32
        };

        Ok(Self::last_index_of_string(string, search_string, pos))
    }

    /// `S.lastIndexOf(searchStr, pos)` of the string `S`, a string `searchStr` and an integral `pos`,
    /// which runs no code.
    #[inline]
    pub fn last_index_of_string(string: Gc<PrimitiveString>, search_string: Gc<PrimitiveString>, pos: i32) -> Value {
        // 8. Let len be the length of S.
        let string_length = string.length_in_utf16_code_units();

        // 9. Let searchLen be the length of searchStr.
        let search_view = search_string.utf16_string_view();
        let search_length = search_view.length_in_code_units();

        // 10. If len < searchLen, return -1𝔽.
        if string_length < search_length {
            return Value::from_i32(-1);
        }

        // 11. Let start be the result of clamping pos between 0 and len - searchLen.
        let start = clamp_to_index(pos, string_length - search_length);

        // 12. Let result be StringLastIndexOf(S, searchStr, start).
        let result = find_in_string::<true>(&string, search_view, start);

        // 13. If result is NOT-FOUND, return -1𝔽.
        // 14. Return 𝔽(result).
        result.map_or(Value::from_i32(-1), |result| Value::from_f64(result as f64))
    }

    // 22.1.3.12 String.prototype.localeCompare ( that [ , reserved1 [ , reserved2 ] ] ), https://tc39.es/ecma262/#sec-string.prototype.localecompare
    // 20.1.1 String.prototype.localeCompare ( that [ , locales [ , options ] ] ), https://tc39.es/ecma402/#sup-String.prototype.localeCompare
    fn locale_compare(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");

        // OPTIMIZATION: Strings compared with the default options are compared as they are, without copying them into
        //               new strings first.
        if vm.this_value().is_string()
            && vm.argument(0).is_string()
            && vm.argument(1).is_undefined()
            && vm.argument(2).is_undefined()
        {
            let result =
                Self::locale_compare_strings(vm, vm.this_value().as_string(), vm.argument(0).as_string(), true)?;
            return Ok(result.expect("the comparison makes the default collator where the realm has none"));
        }

        // 1. Let O be ? RequireObjectCoercible(this value).
        let object = require_object_coercible(vm, vm.this_value())?;

        // 2. Let S be ? ToString(O).
        let string = object.to_utf16_string(vm)?;

        // 3. Let thatValue be ? ToString(that).
        let that_value = vm.argument(0).to_utf16_string(vm)?;

        // 4. Let collator be ? Construct(%Collator%, « locales, options »).
        let locales = vm.argument(1);
        let options = vm.argument(2);

        // OPTIMIZATION: If both locales and options are undefined, we can use a cached default-constructed Collator.
        let collator = if locales.is_undefined() && options.is_undefined() {
            // OPTIMIZATION: Identical strings are equal with the default options.
            if string == that_value {
                return Ok(Value::from_i32(0));
            }
            // OPTIMIZATION: If both strings are ASCII, use a comparison that doesn't invoke ICU.
            if let (Utf16View::Ascii(string), Utf16View::Ascii(that_value)) =
                (Utf16View::of_string(&string), Utf16View::of_string(&that_value))
                && let Some(result) = try_fast_ascii_string_compare(string, that_value)
            {
                return Ok(Value::from_i32(result));
            }
            realm.intrinsics().default_collator(vm)?
        } else {
            construct(
                vm,
                realm.intrinsics().intl_collator_constructor(vm),
                &[locales, options],
                None,
            )?
            .downcast::<Collator>()
            .expect("the Intl.Collator constructor creates an Intl.Collator")
        };

        // 5. Return CompareStrings(collator, S, thatValue).
        Ok(Value::from_i32(compare_strings(
            &collator,
            Utf16View::of_string(&string),
            Utf16View::of_string(&that_value),
        )))
    }

    /// `string.localeCompare(that_value)` of two strings, without locales and options, which compares them with the
    /// default collator of the current realm. Without `making_collator`, None where the comparison needs that collator
    /// and the realm has not made it yet: making it runs the Intl.Collator constructor, which changes shapes.
    // NB: Inlined into String.prototype.localeCompare, whose comparison of ASCII strings is cheap enough for a call to
    //     show.
    #[inline(always)]
    pub(crate) fn locale_compare_strings(
        vm: &Vm,
        string: Gc<PrimitiveString>,
        that_value: Gc<PrimitiveString>,
        making_collator: bool,
    ) -> ThrowCompletionOr<Option<Value>> {
        if string == that_value {
            return Ok(Some(Value::from_i32(0)));
        }
        let (view, that_view) = (string.utf16_string_view(), that_value.utf16_string_view());
        // NB: The ASCII comparison finds identical strings equal too.
        if let (Utf16View::Ascii(view), Utf16View::Ascii(that_view)) = (view, that_view)
            && let Some(result) = try_fast_ascii_string_compare(view, that_view)
        {
            return Ok(Some(Value::from_i32(result)));
        }
        if view == that_view {
            return Ok(Some(Value::from_i32(0)));
        }
        // NB: The views are taken again after making the collator, which may collect garbage.
        let realm = vm.current_realm().expect("strings are compared in a realm");
        let collator = if making_collator {
            realm.intrinsics().default_collator(vm)?
        } else {
            let Some(collator) = realm.intrinsics().made_default_collator() else {
                return Ok(None);
            };
            collator
        };
        Ok(Some(Value::from_i32(compare_strings(
            &collator,
            string.utf16_string_view(),
            that_value.utf16_string_view(),
        ))))
    }

    /// OPTIMIZATION: String.prototype.match(regexp) of a string for JIT code, where it runs no code: of a RegExp object,
    ///               or of the RegExp object it makes of a string pattern, whose @@match it finds and runs without
    ///               running code. None otherwise.
    #[cfg(feature = "jit")]
    pub(crate) fn match_running_no_code(vm: &Vm, string: Gc<PrimitiveString>, regexp: Value) -> Option<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");
        let regexp = known_regexp_to_match_with(vm, realm, regexp, "")?;
        RegExpPrototype::symbol_match_fast_path(vm, realm, regexp, string).ok()
    }

    /// OPTIMIZATION: String.prototype.search(regexp) of a string for JIT code, where it runs no code: of a RegExp
    ///               object, or of the RegExp object it makes of a string pattern, whose @@search it finds and runs
    ///               without running code. None otherwise.
    #[cfg(feature = "jit")]
    pub(crate) fn search_running_no_code(vm: &Vm, string: Gc<PrimitiveString>, regexp: Value) -> Option<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");
        let regexp = known_regexp_to_match_with(vm, realm, regexp, "")?;
        RegExpPrototype::symbol_search_fast_path(vm, regexp, string).ok()
    }

    // 22.1.3.13 String.prototype.match ( regexp ), https://tc39.es/ecma262/#sec-string.prototype.match
    fn match_(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");
        // OPTIMIZATION: Where the steps would call the builtin @@match of the realm with a string, take its steps here,
        //               and go on in a frame of it where they cannot finish here.
        if vm.this_value().is_string()
            && let Some(regexp) = regexp_to_match_with(vm, realm, vm.argument(0), "")?
        {
            let string = vm.this_value().as_string();
            return RegExpPrototype::symbol_match_fast_path(vm, realm, regexp, string).or_else(|hand_over| {
                hand_over.take_in_frame_of(
                    vm,
                    realm,
                    vm.well_known_symbols().match_,
                    regexp.upcast(),
                    string,
                    RegExpPrototype::symbol_match_steps,
                )
            });
        }

        // 1. Let O be ? RequireObjectCoercible(this value).
        let this_object = require_object_coercible(vm, vm.this_value())?;

        // 2. If regexp is an Object, then
        let regexp = vm.argument(0);
        if regexp.is_object() {
            // a. Let matcher be ? GetMethod(regexp, @@match).
            let matcher = regexp.get_method_with_cache(
                vm,
                &PropertyKey::from(vm.well_known_symbols().match_),
                vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::StringPrototypeMatchMatcher),
            )?;

            // b. If matcher is not undefined, then
            if let Some(matcher) = matcher {
                // i. Return ? Call(matcher, regexp, « O »).
                return call_function_object(vm, matcher, regexp, &[this_object]);
            }
        }

        // 3. Let S be ? ToString(O).
        let string = this_object.to_primitive_string(vm)?;

        // 4. Let rx be ? RegExpCreate(regexp, undefined).
        let rx = regexp_create(vm, regexp, Value::UNDEFINED)?;

        // 5. Return ? Invoke(rx, @@match, « S »).
        Value::from_object(rx).invoke(
            vm,
            &PropertyKey::from(vm.well_known_symbols().match_),
            &[Value::from_string(string)],
        )
    }

    /// OPTIMIZATION: String.prototype.matchAll(regexp) of a string for JIT code, where it runs no code: of a global
    ///               RegExp object, or of the RegExp object with the "g" flag it makes of a string pattern, whose
    ///               @@match and @@matchAll it finds and runs without running code. None otherwise.
    #[cfg(feature = "jit")]
    pub(crate) fn match_all_running_no_code(vm: &Vm, string: Gc<PrimitiveString>, regexp: Value) -> Option<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");
        let regexp = known_regexp_to_match_with(vm, realm, regexp, "g")?;
        if !regexp.flag_bits().has(RegExpFlags::GLOBAL) {
            return None;
        }
        RegExpPrototype::symbol_match_all_fast_path(vm, realm, regexp, string).ok()
    }

    // 22.1.3.14 String.prototype.matchAll ( regexp ), https://tc39.es/ecma262/#sec-string.prototype.matchall
    fn match_all(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");
        let regexp = vm.argument(0);

        // OPTIMIZATION: Where the steps would call the builtin @@matchAll of the realm with a string, take its steps
        //               here, and go on in a frame of it where they cannot finish here.
        // NB: IsRegExp finds the builtin @@match, and the flags come from the builtin getters, which give "g" for a
        //     global RegExp object. The steps below throw for the others.
        if vm.this_value().is_string()
            && let Some(typed_regexp) = regexp_to_match_with(vm, realm, regexp, "g")?
            && typed_regexp.flag_bits().has(RegExpFlags::GLOBAL)
        {
            let string = vm.this_value().as_string();
            return RegExpPrototype::symbol_match_all_fast_path(vm, realm, typed_regexp, string).or_else(|hand_over| {
                hand_over.take_in_frame_of(
                    vm,
                    realm,
                    vm.well_known_symbols().match_all,
                    typed_regexp.upcast(),
                    string,
                    RegExpPrototype::symbol_match_all_steps,
                )
            });
        }

        // 1. Let O be ? RequireObjectCoercible(this value).
        let this_object = require_object_coercible(vm, vm.this_value())?;

        // 2. If regexp is an Object, then
        if regexp.is_object() {
            // a. Let isRegExp be ? IsRegExp(regexp).
            let is_regexp = regexp.is_regexp(vm)?;

            // b. If isRegExp is true, then
            if is_regexp {
                // i. Let flags be ? Get(regexp, "flags").
                let flags = regexp.as_object().get(vm, &NAMES.flags)?;

                // ii. Perform ? RequireObjectCoercible(flags).
                let flags_object = require_object_coercible(vm, flags)?;

                // iii. If ? ToString(flags) does not contain "g", throw a TypeError exception.
                let flags_string = flags_object.to_utf16_string(vm)?;
                if !Utf16View::of_string(&flags_string)
                    .code_units()
                    .any(|code_unit| code_unit == u16::from(b'g'))
                {
                    return vm.throw_completion(ErrorKind::TypeError, ErrorType::StringNonGlobalRegExp, &[]);
                }
            }

            // c. Let matcher be ? GetMethod(regexp, @@matchAll).
            let matcher = regexp.get_method_with_cache(
                vm,
                &PropertyKey::from(vm.well_known_symbols().match_all),
                vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::StringPrototypeMatchAllMatcher),
            )?;

            // d. If matcher is not undefined, then
            if let Some(matcher) = matcher {
                // i. Return ? Call(matcher, regexp, « O »).
                return call_function_object(vm, matcher, regexp, &[this_object]);
            }
        }

        // 3. Let S be ? ToString(O).
        let string = this_object.to_primitive_string(vm)?;

        // 4. Let rx be ? RegExpCreate(regexp, "g").
        let flags = Value::from_string(PrimitiveString::create_from_fly_string(
            vm,
            &Utf16FlyString::from_utf8("g"),
        ));
        let rx = regexp_create(vm, regexp, flags)?;

        // 5. Return ? Invoke(rx, @@matchAll, « S »).
        Value::from_object(rx).invoke(
            vm,
            &PropertyKey::from(vm.well_known_symbols().match_all),
            &[Value::from_string(string)],
        )
    }

    // 22.1.3.15 String.prototype.normalize ( [ form ] ), https://tc39.es/ecma262/#sec-string.prototype.normalize
    fn normalize(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        Self::normalize_string(vm, string, vm.argument(0))
    }

    pub(crate) fn normalize_string(
        vm: &Vm,
        string: Gc<PrimitiveString>,
        form_value: Value,
    ) -> ThrowCompletionOr<Value> {
        // 3. If form is undefined, let f be "NFC".
        let form = if form_value.is_undefined() {
            NormalizationForm::NFC
        }
        // 4. Else, let f be ? ToString(form).
        else {
            let form = form_value.to_utf16_string(vm)?;
            let form_view = Utf16View::of_string(&form);

            // 5. If f is not one of "NFC", "NFD", "NFKC", or "NFKD", throw a RangeError exception.
            if form_view == "NFC" {
                NormalizationForm::NFC
            } else if form_view == "NFD" {
                NormalizationForm::NFD
            } else if form_view == "NFKC" {
                NormalizationForm::NFKC
            } else if form_view == "NFKD" {
                NormalizationForm::NFKD
            } else {
                return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidNormalizationForm, &[&form]);
            }
        };

        // 6. Let ns be the String value that is the result of normalizing S into the normalization form named by f as specified in https://unicode.org/reports/tr15/.
        // OPTIMIZATION: For strings made entirely of starters that pass the quick check,
        //               the boundary between two copies cannot affect normalization.
        let pattern = string.repeated_pattern().unwrap_or(string);
        let Some(starter_prefix) = form.first_unchecked_block(pattern.utf16_string_view()) else {
            return Ok(Value::from_string(string));
        };

        let original = string.utf16_string_in_place();
        let Some(normalized) = normalize(original, form, starter_prefix) else {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::StringSizeMustNotOverflow, &[]);
        };

        // 7. Return ns.
        if normalized.raw_identity() == original.raw_identity() {
            return Ok(Value::from_string(string));
        }
        Ok(Value::from_utf16_string(vm, normalized))
    }

    // 22.1.3.16 String.prototype.padEnd ( maxLength [ , fillString ] ), https://tc39.es/ecma262/#sec-string.prototype.padend
    fn pad_end(vm: &Vm) -> ThrowCompletionOr<Value> {
        let max_length = vm.argument(0);
        let fill_string = vm.argument(1);

        // 1. Let O be ? RequireObjectCoercible(this value).
        let string = primitive_string_from(vm)?;

        // 2. Return ? StringPad(O, maxLength, fillString, end).
        pad_string(vm, string, max_length, fill_string, PadPlacement::End)
    }

    // 22.1.3.17 String.prototype.padStart ( maxLength [ , fillString ] ), https://tc39.es/ecma262/#sec-string.prototype.padstart
    fn pad_start(vm: &Vm) -> ThrowCompletionOr<Value> {
        let max_length = vm.argument(0);
        let fill_string = vm.argument(1);

        // 1. Let O be ? RequireObjectCoercible(this value).
        let string = primitive_string_from(vm)?;

        // 2. Return ? StringPad(O, maxLength, fillString, start).
        pad_string(vm, string, max_length, fill_string, PadPlacement::Start)
    }

    // 22.1.3.18 String.prototype.repeat ( count ), https://tc39.es/ecma262/#sec-string.prototype.repeat
    fn repeat(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 3. Let n be ? ToIntegerOrInfinity(count).
        let n = vm.argument(0).to_integer_or_infinity(vm)?;

        Self::repeat_string(vm, string, n)
    }

    pub(crate) fn repeat_string(vm: &Vm, string: Gc<PrimitiveString>, n: f64) -> ThrowCompletionOr<Value> {
        // 4. If n < 0 or n = +∞, throw a RangeError exception.
        if n < 0.0 {
            return vm.throw_completion(
                ErrorKind::RangeError,
                ErrorType::StringRepeatCountMustBe,
                &[&"positive"],
            );
        }
        if n == f64::INFINITY {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::StringRepeatCountMustBe, &[&"finite"]);
        }

        // 5. If n = 0, return the empty String.
        if n == 0.0 {
            return Ok(Value::from_string(vm.empty_string()));
        }

        // OPTIMIZATION: If the string is empty, the result will be empty as well.
        if string.is_empty() {
            return Ok(Value::from_string(vm.empty_string()));
        }

        if n > MAX_ARRAY_LIKE_INDEX {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::StringRepeatCountMustNotOverflow, &[]);
        }

        let count = n as usize;
        let length = checked_js_string_length_product(
            vm,
            string.length_in_utf16_code_units(),
            count,
            ErrorType::StringRepeatCountMustNotOverflow,
        )?;

        // 6. Return the String value that is made from n copies of S appended together.
        if count == 1 {
            return Ok(Value::from_string(string));
        }
        // OPTIMIZATION: Keep small Latin-1 results in the string cell when they outgrow AK's short string.
        if (size_of::<usize>()..=INLINE_STRING_CAPACITY).contains(&length)
            && let Utf16View::Ascii(pattern) | Utf16View::Latin1(pattern) = string.utf16_string_view()
        {
            let mut bytes = [0; INLINE_STRING_CAPACITY];
            if let &[byte] = pattern {
                bytes.fill(byte);
            } else {
                for chunk in bytes[..length].chunks_exact_mut(pattern.len()) {
                    chunk.copy_from_slice(pattern);
                }
            }
            return Ok(Value::from_string(PrimitiveString::create_from_latin1(
                vm,
                &bytes[..length],
            )));
        }
        Ok(Value::from_string(PrimitiveString::create_repeated(vm, string, count)))
    }

    // 22.1.3.19 String.prototype.replace ( searchValue, replaceValue ), https://tc39.es/ecma262/#sec-string.prototype.replace
    fn replace(vm: &Vm) -> ThrowCompletionOr<Value> {
        let search_value = vm.argument(0);
        let replace_value = vm.argument(1);

        // 1. Let O be ? RequireObjectCoercible(this value).
        let this_object = require_object_coercible(vm, vm.this_value())?;

        // 2. If searchValue is an Object, then
        if search_value.is_object() {
            // OPTIMIZATION: GetMethod finds the builtin @@replace of the realm, which the common case below calls.
            let realm = vm.current_realm().expect("a builtin runs in a realm");
            if let Some(typed_regexp) = RegExpPrototype::unmodified_regexp(vm, realm, search_value) {
                let string = this_object.to_primitive_string(vm)?;
                return RegExpPrototype::symbol_replace_impl(vm, typed_regexp.upcast(), string, replace_value);
            }

            // a. Let replacer be ? GetMethod(searchValue, @@replace).
            let replacer = search_value.get_method_with_cache(
                vm,
                &PropertyKey::from(vm.well_known_symbols().replace),
                vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::StringPrototypeReplaceReplacer),
            )?;

            // b. If replacer is not undefined, then
            if let Some(replacer) = replacer {
                if replacer.builtin() == Some(Builtin::RegExpPrototypeReplace) && replacer.realm() == vm.current_realm()
                {
                    // OPTIMIZATION: The common case of RegExp.prototype[@@replace]
                    let rx = search_value.as_object();
                    let string = this_object.to_primitive_string(vm)?;
                    return RegExpPrototype::symbol_replace_impl(vm, rx, string, replace_value);
                }
                // i. Return ? Call(replacer, searchValue, « O, replaceValue »).
                return call_function_object(vm, replacer, search_value, &[this_object, replace_value]);
            }
        }

        // 3. Let string be ? ToString(O).
        let string = this_object.to_primitive_string(vm)?;

        // 4. Let searchString be ? ToString(searchValue).
        let search_string = search_value.to_primitive_string(vm)?;

        // 5. Let functionalReplace be IsCallable(replaceValue).
        // 6. If functionalReplace is false, then
        let replace_primitive_string = if replace_value.is_function() {
            None
        } else {
            // a. Set replaceValue to ? ToString(replaceValue).
            Some(replace_value.to_primitive_string(vm)?)
        };

        Self::replace_string(vm, string, search_string, replace_value, replace_primitive_string)
    }

    /// ToString(replace_value) of the replacement of String.prototype.replace and replaceAll for JIT code, where it runs
    /// no code and throws nothing: of a primitive that is not a symbol, such as the numbers templates are filled in with.
    /// None otherwise, also for a function replacement, which the steps call.
    #[cfg(feature = "jit")]
    fn replacement_string_running_no_code(vm: &Vm, replace_value: Value) -> Option<Gc<PrimitiveString>> {
        if replace_value.is_object() || replace_value.is_symbol() {
            return None;
        }
        Some(replace_value.to_primitive_string(vm).must())
    }

    /// OPTIMIZATION: String.prototype.replace(search_value, replace_value) of a string for JIT code, where it runs no
    ///               code and throws nothing: for a replacement that converts to a string without running code (see
    ///               `replacement_string_running_no_code()`), of a string pattern where that makes no string too long,
    ///               or without $ substitution patterns of a RegExp object whose @@replace it finds and runs without
    ///               running code. None otherwise.
    #[cfg(feature = "jit")]
    pub(crate) fn replace_running_no_code(
        vm: &Vm,
        string: Gc<PrimitiveString>,
        search_value: Value,
        replace_value: Value,
    ) -> Option<Value> {
        let replace_string = Self::replacement_string_running_no_code(vm, replace_value)?;
        let replace_value = Value::from_string(replace_string);
        if search_value.is_string() {
            if !replacing_string_pattern_cannot_throw(string, replace_string) {
                return None;
            }
            return Some(
                Self::replace_string(
                    vm,
                    string,
                    search_value.as_string(),
                    replace_value,
                    Some(replace_string),
                )
                .must(),
            );
        }
        let replacement = Self::literal_replacement_that_fits(string, &replace_string)?;
        let realm = vm.current_realm().expect("a builtin runs in a realm");
        let regexp = RegExpPrototype::known_unmodified_regexp(realm, search_value)?;
        RegExpPrototype::symbol_replace_running_no_code(vm, realm, regexp, string, replacement)
            .ok()
            .flatten()
    }

    /// OPTIMIZATION: String.prototype.replaceAll(search_value, replace_value) of a string for JIT code, where it runs
    ///               no code and throws nothing: for a replacement that converts to a string without running code (see
    ///               `replacement_string_running_no_code()`), of a string pattern where that makes no string too long,
    ///               or without $ substitution patterns of a global RegExp object whose @@match and @@replace it finds
    ///               and runs without running code. None otherwise.
    #[cfg(feature = "jit")]
    pub(crate) fn replace_all_running_no_code(
        vm: &Vm,
        string: Gc<PrimitiveString>,
        search_value: Value,
        replace_value: Value,
    ) -> Option<Value> {
        let replace_string = Self::replacement_string_running_no_code(vm, replace_value)?;
        let replace_value = Value::from_string(replace_string);
        if search_value.is_string() {
            if !replacing_string_pattern_cannot_throw(string, replace_string) {
                return None;
            }
            return Some(
                Self::replace_all_string(
                    vm,
                    string,
                    search_value.as_string(),
                    replace_value,
                    Some(replace_string),
                )
                .must(),
            );
        }
        // NB: IsRegExp finds the builtin @@match, and the flags come from the builtin getters, which give "g" for a
        //     global RegExp object. The builtin throws for the others.
        let replacement = Self::literal_replacement_that_fits(string, &replace_string)?;
        let realm = vm.current_realm().expect("a builtin runs in a realm");
        let regexp = RegExpPrototype::known_unmodified_regexp(realm, search_value)?;
        if !regexp.flag_bits().has(RegExpFlags::GLOBAL) {
            return None;
        }
        RegExpPrototype::symbol_replace_running_no_code(vm, realm, regexp, string, replacement)
            .ok()
            .flatten()
    }

    /// The replacement `replace_string` is for the JIT code of String.prototype.replace and replaceAll: one without $
    /// substitution patterns, which makes no string longer than the longest string out of `string`.
    #[cfg(feature = "jit")]
    pub(crate) fn literal_replacement_that_fits(
        string: Gc<PrimitiveString>,
        replace_string: &Gc<PrimitiveString>,
    ) -> Option<LiteralReplacement<'_>> {
        if !replacing_cannot_overflow(string, *replace_string) {
            return None;
        }
        // NB: The view stays valid while the replacement lives, since resolved strings never change.
        LiteralReplacement::new(replace_string.resolved_utf16_string_view())
    }

    /// Steps 7 to 14 of String.prototype.replace(searchValue, replaceValue), which replace the first occurrence of
    /// `search_string` in `string`: with `replace_primitive_string`, the string replaceValue converted to, unless
    /// replaceValue is a function, whose result replaces it otherwise.
    // NB: Inlined into String.prototype.replace, whose work for short strings is cheap enough for a call to show.
    #[inline(always)]
    pub(crate) fn replace_string(
        vm: &Vm,
        string: Gc<PrimitiveString>,
        search_string: Gc<PrimitiveString>,
        replace_value: Value,
        replace_primitive_string: Option<Gc<PrimitiveString>>,
    ) -> ThrowCompletionOr<Value> {
        // 7. Let searchLength be the length of searchString.
        let search_length = search_string.length_in_utf16_code_units();

        // OPTIMIZATION: After the observable conversions, even a substitution using the match,
        //               prefix or suffix depends only on these three immutable strings.
        let slots = if let Some(replacement) = replace_primitive_string
            && string.length_in_utf16_code_units() >= 32
        {
            let slots = vm.string_replacement_slots(string, search_string, replacement);
            let key = StringReplacementSlot::compressed_key([string, search_string, replacement]);
            for slot in slots {
                if slot.result.is_null() {
                    break;
                }
                if slot.key.get() == key {
                    return Ok(Value::from_string(
                        slot.result.get().expect("a filled slot has a result"),
                    ));
                }
            }
            Some(slots)
        } else {
            None
        };

        // 8. Let position be StringIndexOf(string, searchString, 0).
        let position = find_in_string::<false>(&string, search_string.utf16_string_view(), 0);

        // 9. If position = -1, return string.
        let Some(position) = position else {
            return Ok(Value::from_string(string));
        };

        // 12. If functionalReplace is true, then
        if replace_value.is_function() {
            // a. Let replacement be ? ToString(? Call(replaceValue, undefined, « searchString, 𝔽(position), string »)).
            let result = call(
                vm,
                replace_value,
                Value::UNDEFINED,
                &[
                    Value::from_string(search_string),
                    Value::from_f64(position as f64),
                    Value::from_string(string),
                ],
            )?;
            let replacement = result.to_primitive_string(vm)?;

            // 10. Let preceding be the substring of string from 0 to position.
            // 11. Let following be the substring of string from position + searchLength.
            // 14. Return the string-concatenation of preceding, replacement, and following.
            return Ok(Value::from_string(PrimitiveString::create_with_replacement(
                vm,
                string,
                position,
                position + search_length,
                replacement,
            )?));
        }

        // 13. Else,
        // a. Assert: replaceValue is a String.
        let replace_primitive_string =
            replace_primitive_string.expect("a replacement that is not a function was converted to a string");

        // 10. Let preceding be the substring of string from 0 to position.
        // 11. Let following be the substring of string from position + searchLength.
        let following_start = position + search_length;
        let replace_view = replace_primitive_string.utf16_string_view();

        // OPTIMIZATION: GetSubstitution returns replaceValue unchanged whenever it contains no '$'.
        let result = if !replace_view.contains_code_unit(u16::from(b'$')) {
            if search_string == replace_primitive_string {
                return Ok(Value::from_string(string));
            }
            PrimitiveString::create_with_replacement(vm, string, position, following_start, replace_primitive_string)?
        } else if string.length_in_utf16_code_units() >= MIN_SHARED_REPLACEMENT_LENGTH
            && !replace_view.contains_code_unit(u16::from(b'`'))
            && !replace_view.contains_code_unit(u16::from(b'\''))
        {
            // The substitution needs only the matching text, so expanding it
            // does not require either side of the match to be contiguous.
            let matched = TemplateMatch {
                start: 0,
                end: search_length,
                capture_slots: &[],
            };
            let substitution = replace_with_template(
                vm,
                search_string.utf16_string_view(),
                replace_view,
                core::iter::once(matched),
            )?;
            let replacement = PrimitiveString::create(vm, substitution);
            PrimitiveString::create_with_replacement(vm, string, position, following_start, replacement)?
        } else {
            // OPTIMIZATION: Steps 13.b to 14 can append the pieces of the substitution directly to the result.
            let string_view = string.utf16_string_view();
            let matched = TemplateMatch {
                start: position,
                end: following_start,
                capture_slots: &[],
            };
            let result = replace_with_template(vm, string_view, replace_view, core::iter::once(matched))?;
            PrimitiveString::create(vm, result)
        };

        if let Some(slots) = slots {
            // Keep the most recent substitutions first. Losing one result in a chain
            // of replacements can otherwise make every later substitution miss too.
            let mut key = StringReplacementSlot::compressed_key([string, search_string, replace_primitive_string]);
            let mut value = result;
            for slot in slots {
                key = slot.key.replace(key);
                let old = slot.result.get();
                slot.result.set(Some(value));
                let Some(old) = old else { break };
                value = old;
            }
        }
        Ok(Value::from_string(result))
    }

    // 22.1.3.20 String.prototype.replaceAll ( searchValue, replaceValue ), https://tc39.es/ecma262/#sec-string.prototype.replaceall
    fn replace_all(vm: &Vm) -> ThrowCompletionOr<Value> {
        let search_value = vm.argument(0);
        let replace_value = vm.argument(1);

        // 1. Let O be ? RequireObjectCoercible(this value).
        let this_object = require_object_coercible(vm, vm.this_value())?;

        // 2. If searchValue is an Object, then
        if search_value.is_object() {
            // OPTIMIZATION: IsRegExp finds the builtin @@match, the flags come from the builtin getters, which give "g"
            //               for a global RegExp object, and GetMethod finds the builtin @@replace of the realm, which
            //               the common case below calls.
            let realm = vm.current_realm().expect("a builtin runs in a realm");
            if let Some(typed_regexp) = RegExpPrototype::unmodified_regexp(vm, realm, search_value)
                && typed_regexp.flag_bits().has(RegExpFlags::GLOBAL)
            {
                let string = this_object.to_primitive_string(vm)?;
                return RegExpPrototype::symbol_replace_impl(vm, typed_regexp.upcast(), string, replace_value);
            }

            // a. Let isRegExp be ? IsRegExp(searchValue).
            let is_regexp = search_value.is_regexp(vm)?;

            // b. If isRegExp is true, then
            if is_regexp {
                // i. Let flags be ? Get(searchValue, "flags").
                let flags = search_value.as_object().get(vm, &NAMES.flags)?;

                // ii. Perform ? RequireObjectCoercible(flags).
                let flags_object = require_object_coercible(vm, flags)?;

                // iii. If ? ToString(flags) does not contain "g", throw a TypeError exception.
                let flags_string = flags_object.to_utf16_string(vm)?;
                if !Utf16View::of_string(&flags_string)
                    .code_units()
                    .any(|code_unit| code_unit == u16::from(b'g'))
                {
                    return vm.throw_completion(ErrorKind::TypeError, ErrorType::StringNonGlobalRegExp, &[]);
                }
            }

            // c. Let replacer be ? GetMethod(searchValue, @@replace).
            let replacer = search_value.get_method_with_cache(
                vm,
                &PropertyKey::from(vm.well_known_symbols().replace),
                vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::StringPrototypeReplaceAllReplacer),
            )?;

            // d. If replacer is not undefined, then
            if let Some(replacer) = replacer {
                if replacer.builtin() == Some(Builtin::RegExpPrototypeReplace) {
                    // OPTIMIZATION: The common case of RegExp.prototype[@@replace]
                    // NB: Unlike String.prototype.replace, this does not check that the replacer is the one of the
                    //     current realm, so the @@replace of another realm runs in this one.
                    let rx = search_value.as_object();
                    let string = this_object.to_primitive_string(vm)?;
                    return RegExpPrototype::symbol_replace_impl(vm, rx, string, replace_value);
                }
                // i. Return ? Call(replacer, searchValue, « O, replaceValue »).
                return call_function_object(vm, replacer, search_value, &[this_object, replace_value]);
            }
        }

        // 3. Let string be ? ToString(O).
        let string = this_object.to_primitive_string(vm)?;

        // 4. Let searchString be ? ToString(searchValue).
        let search_string = search_value.to_primitive_string(vm)?;

        // 5. Let functionalReplace be IsCallable(replaceValue).
        // 6. If functionalReplace is false, then
        let replace_primitive_string = if replace_value.is_function() {
            None
        } else {
            // a. Set replaceValue to ? ToString(replaceValue).
            Some(replace_value.to_primitive_string(vm)?)
        };

        Self::replace_all_string(vm, string, search_string, replace_value, replace_primitive_string)
    }

    /// Steps 7 to 16 of String.prototype.replaceAll(searchValue, replaceValue), which replace every occurrence of
    /// `search_string` in `string`: with `replace_primitive_string`, the string replaceValue converted to, unless
    /// replaceValue is a function, whose results replace them otherwise.
    // NB: Inlined into String.prototype.replaceAll, whose work for short strings is cheap enough for a call to show.
    #[inline(always)]
    pub(crate) fn replace_all_string(
        vm: &Vm,
        string: Gc<PrimitiveString>,
        search_string: Gc<PrimitiveString>,
        replace_value: Value,
        replace_primitive_string: Option<Gc<PrimitiveString>>,
    ) -> ThrowCompletionOr<Value> {
        // 7. Let searchLength be the length of searchString.
        let search_length = search_string.length_in_utf16_code_units();

        // OPTIMIZATION: An empty or single-unit replacement cannot contain a substitution pattern.
        //               Map directly into the result without collecting a list of positions.
        if search_length == 1
            && let Some(replacement) = replace_primitive_string
            && replacement.length_in_utf16_code_units() <= 1
        {
            let input = string.utf16_string_view().as_ak_view();
            let unit = search_string.code_unit_at(0);
            let result = if replacement.length_in_utf16_code_units() == 0 {
                input.remove_code_unit(unit)
            } else {
                input.replace_code_unit(unit, replacement.code_unit_at(0))
            };
            return Ok(result.map_or_else(
                || Value::from_string(string),
                |result| Value::from_utf16_string(vm, result),
            ));
        }

        // OPTIMIZATION: Each substitution of "$&" produces exactly the matched text.
        if let Some(replacement) = replace_primitive_string
            && replacement.length_in_utf16_code_units() == 2
            && replacement.utf16_string_view() == "$&"
        {
            return Ok(Value::from_string(string));
        }

        let string_view = string.utf16_string_view();
        let search_view = search_string.utf16_string_view();

        // 8. Let advanceBy be max(1, searchLength).
        // 9. Let matchPositions be a new empty List.
        // OPTIMIZATION: The empty search string matches at every boundary. Represent these positions as a
        //               range, so even a short replacement doesn't require a list larger than the input.
        let string_length = string_view.length_in_code_units();
        let mut positions = SmallVec::new();
        let count = if search_length == 0 {
            string_length + 1
        } else {
            collect_string_matches(string_view, search_view, u32::MAX, &mut positions);
            if positions.is_empty() {
                return Ok(Value::from_string(string));
            }
            positions.len()
        };
        let positions = positions.as_slice();
        let match_positions = (0..count).map(|i| if search_length == 0 { i } else { positions[i] as usize });

        if let Some(replacement) = replace_primitive_string {
            let mut replace_view = replacement.utf16_string_view();
            let substitution;
            let has_substitutions = replace_view.contains_code_unit(u16::from(b'$'));
            // OPTIMIZATION: String searches have no captures and always match the same text.
            //               Unless the template references the prefix or suffix, expand it only once.
            if has_substitutions
                && count > 1
                && !replace_view.contains_code_unit(u16::from(b'`'))
                && !replace_view.contains_code_unit(u16::from(b'\''))
            {
                let matched = TemplateMatch {
                    start: 0,
                    end: search_length,
                    capture_slots: &[],
                };
                substitution = replace_with_template(vm, search_view, replace_view, core::iter::once(matched))?;
                replace_view = Utf16View::of_string(&substitution);
            } else if has_substitutions {
                let matches = match_positions.map(|position| TemplateMatch {
                    start: position,
                    end: position + search_length,
                    capture_slots: &[],
                });
                return Ok(Value::from_utf16_string(
                    vm,
                    replace_with_template(vm, string_view, replace_view, matches)?,
                ));
            }

            if search_view == replace_view {
                return Ok(Value::from_string(string));
            }
            let preserved_length = string_length - count * search_length;
            let added_length = checked_js_string_length_product(
                vm,
                replace_view.length_in_code_units(),
                count,
                ErrorType::StringSizeMustNotOverflow,
            )?;
            let length =
                checked_js_string_length_sum(vm, preserved_length, added_length, ErrorType::StringSizeMustNotOverflow)?;
            if length == 0 {
                return Ok(Value::from_string(vm.empty_string()));
            }
            if count == 1 {
                let position = positions.first().copied().unwrap_or(0) as usize;
                let preceding = string_view.substring_view(0, position);
                let following_start = position + search_length;
                let following = string_view.substring_view(following_start, string_length - following_start);
                return Ok(Value::from_string(PrimitiveString::create_from_views(
                    vm,
                    &[preceding, replace_view, following],
                )));
            }
            if search_length == 0 {
                let result = string_view
                    .as_ak_view()
                    .insert_at_code_unit_boundaries(replace_view.as_ak_view());
                return Ok(Value::from_utf16_string(vm, result));
            }
            if let (Utf16View::Ascii(input), Utf16View::Ascii(replacement)) = (string_view, replace_view) {
                let result = replace_ascii_matches(input, search_length, replacement, match_positions, length);
                return Ok(Value::from_utf16_string(vm, result));
            }
            let mut result =
                if matches!(string_view, Utf16View::Utf16(_)) || matches!(replace_view, Utf16View::Utf16(_)) {
                    Utf16StringBuilder::with_utf16_capacity(length)
                } else {
                    Utf16StringBuilder::with_capacity(length)
                };
            let mut end_of_last_match = 0;
            for position in match_positions {
                result.append(string_view.substring_view(end_of_last_match, position - end_of_last_match));
                result.append(replace_view);
                end_of_last_match = position + search_length;
            }
            result.append(string_view.substring_view(end_of_last_match, string_length - end_of_last_match));
            return Ok(Value::from_string(PrimitiveString::create_from_builder(vm, result)));
        }

        let string_data = string.utf16_string();
        let string_view = Utf16View::of_string(&string_data);

        // 12. Let endOfLastMatch be 0.
        let mut end_of_last_match = 0;

        // 13. Let result be the empty String.
        let mut result = Utf16StringBuilder::new();

        // 14. For each element p of matchPositions, do
        for position in match_positions {
            // a. Let preserved be the substring of string from endOfLastMatch to p.
            let preserved = string_view.substring_view(end_of_last_match, position - end_of_last_match);

            // b. If functionalReplace is true, then
            // i. Let replacement be ? ToString(? Call(replaceValue, undefined, « searchString, 𝔽(p), string »)).
            let replacement = call(
                vm,
                replace_value,
                Value::UNDEFINED,
                &[
                    Value::from_string(search_string),
                    Value::from_f64(position as f64),
                    Value::from_string(string),
                ],
            )?
            .to_utf16_string(vm)?;

            // d. Set result to the string-concatenation of result, preserved, and replacement.
            append_replacement_part(vm, &mut result, preserved)?;
            append_replacement_part(vm, &mut result, Utf16View::of_string(&replacement))?;

            // e. Set endOfLastMatch to p + searchLength.
            end_of_last_match = position + search_length;
        }

        let string_length = string_view.length_in_code_units();

        // 15. If endOfLastMatch < the length of string, then
        if end_of_last_match < string_length {
            // a. Set result to the string-concatenation of result and the substring of string from endOfLastMatch.
            let tail = string_view.substring_view(end_of_last_match, string_length - end_of_last_match);
            append_replacement_part(vm, &mut result, tail)?;
        }

        // 16. Return result.
        Ok(Value::from_string(PrimitiveString::create_from_builder(vm, result)))
    }

    // 22.1.3.21 String.prototype.search ( regexp ), https://tc39.es/ecma262/#sec-string.prototype.search
    fn search(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");
        let regexp = vm.argument(0);

        // OPTIMIZATION: Where the steps would call the builtin @@search of the realm with a string, take its steps here,
        //               and go on in a frame of it where they cannot finish here.
        if vm.this_value().is_string()
            && let Some(typed_regexp) = regexp_to_match_with(vm, realm, regexp, "")?
        {
            let string = vm.this_value().as_string();
            return RegExpPrototype::symbol_search_fast_path(vm, typed_regexp, string).or_else(|hand_over| {
                hand_over.take_in_frame_of(
                    vm,
                    realm,
                    vm.well_known_symbols().search,
                    typed_regexp.upcast(),
                    string,
                    RegExpPrototype::symbol_search_steps,
                )
            });
        }

        // 1. Let O be ? RequireObjectCoercible(this value).
        let this_object = require_object_coercible(vm, vm.this_value())?;

        // 2. If regexp is an Object, then
        if regexp.is_object() {
            // a. Let searcher be ? GetMethod(regexp, @@search).
            let searcher = regexp.get_method_with_cache(
                vm,
                &PropertyKey::from(vm.well_known_symbols().search),
                vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::StringPrototypeSearchSearcher),
            )?;

            // b. If searcher is not undefined, then
            if let Some(searcher) = searcher {
                // i. Return ? Call(searcher, regexp, « O »).
                return call_function_object(vm, searcher, regexp, &[this_object]);
            }
        }

        // 3. Let string be ? ToString(O).
        let string = this_object.to_primitive_string(vm)?;

        // 4. Let rx be ? RegExpCreate(regexp, undefined).
        let rx = regexp_create(vm, regexp, Value::UNDEFINED)?;

        // 5. Return ? Invoke(rx, @@search, « string »).
        Value::from_object(rx).invoke(
            vm,
            &PropertyKey::from(vm.well_known_symbols().search),
            &[Value::from_string(string)],
        )
    }

    // 22.1.3.22 String.prototype.slice ( start, end ), https://tc39.es/ecma262/#sec-string.prototype.slice
    fn slice(vm: &Vm) -> ThrowCompletionOr<Value> {
        let start = vm.argument(0);
        let end = vm.argument(1);

        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 4. Let intStart be ? ToIntegerOrInfinity(start).
        let int_start = to_string_index(vm, start)?;

        // 8. If end is undefined, let intEnd be len; else let intEnd be ? ToIntegerOrInfinity(end).
        let int_end = if end.is_undefined() {
            i32::MAX
        } else {
            to_string_index(vm, end)?
        };

        Ok(Self::slice_string(vm, string, int_start, int_end))
    }

    /// `S.slice(intStart, intEnd)` of the string `S` and integral indices, which runs no code.
    pub fn slice_string(vm: &Vm, string: Gc<PrimitiveString>, int_start: i32, int_end: i32) -> Value {
        // 3. Let len be the length of S.
        let string_length = string.length_in_utf16_code_units();

        // 5-7, 9-11. Count negative indices from the end of the string and clamp to [0, len].
        let from = relative_string_index(int_start, string_length);
        let to = relative_string_index(int_end, string_length);

        // 12. If from ≥ to, return the empty String.
        if from >= to {
            return Value::from_string(vm.empty_string());
        }

        // 13. Return the substring of S from from to to.
        substring_value(vm, string, from, to - from)
    }

    // 22.1.3.23 String.prototype.split ( separator, limit ), https://tc39.es/ecma262/#sec-string.prototype.split
    fn split(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");
        let separator_argument = vm.argument(0);
        let limit_argument = vm.argument(1);

        // 1. Let thisValue be the this value.
        let this_value = vm.this_value();

        // 2. Perform ? RequireObjectCoercible(thisValue).
        require_object_coercible(vm, this_value)?;

        // 3. If separator is an Object, then
        if separator_argument.is_object() {
            // OPTIMIZATION: GetMethod finds the builtin @@split of the realm, which the common case below calls.
            if let Some(typed_regexp) = RegExpPrototype::unmodified_regexp(vm, realm, separator_argument) {
                let string = this_value.to_primitive_string(vm)?;
                return RegExpPrototype::symbol_split_impl(vm, typed_regexp.upcast(), string, limit_argument);
            }

            // a. Let splitter be ? GetMethod(separator, @@split).
            let splitter = separator_argument.get_method_with_cache(
                vm,
                &PropertyKey::from(vm.well_known_symbols().split),
                vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::StringPrototypeSplitSplitter),
            )?;
            // b. If splitter is not undefined, then
            if let Some(splitter) = splitter {
                if splitter.builtin() == Some(Builtin::RegExpPrototypeSplit) && splitter.realm() == vm.current_realm() {
                    // OPTIMIZATION: The common case of RegExp.prototype[@@split]
                    let rx = separator_argument.as_object();
                    let string = this_value.to_primitive_string(vm)?;
                    return RegExpPrototype::symbol_split_impl(vm, rx, string, limit_argument);
                }
                // i. Return ? Call(splitter, separator, « thisValue, limit »).
                return call_function_object(vm, splitter, separator_argument, &[this_value, limit_argument]);
            }
        }

        // 4. Let str be ? ToString(thisValue).
        let string = this_value.to_primitive_string(vm)?;

        // 5. If limit is undefined, let lim be 232 - 1; else let lim be ℝ(? ToUint32(limit)).
        let mut limit = u32::MAX;
        if !limit_argument.is_undefined() {
            limit = limit_argument.to_u32(vm)?;
        }

        // 6. Let separatorStr be ? ToString(separator).
        let separator = separator_argument.to_primitive_string(vm)?;

        // NB: Step 8 asks whether separator is undefined.
        let separator = (!separator_argument.is_undefined()).then_some(separator);
        Ok(Self::split_string(vm, realm, string, separator, limit))
    }

    /// OPTIMIZATION: String.prototype.split(separator, limit) of a string for JIT code, where it runs no code and throws
    ///               nothing: for a limit that is undefined or a number, of a string separator or of a RegExp object
    ///               whose @@split it finds and runs without running code. None otherwise.
    #[cfg(feature = "jit")]
    pub(crate) fn split_running_no_code(
        vm: &Vm,
        string: Gc<PrimitiveString>,
        separator: Value,
        limit: Value,
    ) -> Option<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");
        if separator.is_string() {
            if !limit.is_undefined() && !limit.is_number() {
                return None;
            }
            let limit = if limit.is_undefined() {
                u32::MAX
            } else {
                limit.to_u32(vm).must()
            };
            return Some(Self::split_string(
                vm,
                realm,
                string,
                Some(separator.as_string()),
                limit,
            ));
        }
        let regexp = RegExpPrototype::known_unmodified_regexp(realm, separator)?;
        RegExpPrototype::symbol_split_running_no_code(vm, realm, regexp, string, limit)
            .ok()
            .flatten()
    }

    /// Steps 7 to 18 of String.prototype.split(separator, limit), which split `string` at the occurrences of
    /// `separator`, the string separator converted to, or `None` if it is undefined, into an array of the realm with at
    /// most `limit` elements.
    // NB: Inlined into String.prototype.split, whose work for short strings is cheap enough for a call to show.
    #[inline(always)]
    pub(crate) fn split_string(
        vm: &Vm,
        realm: Gc<Realm>,
        string: Gc<PrimitiveString>,
        separator: Option<Gc<PrimitiveString>>,
        limit: u32,
    ) -> Value {
        let array_from = |values: &[Value]| {
            Value::from_object(Array::create_with_elements(vm, realm, |defer_gc| {
                NewElements::packed(vm, defer_gc, &[values])
            }))
        };

        // 7. If lim = 0, then
        if limit == 0 {
            // a. Return CreateArrayFromList(« »).
            return array_from(&[]);
        }

        let string_length = string.length_in_utf16_code_units();

        // 8. If separator is undefined, then
        let Some(separator) = separator else {
            // a. Return CreateArrayFromList(« S »).
            return array_from(&[Value::from_string(string)]);
        };

        // 9. Let separatorLength be the length of separatorStr.
        let separator_length = separator.length_in_utf16_code_units();

        // 10. If separatorLength = 0, then
        if separator_length == 0 {
            // a. Let strLen be the length of str.
            // NB: Declared above
            // b. Let outLen be the result of clamping lim between 0 and strLen.
            let out_length = (limit as usize).min(string_length);
            // c. Let head be the substring of str from 0 to outLen.
            // d. Let codeUnits be a List consisting of the sequence of code units that are the elements of head.
            // e. Return CreateArrayFromList(codeUnits).
            // OPTIMIZATION: The number of elements is already known. Fill the array directly, reusing the VM's
            //               character strings for Latin-1. The view stays valid while collections are deferred.
            return Value::from_object(Array::create_with_elements(vm, realm, |defer_gc| {
                let head = string.utf16_string_view().substring_view(0, out_length);
                NewElements::from_code_units(vm, defer_gc, head)
            }));
        }

        // 11. If str is the empty String, return CreateArrayFromList(« str »).
        if string_length == 0 {
            return array_from(&[Value::from_string(string)]);
        }

        // 12. Let substrings be a new empty List.
        // OPTIMIZATION: Keep just the end offsets until we know the exact length of the result array.
        let mut ends = SmallVec::new();

        // 13. Let searchStart be 0.
        let mut search_start = 0;

        // 14. Let matchIndex be StringIndexOf(str, separatorStr, 0).
        // 15. Repeat, while matchIndex is not not-found
        // a. Let substring be the substring of str from searchStart to matchIndex.
        // b. Append substring to substrings.
        // c. If the number of elements in substrings is lim, return CreateArrayFromList(substrings).
        // d. Set searchStart to matchIndex + separatorLength.
        // e. Set matchIndex to StringIndexOf(str, separatorStr, searchStart).
        collect_string_matches(
            string.utf16_string_view(),
            separator.utf16_string_view(),
            limit,
            &mut ends,
        );

        // 16. Let substring be the substring of str from searchStart.
        // 17. Append substring to substrings.
        if ends.is_empty() {
            return array_from(&[Value::from_string(string)]);
        }
        if ends.len() < limit as usize {
            ends.push(string_length as u32);
        }

        // 18. Return CreateArrayFromList(substrings).
        Value::from_object(Array::create_with_elements(vm, realm, |defer_gc| {
            let string_view = string.utf16_string_view();
            let substrings = ends.iter().map(|&end| {
                let length = end as usize - search_start;
                let substring = if length == 1 {
                    PrimitiveString::create_from_code_unit(vm, string_view.code_unit_at(search_start))
                } else {
                    PrimitiveString::create_from_substring(vm, string, search_start, length)
                };
                search_start = end as usize + separator_length;
                Value::from_string(substring)
            });
            NewElements::from_values(vm, defer_gc, substrings)
        }))
    }

    // 22.1.3.24 String.prototype.startsWith ( searchString [ , position ] ), https://tc39.es/ecma262/#sec-string.prototype.startswith
    fn starts_with(vm: &Vm) -> ThrowCompletionOr<Value> {
        let search_string_value = vm.argument(0);
        let position = vm.argument(1);

        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 3. Let isRegExp be ? IsRegExp(searchString).
        // 4. If isRegExp is true, throw a TypeError exception.
        // 5. Let searchStr be ? ToString(searchString).
        let search_string = search_string_that_is_no_regexp(vm, search_string_value)?;

        // 7. If position is undefined, let pos be 0; else let pos be ? ToIntegerOrInfinity(position).
        let position = to_string_index(vm, position)?;

        Ok(Value::from_bool(Self::starts_with_string(
            string,
            search_string,
            position,
        )))
    }

    /// `S.startsWith(searchStr, pos)` of the string `S`, a string `searchStr` and an integral `pos`,
    /// which runs no code.
    #[inline]
    pub fn starts_with_string(string: Gc<PrimitiveString>, search_string: Gc<PrimitiveString>, position: i32) -> bool {
        // 6. Let len be the length of S.
        let string_length = string.length_in_utf16_code_units();

        // 8. Let start be the result of clamping pos between 0 and len.
        let start = clamp_to_index(position, string_length);

        // 9. Let searchLength be the length of searchStr.
        let search_length = search_string.length_in_utf16_code_units();

        // 10. If searchLength = 0, return true.
        if search_length == 0 {
            return true;
        }

        // 11. Let end be start + searchLength.
        let end = start + search_length;

        // 12. If end > len, return false.
        if end > string_length {
            return false;
        }

        // 13. Let substring be the substring of S from start to end.
        // 14. If substring is searchStr, return true.
        // 15. Return false.
        string.substring_equals(start, &search_string)
    }

    // 22.1.3.25 String.prototype.substring ( start, end ), https://tc39.es/ecma262/#sec-string.prototype.substring
    fn substring(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 4. Let intStart be ? ToIntegerOrInfinity(start).
        let start = to_string_index(vm, vm.argument(0))?;

        // 5. If end is undefined, let intEnd be len; else let intEnd be ? ToIntegerOrInfinity(end).
        // NB: i32::MAX clamps to len too.
        let end = if vm.argument(1).is_undefined() {
            i32::MAX
        } else {
            to_string_index(vm, vm.argument(1))?
        };

        Ok(Self::substring_string(vm, string, start, end))
    }

    /// `S.substring(intStart, intEnd)` of the string `S` and integral `intStart` and `intEnd`, which runs no code.
    pub fn substring_string(vm: &Vm, string: Gc<PrimitiveString>, start: i32, end: i32) -> Value {
        // 3. Let len be the length of S.
        let string_length = string.length_in_utf16_code_units();

        // 6. Let finalStart be the result of clamping intStart between 0 and len.
        let final_start = clamp_to_index(start, string_length);

        // 7. Let finalEnd be the result of clamping intEnd between 0 and len.
        let final_end = clamp_to_index(end, string_length);

        // 8. Let from be min(finalStart, finalEnd).
        let from = final_start.min(final_end);

        // 9. Let to be max(finalStart, finalEnd).
        let to = final_start.max(final_end);

        // 10. Return the substring of S from from to to.
        substring_value(vm, string, from, to - from)
    }

    // 22.1.3.26 String.prototype.toLocaleLowerCase ( [ reserved1 [ , reserved2 ] ] ), https://tc39.es/ecma262/#sec-string.prototype.tolocalelowercase
    // 20.1.2 String.prototype.toLocaleLowerCase ( [ locales ] ), https://tc39.es/ecma402/#sup-string.prototype.tolocalelowercase
    fn to_locale_lowercase(vm: &Vm) -> ThrowCompletionOr<Value> {
        let locales = vm.argument(0);

        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 3. Return ? TransformCase(S, locales, lower).
        transform_case_string(vm, string, locales, TargetCase::Lower)
    }

    // 22.1.3.27 String.prototype.toLocaleUpperCase ( [ reserved1 [ , reserved2 ] ] ), https://tc39.es/ecma262/#sec-string.prototype.tolocaleuppercase
    // 20.1.3 String.prototype.toLocaleUpperCase ( [ locales ] ), https://tc39.es/ecma402/#sup-string.prototype.tolocaleuppercase
    fn to_locale_uppercase(vm: &Vm) -> ThrowCompletionOr<Value> {
        let locales = vm.argument(0);

        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 3. Return ? TransformCase(S, locales, upper).
        transform_case_string(vm, string, locales, TargetCase::Upper)
    }

    // 22.1.3.28 String.prototype.toLowerCase ( ), https://tc39.es/ecma262/#sec-string.prototype.tolowercase
    fn to_lowercase(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        // 3. Let sText be StringToCodePoints(S).
        let string = primitive_string_from(vm)?;

        // 4. Let lowerText be the result of toLowercase(sText), according to the Unicode Default Case Conversion algorithm.
        // 5. Let L be CodePointsToString(lowerText).
        // 6. Return L.
        Self::to_lowercase_string(vm, string)
    }

    // 22.1.3.29 String.prototype.toString ( ), https://tc39.es/ecma262/#sec-string.prototype.tostring
    fn to_string(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Return ? thisStringValue(this value).
        Ok(Value::from_string(this_string_value(vm, vm.this_value())?))
    }

    // 22.1.3.30 String.prototype.toUpperCase ( ), https://tc39.es/ecma262/#sec-string.prototype.touppercase
    fn to_uppercase(vm: &Vm) -> ThrowCompletionOr<Value> {
        // This method interprets a String value as a sequence of UTF-16 encoded code points, as described in 6.1.4.
        // It behaves in exactly the same way as String.prototype.toLowerCase, except that the String is mapped using the toUppercase algorithm of the Unicode Default Case Conversion.
        let string = primitive_string_from(vm)?;
        Self::to_uppercase_string(vm, string)
    }

    // 22.1.3.31 String.prototype.toWellFormed ( ), https://tc39.es/ecma262/#sec-string.prototype.towellformed
    fn to_well_formed(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        Ok(Self::to_well_formed_string(vm, string))
    }

    pub(crate) fn to_well_formed_string(vm: &Vm, string: Gc<PrimitiveString>) -> Value {
        // 3. Let strLen be the length of S.
        // 4. Let k be 0.
        // 5. Let result be the empty String.
        // 6. Repeat, while k < strLen,
        //     a. Let cp be CodePointAt(S, k).
        //     b. If cp.[[IsUnpairedSurrogate]] is true, then
        //         i. Set result to the string-concatenation of result and 0xFFFD (REPLACEMENT CHARACTER).
        //     c. Else,
        //         i. Set result to the string-concatenation of result and UTF16EncodeCodePoint(cp.[[CodePoint]]).
        //     d. Set k to k + cp.[[CodeUnitCount]].
        // OPTIMIZATION: Keep valid strings, including deferred substrings, in place.
        // OPTIMIZATION: Repair the pattern once unless two neighboring copies form a pair.
        let source = repeated_code_point_pattern(&string).unwrap_or(string);
        let Some(replacement) = source.utf16_string_view().as_ak_view().replace_unpaired_surrogates() else {
            return Value::from_string(string);
        };
        let result = PrimitiveString::create(vm, replacement);
        if source.as_ptr() == string.as_ptr() {
            return Value::from_string(result);
        }
        let count = string.length_in_utf16_code_units() / source.length_in_utf16_code_units();
        Value::from_string(PrimitiveString::create_repeated(vm, result, count))
    }

    // 22.1.3.32 String.prototype.trim ( ), https://tc39.es/ecma262/#sec-string.prototype.trim
    fn trim(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? TrimString(S, start+end).
        trim_string(vm, vm.this_value(), TrimMode::Both)
    }

    // 22.1.3.33 String.prototype.trimEnd ( ), https://tc39.es/ecma262/#sec-string.prototype.trimend
    fn trim_end(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? TrimString(S, end).
        trim_string(vm, vm.this_value(), TrimMode::Right)
    }

    // 22.1.3.34 String.prototype.trimStart ( ), https://tc39.es/ecma262/#sec-string.prototype.trimstart
    fn trim_start(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? TrimString(S, start).
        trim_string(vm, vm.this_value(), TrimMode::Left)
    }

    // 22.1.3.35 String.prototype.valueOf ( ), https://tc39.es/ecma262/#sec-string.prototype.valueof
    fn value_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        Ok(Value::from_string(this_string_value(vm, vm.this_value())?))
    }

    // 22.1.3.36 String.prototype [ @@iterator ] ( ), https://tc39.es/ecma262/#sec-string.prototype-@@iterator
    fn symbol_iterator(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");

        // 1. Let O be ? RequireObjectCoercible(this value).
        let this_object = require_object_coercible(vm, vm.this_value())?;

        // 2. Let s be ? ToString(O).
        let string = this_object.to_primitive_string(vm)?;

        // 3. Let closure be a new Abstract Closure with no parameters that captures s and performs the following steps when called:
        //     ...
        // 4. Return CreateIteratorFromClosure(closure, "%StringIteratorPrototype%", %StringIteratorPrototype%).
        Ok(Value::from_object(
            StringIterator::create(vm, realm, string).upcast::<Object>(),
        ))
    }

    // B.2.2.1 String.prototype.substr ( start, length ), https://tc39.es/ecma262/#sec-string.prototype.substr
    fn substr(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? RequireObjectCoercible(this value).
        // 2. Let S be ? ToString(O).
        let string = primitive_string_from(vm)?;

        // 4. Let intStart be ? ToIntegerOrInfinity(start).
        let int_start = to_string_index(vm, vm.argument(0))?;

        // NB: Steps 5 to 7 run no code, so step 8 runs first.
        // 8. If length is undefined, let intLength be size; otherwise let intLength be ? ToIntegerOrInfinity(length).
        let length = vm.argument(1);
        let int_length = if length.is_undefined() {
            // NB: Like an omitted end in slice, this clamps to the string length.
            i32::MAX
        } else {
            to_string_index(vm, length)?
        };

        Ok(Self::substr_string(vm, string, int_start, int_length))
    }

    /// Compute substr with integral indices after all argument conversions.
    pub fn substr_string(vm: &Vm, string: Gc<PrimitiveString>, int_start: i32, int_length: i32) -> Value {
        // 3. Let size be the length of S.
        let size = string.length_in_utf16_code_units();

        // 5. If intStart is -∞, set intStart to 0.
        // 6. Else if intStart < 0, set intStart to max(size + intStart, 0).
        // 7. Else, set intStart to min(intStart, size).
        let int_start = relative_string_index(int_start, size);

        // 9. Set intLength to the result of clamping intLength between 0 and size.
        let int_length = clamp_to_index(int_length, size);

        // 10. Let intEnd be min(intStart + intLength, size).
        let int_end = (int_start + int_length).min(size);

        if int_start == int_end {
            return Value::from_string(vm.empty_string());
        }

        // 11. Return the substring of S from intStart to intEnd.
        substring_value(vm, string, int_start, int_end - int_start)
    }

    // B.2.2.2 String.prototype.anchor ( name ), https://tc39.es/ecma262/#sec-string.prototype.anchor
    fn anchor(vm: &Vm) -> ThrowCompletionOr<Value> {
        let name = vm.argument(0);

        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "a", "name", name).
        create_html!(vm, vm.this_value(), "a", "name", name)
    }

    // B.2.2.3 String.prototype.big ( ), https://tc39.es/ecma262/#sec-string.prototype.big
    fn big(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "big", "", "").
        create_html!(vm, vm.this_value(), "big")
    }

    // B.2.2.4 String.prototype.blink ( ), https://tc39.es/ecma262/#sec-string.prototype.blink
    fn blink(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "blink", "", "").
        create_html!(vm, vm.this_value(), "blink")
    }

    // B.2.2.5 String.prototype.bold ( ), https://tc39.es/ecma262/#sec-string.prototype.bold
    fn bold(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "b", "", "").
        create_html!(vm, vm.this_value(), "b")
    }

    // B.2.2.6 String.prototype.fixed ( ), https://tc39.es/ecma262/#sec-string.prototype.fixed
    fn fixed(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "tt", "", "").
        create_html!(vm, vm.this_value(), "tt")
    }

    // B.2.2.7 String.prototype.fontcolor ( color ), https://tc39.es/ecma262/#sec-string.prototype.fontcolor
    fn fontcolor(vm: &Vm) -> ThrowCompletionOr<Value> {
        let color = vm.argument(0);

        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "font", "color", color).
        create_html!(vm, vm.this_value(), "font", "color", color)
    }

    // B.2.2.8 String.prototype.fontsize ( size ), https://tc39.es/ecma262/#sec-string.prototype.fontsize
    fn fontsize(vm: &Vm) -> ThrowCompletionOr<Value> {
        let size = vm.argument(0);

        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "font", "size", size).
        create_html!(vm, vm.this_value(), "font", "size", size)
    }

    // B.2.2.9 String.prototype.italics ( ), https://tc39.es/ecma262/#sec-string.prototype.italics
    fn italics(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "i", "", "").
        create_html!(vm, vm.this_value(), "i")
    }

    // B.2.2.10 String.prototype.link ( url ), https://tc39.es/ecma262/#sec-string.prototype.link
    fn link(vm: &Vm) -> ThrowCompletionOr<Value> {
        let url = vm.argument(0);

        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "a", "href", url).
        create_html!(vm, vm.this_value(), "a", "href", url)
    }

    // B.2.2.11 String.prototype.small ( ), https://tc39.es/ecma262/#sec-string.prototype.small
    fn small(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "small", "", "").
        create_html!(vm, vm.this_value(), "small")
    }

    // B.2.2.12 String.prototype.strike ( ), https://tc39.es/ecma262/#sec-string.prototype.strike
    fn strike(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "strike", "", "").
        create_html!(vm, vm.this_value(), "strike")
    }

    // B.2.2.13 String.prototype.sub ( ), https://tc39.es/ecma262/#sec-string.prototype.sub
    fn sub(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "sub", "", "").
        create_html!(vm, vm.this_value(), "sub")
    }

    // B.2.2.14 String.prototype.sup ( ), https://tc39.es/ecma262/#sec-string.prototype.sup
    fn sup(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let S be the this value.
        // 2. Return ? CreateHTML(S, "sup", "", "").
        create_html!(vm, vm.this_value(), "sup")
    }
}

// thisStringValue ( value ), https://tc39.es/ecma262/#thisstringvalue
fn this_string_value(vm: &Vm, value: Value) -> ThrowCompletionOr<Gc<PrimitiveString>> {
    // 1. If value is a String, return value.
    if value.is_string() {
        return Ok(value.as_string());
    }

    // 2. If value is an Object and value has a [[StringData]] internal slot, then
    if value.is_object()
        && let Some(string) = value.as_object().downcast::<StringObject>()
    {
        // a. Let s be value.[[StringData]].
        // b. Assert: s is a String.
        // c. Return s.
        return Ok(string.primitive_string());
    }

    // 3. Throw a TypeError exception.
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"String"])
}

#[rustfmt::skip]
const ASCII_COLLATION_PRIMARY_WEIGHTS: [u8; 128] = [
    0,  0,  0,  0,  0,  0,  0,  0,  0,  1,  2,  3,  4,  5,  0,  0,
    0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,
    6, 12, 16, 28, 38, 29, 27, 15, 17, 18, 24, 32,  9,  8, 14, 25,
   39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 11, 10, 33, 34, 35, 13,
   23, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63,
   64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 19, 26, 20, 31,  7,
   30, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63,
   64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 21, 36, 22, 37,  0,
];

#[rustfmt::skip]
const ASCII_COLLATION_TERTIARY_WEIGHTS: [u8; 128] = [
    0,  0,  0,  0,  0,  0,  0,  0,  0,  1,  1,  1,  1,  1,  0,  0,
    0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,
    1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,
    1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,
    1,  2,  2,  2,  2,  2,  2,  2,  2,  2,  2,  2,  2,  2,  2,  2,
    2,  2,  2,  2,  2,  2,  2,  2,  2,  2,  2,  1,  1,  1,  1,  1,
    1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,
    1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  1,  0,
];

// OPTIMIZATION: Skip equal blocks before looking up individual collation weights. Once the first
//               case difference is known, later case differences cannot change the result.
#[inline(never)]
fn equal_ascii_prefix_length<const IGNORE_CASE: bool>(a: &[u8], b: &[u8]) -> usize {
    let blocks = a.as_chunks::<64>().0.iter().zip(b.as_chunks::<64>().0);
    blocks
        .take_while(|(left, right)| {
            if IGNORE_CASE {
                ak::Utf16View::Latin1(*left).equals_ignoring_ascii_case(ak::Utf16View::Latin1(*right))
            } else {
                left == right
            }
        })
        .count()
        * 64
}

#[inline(always)]
fn try_fast_ascii_string_compare(a: &[u8], b: &[u8]) -> Option<i32> {
    let length = a.len().min(b.len());
    let ordering = |less: bool| if less { -1 } else { 1 };
    let mut tertiary_result = 0;

    let mut i = if length >= 64 && a[0] == b[0] {
        equal_ascii_prefix_length::<false>(a, b)
    } else {
        0
    };
    while i < length {
        let a_character = a[i];
        let b_character = b[i];
        i += 1;
        if a_character != b_character {
            let a_primary_weight = ASCII_COLLATION_PRIMARY_WEIGHTS[usize::from(a_character)];
            // We bail for control characters so that we don't have to compare secondary weights.
            if a_primary_weight == 0 {
                return None;
            }
            let b_primary_weight = ASCII_COLLATION_PRIMARY_WEIGHTS[usize::from(b_character)];
            if b_primary_weight == 0 {
                return None;
            }
            if a_primary_weight != b_primary_weight {
                return Some(ordering(a_primary_weight < b_primary_weight));
            }
            if tertiary_result == 0 {
                let a_tertiary_weight = ASCII_COLLATION_TERTIARY_WEIGHTS[usize::from(a_character)];
                let b_tertiary_weight = ASCII_COLLATION_TERTIARY_WEIGHTS[usize::from(b_character)];
                if a_tertiary_weight != b_tertiary_weight {
                    tertiary_result = ordering(a_tertiary_weight < b_tertiary_weight);
                    if length - i >= 64 {
                        i += equal_ascii_prefix_length::<true>(&a[i..], &b[i..]);
                    }
                }
            }
        }
    }

    let longer = if a.len() > b.len() { a } else { b };
    for &character in &longer[length..] {
        if ASCII_COLLATION_PRIMARY_WEIGHTS[usize::from(character)] != 0 {
            return Some(ordering(a.len() < b.len()));
        }
    }

    Some(tertiary_result)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PadPlacement {
    Start,
    End,
}

// 22.1.3.17.1 StringPad ( O, maxLength, fillString, placement ), https://tc39.es/ecma262/#sec-stringpad
pub(crate) fn pad_string(
    vm: &Vm,
    string: Gc<PrimitiveString>,
    max_length: Value,
    fill_string: Value,
    placement: PadPlacement,
) -> ThrowCompletionOr<Value> {
    // 1. Let S be ? ToString(O).

    // 2. Let intMaxLength be ℝ(? ToLength(maxLength)).
    let int_max_length = max_length.to_length(vm)?;

    // 3. Let stringLength be the length of S.
    let string_length = string.length_in_utf16_code_units() as u64;

    // 4. If intMaxLength ≤ stringLength, return S.
    if int_max_length <= string_length {
        return Ok(Value::from_string(string));
    }

    // 5. If fillString is undefined, let filler be the String value consisting solely of the code unit 0x0020 (SPACE).
    let filler = if fill_string.is_undefined() {
        vm.single_latin1_character_string(b' ')
    } else {
        // 6. Else, let filler be ? ToString(fillString).
        fill_string.to_primitive_string(vm)?
    };

    // 7. If filler is the empty String, return S.
    if filler.is_empty() {
        return Ok(Value::from_string(string));
    }

    // 8. Let fillLen be intMaxLength - stringLength.
    if int_max_length > max_js_string_length() as u64 {
        return vm.throw_completion(ErrorKind::RangeError, ErrorType::StringSizeMustNotOverflow, &[]);
    }
    let fill_length = (int_max_length - string_length) as usize;

    let filler = filler.utf16_string_view();
    let string = string.utf16_string_view();
    let filler_length = filler.length_in_code_units();
    if fill_length <= filler_length {
        let padding = filler.substring_view(0, fill_length);
        let parts = match placement {
            PadPlacement::Start => [padding, string],
            PadPlacement::End => [string, padding],
        };
        return Ok(Value::from_string(PrimitiveString::create_from_views(vm, &parts)));
    }

    let mut builder = if matches!(string, Utf16View::Utf16(_)) || matches!(filler, Utf16View::Utf16(_)) {
        Utf16StringBuilder::with_utf16_capacity(int_max_length as usize)
    } else {
        Utf16StringBuilder::with_capacity(int_max_length as usize)
    };
    if placement == PadPlacement::End {
        builder.append(string);
    }

    // 9. Let truncatedStringFiller be the String value consisting of repeated concatenations of filler truncated to length fillLen.
    if let Utf16View::Ascii([unit]) = filler {
        builder.append_repeated_ascii(*unit, fill_length);
    } else {
        builder.append_repeated(filler, fill_length / filler_length);
        builder.append(filler.substring_view(0, fill_length % filler_length));
    }

    // 10. If placement is start, return the string-concatenation of truncatedStringFiller and S.
    // 11. Else, return the string-concatenation of S and truncatedStringFiller.
    if placement == PadPlacement::Start {
        builder.append(string);
    }
    Ok(Value::from_string(PrimitiveString::create_from_builder(vm, builder)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetCase {
    Lower,
    Upper,
}

/// A repeated sequence of code units repeats the same code points unless two copies form a surrogate pair.
fn repeated_code_point_pattern(string: &PrimitiveString) -> Option<Gc<PrimitiveString>> {
    string.repeated_pattern().filter(|pattern| {
        !matches!(pattern.utf16_string_view(), Utf16View::Utf16([first, .., last])
            if is_utf16_low_surrogate(*first) && is_utf16_high_surrogate(*last))
    })
}

/// The characters on which ICU's locale-sensitive rules can differ from default casing.
/// Each test looks for a necessary character, leaving the surrounding context to ICU.
fn requires_tailored_casing(view: Utf16View<'_>, language: &[u8], target: TargetCase) -> bool {
    match (language, target) {
        // NB: Removing a combining dot above also requires a preceding capital I.
        (b"tr" | b"az", TargetCase::Lower) => {
            view.contains_code_unit(u16::from(b'I')) || view.contains_code_unit(0x0130)
        }
        (b"tr" | b"az", TargetCase::Upper) => view.contains_code_unit(u16::from(b'i')),
        (b"lt", TargetCase::Upper) => view.contains_code_unit(0x0307),
        (b"lt", TargetCase::Lower) => {
            !view.has_ascii_storage()
                && view.as_ak_view().contains_matching_code_unit(|unit| {
                    (unit.wrapping_sub(0x0049) < 2)
                        | (unit.wrapping_sub(0x00cc) < 2)
                        | (unit == 0x0128)
                        | (unit == 0x012e)
                })
        }
        (b"hy", TargetCase::Upper) => view.contains_code_unit(0x0587),
        (b"el", TargetCase::Upper) => {
            matches!(view, Utf16View::Utf16(_))
                && view.as_ak_view().contains_matching_code_unit(|unit| {
                    (unit.wrapping_sub(0x0370) < 0x90) | (unit >> 8 == 0x1f) | (unit == 0x2126)
                })
        }
        _ => false,
    }
}

// 20.1.2.1 TransformCase ( S, locales, targetCase ), https://tc39.es/ecma402/#sec-transform-case
pub(crate) fn transform_case_string(
    vm: &Vm,
    string: Gc<PrimitiveString>,
    locales: Value,
    target_case: TargetCase,
) -> ThrowCompletionOr<Value> {
    // 1. Let requestedLocales be ? CanonicalizeLocaleList(locales).
    // 2. If requestedLocales is not an empty List, then
    //     a. Let requestedLocale be requestedLocales[0].
    // 3. Else,
    //     a. Let requestedLocale be ! DefaultLocale().
    let requested_locale = if locales.is_undefined() {
        unicode_intl::default_locale()
    } else if locales.is_string()
        && let view @ Utf16View::Ascii([_, _] | [_, _, b'-', _, _]) = locales.as_string().utf16_string_view()
        && unicode_intl::is_locale_available(view)
    {
        // OPTIMIZATION: The available locale identifiers are already canonical language tags.
        locales.as_string().utf16_string()
    } else {
        canonicalize_locale_list(vm, locales)?
            .into_iter()
            .next()
            .unwrap_or_else(unicode_intl::default_locale)
    };

    // 4. Let availableLocales be an Available Locales List which includes the language tags for which the Unicode Character Database contains language-sensitive case mappings. If the implementation supports additional locale-sensitive case mappings, availableLocales should also include their corresponding language tags.
    // OPTIMIZATION: Looking up a shorter prefix cannot change the language.
    //               Check only for inputs to the language-specific rules.
    let tailored = match Utf16View::of_string(&requested_locale) {
        Utf16View::Ascii(bytes) => match bytes.split(|&byte| byte == b'-').next() {
            Some(language @ (b"az" | b"tr" | b"lt" | b"el" | b"hy")) => {
                let pattern = string.repeated_pattern().unwrap_or(string);
                requires_tailored_casing(pattern.utf16_string_view(), language, target_case)
            }
            _ => false,
        },
        _ => true,
    };
    if !tailored {
        return match target_case {
            TargetCase::Lower => StringPrototype::to_lowercase_string(vm, string),
            TargetCase::Upper => StringPrototype::to_uppercase_string(vm, string),
        };
    }

    // 5. Let match be LookupMatchingLocaleByPrefix(availableLocales, « requestedLocale »).
    let match_ = lookup_matching_locale_by_prefix(core::slice::from_ref(&requested_locale));

    // 6. If match is not undefined, let locale be match.[[locale]]; else let locale be "und".
    // NB: LibUnicode reads locale views as bytes, so keep the fallback in ASCII storage.
    let locale = match_.map_or_else(|| Utf16String::from_utf8("und"), |match_| match_.locale);
    let locale = Utf16View::of_string(&locale);

    // 7. Let codePoints be StringToCodePoints(S).
    let string = string.utf16_string_view();

    // OPTIMIZATION: The only language-sensitive mappings of ASCII text are Turkic I and i.
    //               There are no combining marks in the input, so each byte maps independently.
    if let Utf16View::Ascii(bytes) = string
        && let Utf16View::Ascii(tag) = locale
        && matches!(tag.split(|&byte| byte == b'-').next(), Some(b"az" | b"tr"))
    {
        let result = match target_case {
            TargetCase::Lower => Utf16String::from_utf16_mapping(bytes, |byte| {
                if byte == b'I' {
                    0x131
                } else {
                    u16::from(byte.to_ascii_lowercase())
                }
            }),
            TargetCase::Upper => Utf16String::from_utf16_mapping(bytes, |byte| {
                if byte == b'i' {
                    0x130
                } else {
                    u16::from(byte.to_ascii_uppercase())
                }
            }),
        };
        return Ok(Value::from_utf16_string(vm, result));
    }

    let new_code_points = match target_case {
        // 8. If targetCase is lower, then
        TargetCase::Lower => {
            // a. Let newCodePoints be a List whose elements are the result of a lowercase transformation of codePoints according to an implementation-derived algorithm using locale or the Unicode Default Case Conversion algorithm.
            unicode::apply_case_mapping(string, unicode::CaseMapping::Lowercase, Some(locale), false)
        }
        // 9. Else,
        TargetCase::Upper => {
            // a. Assert: targetCase is upper.
            // b. Let newCodePoints be a List whose elements are the result of an uppercase transformation of codePoints according to an implementation-derived algorithm using locale or the Unicode Default Case Conversion algorithm.
            unicode::apply_case_mapping(string, unicode::CaseMapping::Uppercase, Some(locale), false)
        }
    };

    // 10. Return CodePointsToString(newCodePoints).
    match new_code_points {
        Some(mapped) => Ok(Value::from_utf16_string(vm, mapped)),
        None => vm.throw_completion(ErrorKind::RangeError, ErrorType::StringSizeMustNotOverflow, &[]),
    }
}

// 22.1.3.32.1 TrimString ( string, where ), https://tc39.es/ecma262/#sec-trimstring
pub fn trim_string(vm: &Vm, input_value: Value, where_: TrimMode) -> ThrowCompletionOr<Value> {
    // 1. Let str be ? RequireObjectCoercible(string).
    let input_string = require_object_coercible(vm, input_value)?;

    // 2. Let S be ? ToString(str).
    let string = input_string.to_primitive_string(vm)?;

    Ok(trim_primitive_string(vm, string, where_))
}

/// TrimString of the string `S`, which runs no code.
#[inline]
pub fn trim_primitive_string(vm: &Vm, string: Gc<PrimitiveString>, where_: TrimMode) -> Value {
    // 3. If where is start, let T be the String value that is a copy of S with leading white space removed.
    // 4. Else if where is end, let T be the String value that is a copy of S with trailing white space removed.
    // 5. Else,
    // a. Assert: where is start+end.
    // b. Let T be the String value that is a copy of S with both leading and trailing white space removed.
    let range = if string.is_rope_or_repetition() {
        trim_range_in_pieces(&string, where_)
    } else {
        string.utf16_string_view().trim_js_whitespace_range(where_)
    };

    // 6. Return T.
    if range.len() == string.length_in_utf16_code_units() {
        return Value::from_string(string);
    }
    substring_value(vm, string, range.start, range.len())
}

/// Find the surviving range without flattening a repetition or a shallow rope.
fn trim_range_in_pieces(string: &PrimitiveString, mode: TrimMode) -> core::ops::Range<usize> {
    fn trim_piece(piece: &PrimitiveString, mode: TrimMode) -> core::ops::Range<usize> {
        let Some(pattern) = piece.repeated_pattern() else {
            return piece.utf16_string_view().trim_js_whitespace_range(mode);
        };
        // Any non-whitespace in the pattern confines the trimmed prefix
        // and suffix to the first and last copies, respectively.
        let range = pattern.utf16_string_view().trim_js_whitespace_range(mode);
        if range.is_empty() {
            return 0..0;
        }
        let last = piece.length_in_utf16_code_units() - pattern.length_in_utf16_code_units();
        range.start..last + range.end
    }

    let Some((left, right)) = string.halves_without_ropes() else {
        return trim_piece(string, mode);
    };
    let offset = left.length_in_utf16_code_units();
    let mut start = 0;
    if mode != TrimMode::Right {
        let prefix = trim_piece(&left, TrimMode::Left);
        if prefix.is_empty() {
            let range = trim_piece(&right, mode);
            return offset + range.start..offset + range.end;
        }
        start = prefix.start;
    }
    if mode == TrimMode::Left {
        return start..string.length_in_utf16_code_units();
    }
    let suffix = trim_piece(&right, TrimMode::Right);
    if suffix.is_empty() {
        return start..trim_piece(&left, TrimMode::Right).end;
    }
    start..offset + suffix.end
}

/// Non-overlapping occurrences of a nonempty string, as used by String.prototype.replaceAll and String.prototype.split.
fn collect_string_matches(
    string: Utf16View<'_>,
    search_string: Utf16View<'_>,
    limit: u32,
    positions: &mut SmallVec<[u32; 8]>,
) {
    let search_length = search_string.length_in_code_units();
    debug_assert!(search_length != 0 && limit != 0);

    // 10. Let position be StringIndexOf(string, searchString, 0).
    let Some(first) = string.find_code_unit_offset(search_string, 0) else {
        return;
    };

    // NB: Every position fits in u32 since the length of a JS string does.
    positions.push(first as u32);
    if limit == 1 {
        return;
    }

    let mut start = first + search_length;
    let length = string.length_in_code_units();
    if search_length <= 16 && length - start >= 64 {
        // OPTIMIZATION: Extract all matching lanes in each comparison. For short needles, filter by the
        //               first code unit and check the remaining units at each non-overlapping candidate.
        let target = search_string.code_unit_at(0);
        let suffix = string.as_ak_view().slice(start..length - search_length + 1);
        let mut candidates = suffix.matching_positions(|unit| unit == target);
        if search_length == 1 {
            positions.extend(
                candidates
                    .take(limit as usize - 1)
                    .map(|offset| (start + offset) as u32),
            );
            return;
        }

        let mut next = 0;
        let mut misses = 0;
        loop {
            let Some(offset) = candidates.next() else {
                return;
            };
            if offset < next {
                continue;
            }

            let position = start + offset;
            if string.substring_view(position, search_length) != search_string {
                // NB: Switch to AK's full substring search when the first code unit is a poor filter.
                misses += 1;
                if misses == 8 {
                    start = position + 1;
                    break;
                }
                continue;
            }
            positions.push(position as u32);
            if positions.len() == limit as usize {
                return;
            }
            next = offset + search_length;
        }
    }

    // 11. Repeat, while position ≠ -1,
    while let Some(position) = string.find_code_unit_offset(search_string, start) {
        // a. Append position to matchPositions.
        positions.push(position as u32);
        if positions.len() == limit as usize {
            return;
        }

        // b. Set position to StringIndexOf(string, searchString, position + advanceBy).
        start = position + search_length;
    }
}

/// The positions are ordered and non-overlapping. The caller has checked the exact result length.
fn replace_ascii_matches(
    input: &[u8],
    search_length: usize,
    replacement: &[u8],
    match_positions: impl Iterator<Item = usize>,
    length: usize,
) -> Utf16String {
    Utf16String::from_ascii_with(length, |output| {
        let mut start = 0;
        let mut written = 0;
        for position in match_positions {
            let preserved = &input[start..position];
            output[written..][..preserved.len()].copy_from_slice(preserved);
            written += preserved.len();
            if !replacement.is_empty() {
                output[written..][..replacement.len()].copy_from_slice(replacement);
                written += replacement.len();
            }
            start = position + search_length;
        }
        output[written..].copy_from_slice(&input[start..]);
    })
}

// B.2.2.2.1 CreateHTML ( string, tag, attribute, value ), https://tc39.es/ecma262/#sec-createhtml
fn create_html(
    vm: &Vm,
    string: Value,
    opening: &str,
    closing: &str,
    attribute_value: Option<Value>,
) -> ThrowCompletionOr<Value> {
    // 1. Let str be ? RequireObjectCoercible(string).
    require_object_coercible(vm, string)?;

    // 2. Let S be ? ToString(str).
    let str = string.to_primitive_string(vm)?;

    // 3. Let p1 be the string-concatenation of "<" and tag.
    let length = str.length_in_utf16_code_units() + opening.len() + closing.len();
    let opening = Utf16View::Ascii(opening.as_bytes());
    let closing = Utf16View::Ascii(closing.as_bytes());

    // 4. If attribute is not the empty String, then
    if let Some(value) = attribute_value {
        // a. Let V be ? ToString(value).
        let value_string = value.to_primitive_string(vm)?;

        // b. Let escapedV be the String value that is the same as V except that each occurrence of the code unit 0x0022 (QUOTATION MARK) in V has been replaced with the six code unit sequence "&quot;".
        let value_length = value_string.length_in_utf16_code_units();
        let length = checked_js_string_length_sum(vm, length + 2, value_length, ErrorType::StringSizeMustNotOverflow)?;
        let value = value_string.utf16_string_view();
        let quote = u16::from(b'"');
        if !value.contains_code_unit(quote) {
            return Ok(Value::from_string(PrimitiveString::create_from_views(
                vm,
                &[
                    opening,
                    value,
                    Utf16View::Ascii(b"\">"),
                    str.utf16_string_view(),
                    closing,
                ],
            )));
        }

        let positions = || value.as_ak_view().matching_positions(|unit| unit == quote);
        let quotes = positions().count();
        let additional = checked_js_string_length_product(vm, quotes, 5, ErrorType::StringSizeMustNotOverflow)?;
        let length = checked_js_string_length_sum(vm, length, additional, ErrorType::StringSizeMustNotOverflow)?;
        let string = str.utf16_string_view();
        let mut builder = if matches!(string, Utf16View::Utf16(_)) || matches!(value, Utf16View::Utf16(_)) {
            Utf16StringBuilder::with_utf16_capacity(length)
        } else {
            Utf16StringBuilder::with_capacity(length)
        };
        // c. Set p1 to the string-concatenation of:
        // - p1
        // - the code unit 0x0020 (SPACE)
        // - attribute
        // - the code unit 0x003D (EQUALS SIGN)
        // - the code unit 0x0022 (QUOTATION MARK)
        // - escapedV
        // - the code unit 0x0022 (QUOTATION MARK)
        builder.append(opening);
        let mut start = 0;
        for position in positions() {
            builder.append(value.substring_view(start, position - start));
            builder.append_ascii("&quot;");
            start = position + 1;
        }
        builder.append(value.substring_view(start, value_length - start));
        builder.append_ascii("\"");

        // 5. Let p2 be the string-concatenation of p1 and ">".
        builder.append_ascii(">");

        // 6. Let p3 be the string-concatenation of p2 and S.
        builder.append(string);

        // 7. Let p4 be the string-concatenation of p3, "</", tag, and ">".
        builder.append(closing);

        // 8. Return p4.
        return Ok(Value::from_string(PrimitiveString::create_from_builder(vm, builder)));
    }

    checked_js_string_length_sum(vm, length, 0, ErrorType::StringSizeMustNotOverflow)?;
    Ok(Value::from_string(PrimitiveString::create_from_views(
        vm,
        &[opening, str.utf16_string_view(), closing],
    )))
}

/// OPTIMIZATION: The strings that String.prototype.split and String.prototype.match answer, made into an array in one
///               step. The last few of them are on the stack, which the collector scans, and move to a rooted list
///               together when there is no room for another.
pub(super) struct SubstringList<'vm> {
    earlier_substrings: MarkedVec<'vm, Value>,
    last_substrings: [Value; SubstringList::STACK_CAPACITY],
    last_substring_count: usize,
}

impl<'vm> SubstringList<'vm> {
    const STACK_CAPACITY: usize = 16;

    pub(super) fn new(vm: &'vm Vm) -> Self {
        Self {
            earlier_substrings: MarkedVec::new(vm),
            last_substrings: [Value::UNDEFINED; Self::STACK_CAPACITY],
            last_substring_count: 0,
        }
    }

    pub(super) fn push(&mut self, substring: Gc<PrimitiveString>) {
        if self.last_substring_count == Self::STACK_CAPACITY {
            self.earlier_substrings.extend_from_slice(&self.last_substrings);
            self.last_substring_count = 0;
        }
        self.last_substrings[self.last_substring_count] = Value::from_string(substring);
        self.last_substring_count += 1;
    }

    // 7.3.16 CreateArrayFromList ( elements ), https://tc39.es/ecma262/#sec-createarrayfromlist
    pub(super) fn into_array(self, vm: &Vm, realm: Gc<Realm>) -> Value {
        let last_substrings = &self.last_substrings[..self.last_substring_count];
        Value::from_object(Array::create_with_elements(vm, realm, |defer_gc| {
            NewElements::packed(vm, defer_gc, &[&self.earlier_substrings.values(), last_substrings])
        }))
    }
}
