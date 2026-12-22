/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The runtime helpers of the builtins JIT code calls without a native frame (`libjs_jit::snapshot::HelperCall`).
//! Each takes the VM, the `this` value and the arguments of the kinds its `HelperCall` lists (strings as values, int32
//! values as `i32`), runs no code, and returns what its `HelperResult` says, in 64 bits: the empty value where it
//! declines, having done nothing observable.

use ak::Utf16String;
use libjs_jit::snapshot::Intrinsic;
use libjs_jit::snapshot::{RegExpFlag, TemporalField};
use libjs_runtime_macros::{jit_abi, jit_function_address};

use crate::bytecode::property_access::{keyed_cache_applies, keyed_cache_property_value};
use crate::gc::class::{Extends, GcCell};
use crate::interpreter::slow_paths::property_access::try_get_indexed_element_without_lookup;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::{Object, TypedArrayBase};
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{can_be_held_weakly, preserve_identity_of_value_held_weakly};
use crate::runtime::array::Array;
use crate::runtime::array_buffer::Order;
use crate::runtime::array_buffer::{ArrayBuffer, ElementType, Shared, construct_array_buffer_of_length};
use crate::runtime::array_buffer_constructor::{ArrayBufferConstructor, is_view};
use crate::runtime::array_buffer_prototype::array_buffer_byte_length_value;
use crate::runtime::array_iterator::ArrayIterator;
use crate::runtime::big_int::{BigInt, SignedBigInteger, number_to_bigint};
use crate::runtime::big_int_algorithms;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::Must;
use crate::runtime::data_view::DataView;
use crate::runtime::data_view_prototype::{
    data_view_byte_length_value, data_view_byte_offset_value, get_view_value_at, set_view_value_at,
};
use crate::runtime::date::Date;
use crate::runtime::date_constructor::{DateConstructor, parse_recognized_date_string};
use crate::runtime::date_prototype::set_time_of_date;
use crate::runtime::error_constructor::is_error;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::function_prototype::FunctionPrototype;
use crate::runtime::function_prototype::source_text_of_function;
use crate::runtime::global_object::GlobalObject;
use crate::runtime::iterator::create_iterator_result_object;
use crate::runtime::keyed_collections::canonicalize_keyed_collection_key;
use crate::runtime::map::Map;
use crate::runtime::map_constructor::MapConstructor;
use crate::runtime::map_iterator::MapIterator;
use crate::runtime::number_prototype::{self, NumberPrototype};
use crate::runtime::object::CopyPropertiesWith;
use crate::runtime::object::IntegrityLevel;
use crate::runtime::object::PropertyKind;
use crate::runtime::object_constructor::{OwnPropertyKeyTypes, try_own_property_keys_without_running_code};
use crate::runtime::object_prototype::ObjectPrototype;
use crate::runtime::promise::{FastPathCaller, as_promise, try_promise_resolve};
use crate::runtime::promise_prototype::{try_catch, try_finally, try_then};
use crate::runtime::proxy_constructor::proxy_create;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::regexp_object::{RegExpFlags, RegExpObject, regexp_alloc};
use crate::runtime::regexp_prototype::{RegExpPrototype, regexp_builtin_exec_running_no_code};
use crate::runtime::regexp_string_iterator::RegExpStringIterator;
use crate::runtime::regexp_string_iterator_prototype::RegExpStringIteratorPrototype;
use crate::runtime::set::Set;
use crate::runtime::set_constructor::SetConstructor;
use crate::runtime::set_iterator::SetIterator;
use crate::runtime::shared_array_buffer_constructor::SharedArrayBufferConstructor;
use crate::runtime::shared_array_buffer_prototype::shared_array_buffer_byte_length_value;
use crate::runtime::string_constructor::StringConstructor;
use crate::runtime::string_iterator::StringIterator;
use crate::runtime::string_prototype::{
    PadPlacement, StringPrototype, TargetCase, pad_string, transform_case_string, trim_primitive_string,
};
use crate::runtime::symbol_constructor::SymbolConstructor;
use crate::runtime::symbol_prototype::SymbolPrototype;
use crate::runtime::temporal::duration::Duration;
use crate::runtime::temporal::instant::{Instant, epoch_milliseconds};
use crate::runtime::temporal::iso_records::Time;
use crate::runtime::temporal::plain_date_time::PlainDateTime;
use crate::runtime::temporal::plain_time::PlainTime;
use crate::runtime::temporal::zoned_date_time::ZonedDateTime;
use crate::runtime::typed_array::typed_array_record_if_valid;
use crate::runtime::typed_array::{
    ContentType, construct_typed_array_of_length, typed_array_constructor_kind, typed_array_length,
    typed_array_length_fits,
};
use crate::runtime::typed_array_prototype::{
    clamped_relative_index, fill_typed_array, set_typed_array_without_running_code, subarray_without_running_code,
    typed_array_byte_length_value, typed_array_byte_offset_value, typed_array_to_string_tag_value,
};
use crate::runtime::value_conversions::{NumericOperationError, to_integer_or_infinity};
use crate::runtime::weak_map::WeakMap;
use crate::runtime::weak_map_constructor::WeakMapConstructor;
use crate::runtime::weak_set::WeakSet;
use crate::runtime::weak_set_constructor::WeakSetConstructor;
use crate::utf16::TrimMode;

/// The address of the runtime helper of `intrinsic`, or 0 if JIT code calls it in another way. Every intrinsic with a
/// `HelperCall` has a helper here.
pub fn address(intrinsic: Intrinsic) -> u64 {
    match intrinsic {
        Intrinsic::StringPrototypeIndexOf => jit_function_address!(string_index_of),
        Intrinsic::StringPrototypeLastIndexOf => jit_function_address!(string_last_index_of),
        Intrinsic::StringPrototypeIncludes => jit_function_address!(string_includes),
        Intrinsic::StringPrototypeStartsWith => jit_function_address!(string_starts_with),
        Intrinsic::StringPrototypeEndsWith => jit_function_address!(string_ends_with),
        Intrinsic::StringPrototypeSlice => jit_function_address!(string_slice),
        Intrinsic::StringPrototypeSubstring => jit_function_address!(string_substring),
        Intrinsic::StringPrototypeSubstr => jit_function_address!(string_substr),
        Intrinsic::StringPrototypeToLowerCase => jit_function_address!(string_to_lowercase),
        Intrinsic::StringPrototypeToUpperCase => jit_function_address!(string_to_uppercase),
        Intrinsic::StringPrototypeTrim => jit_function_address!(string_trim),
        Intrinsic::StringPrototypeTrimStart => jit_function_address!(string_trim_start),
        Intrinsic::StringPrototypeTrimEnd => jit_function_address!(string_trim_end),
        Intrinsic::StringPrototypePadStart => jit_function_address!(string_pad_start),
        Intrinsic::StringPrototypeLocaleCompare => jit_function_address!(string_locale_compare),
        Intrinsic::StringPrototypeReplace => jit_function_address!(string_replace),
        Intrinsic::StringPrototypeReplaceAll => jit_function_address!(string_replace_all),
        Intrinsic::StringPrototypeSplit => jit_function_address!(string_split),
        Intrinsic::StringPrototypeMatch => jit_function_address!(string_match),
        Intrinsic::StringPrototypeSearch => jit_function_address!(string_search),
        Intrinsic::StringPrototypeMatchAll => jit_function_address!(string_match_all),
        Intrinsic::StringPrototypeToLocaleLowerCase => jit_function_address!(string_to_locale_lowercase),
        Intrinsic::StringPrototypeToLocaleUpperCase => jit_function_address!(string_to_locale_uppercase),
        Intrinsic::StringPrototypePadEnd => jit_function_address!(string_pad_end),
        Intrinsic::RegExpPrototypeTest => jit_function_address!(regexp_test),
        Intrinsic::RegExpPrototypeExec => jit_function_address!(regexp_exec),
        Intrinsic::RegExpPrototypeSymbolMatch => jit_function_address!(regexp_symbol_match),
        Intrinsic::RegExpPrototypeSymbolSearch => jit_function_address!(regexp_symbol_search),
        Intrinsic::RegExpPrototypeSymbolReplace => jit_function_address!(regexp_symbol_replace),
        Intrinsic::RegExpPrototypeSymbolSplit => jit_function_address!(regexp_symbol_split),
        Intrinsic::RegExpPrototypeSymbolMatchAll => jit_function_address!(regexp_symbol_match_all),
        Intrinsic::SymbolConstructor => jit_function_address!(symbol),
        Intrinsic::SymbolPrototypeToString => jit_function_address!(symbol_to_string),
        Intrinsic::RegExpPrototypeFlag(flag) => match flag {
            RegExpFlag::HasIndices => jit_function_address!(regexp_has_indices),
            RegExpFlag::Global => jit_function_address!(regexp_global),
            RegExpFlag::IgnoreCase => jit_function_address!(regexp_ignore_case),
            RegExpFlag::Multiline => jit_function_address!(regexp_multiline),
            RegExpFlag::DotAll => jit_function_address!(regexp_dot_all),
            RegExpFlag::Unicode => jit_function_address!(regexp_unicode),
            RegExpFlag::UnicodeSets => jit_function_address!(regexp_unicode_sets),
            RegExpFlag::Sticky => jit_function_address!(regexp_sticky),
        },
        Intrinsic::TemporalGetter(field) => match field {
            TemporalField::DurationYears => jit_function_address!(temporal_duration_years),
            TemporalField::DurationMonths => jit_function_address!(temporal_duration_months),
            TemporalField::DurationWeeks => jit_function_address!(temporal_duration_weeks),
            TemporalField::DurationDays => jit_function_address!(temporal_duration_days),
            TemporalField::DurationHours => jit_function_address!(temporal_duration_hours),
            TemporalField::DurationMinutes => jit_function_address!(temporal_duration_minutes),
            TemporalField::DurationSeconds => jit_function_address!(temporal_duration_seconds),
            TemporalField::DurationMilliseconds => jit_function_address!(temporal_duration_milliseconds),
            TemporalField::DurationMicroseconds => jit_function_address!(temporal_duration_microseconds),
            TemporalField::DurationNanoseconds => jit_function_address!(temporal_duration_nanoseconds),
            TemporalField::InstantEpochMilliseconds => jit_function_address!(temporal_instant_epoch_milliseconds),
            TemporalField::ZonedDateTimeEpochMilliseconds => {
                jit_function_address!(temporal_zoned_date_time_epoch_milliseconds)
            }
            TemporalField::PlainTimeHour => jit_function_address!(temporal_plain_time_hour),
            TemporalField::PlainTimeMinute => jit_function_address!(temporal_plain_time_minute),
            TemporalField::PlainTimeSecond => jit_function_address!(temporal_plain_time_second),
            TemporalField::PlainTimeMillisecond => jit_function_address!(temporal_plain_time_millisecond),
            TemporalField::PlainTimeMicrosecond => jit_function_address!(temporal_plain_time_microsecond),
            TemporalField::PlainTimeNanosecond => jit_function_address!(temporal_plain_time_nanosecond),
            TemporalField::PlainDateTimeHour => jit_function_address!(temporal_plain_date_time_hour),
            TemporalField::PlainDateTimeMinute => jit_function_address!(temporal_plain_date_time_minute),
            TemporalField::PlainDateTimeSecond => jit_function_address!(temporal_plain_date_time_second),
            TemporalField::PlainDateTimeMillisecond => jit_function_address!(temporal_plain_date_time_millisecond),
            TemporalField::PlainDateTimeMicrosecond => jit_function_address!(temporal_plain_date_time_microsecond),
            TemporalField::PlainDateTimeNanosecond => jit_function_address!(temporal_plain_date_time_nanosecond),
        },
        Intrinsic::ArrayPrototypeConcat => jit_function_address!(array_concat),
        Intrinsic::ArrayPrototypeIncludes => jit_function_address!(array_includes),
        Intrinsic::ArrayPrototypeIndexOf => jit_function_address!(array_index_of),
        Intrinsic::ArrayPrototypeJoin => jit_function_address!(array_join),
        Intrinsic::ArrayPrototypeUnshift => jit_function_address!(array_unshift),
        Intrinsic::BigIntConstructor => jit_function_address!(bigint_of_value),
        Intrinsic::BigIntAsIntN => jit_function_address!(bigint_as_int_n),
        Intrinsic::BigIntAsUintN => jit_function_address!(bigint_as_uint_n),
        Intrinsic::ArrayPrototypeShift => jit_function_address!(array_shift),
        Intrinsic::ArrayPrototypeReverse => jit_function_address!(array_reverse),
        Intrinsic::MapPrototypeGet => jit_function_address!(map_get),
        Intrinsic::NumberConstructor => jit_function_address!(number_constructor),
        Intrinsic::NumberPrototypeToString => jit_function_address!(number_to_string),
        Intrinsic::NumberPrototypeToFixed => jit_function_address!(number_to_fixed),
        Intrinsic::NumberPrototypeToPrecision => jit_function_address!(number_to_precision),
        Intrinsic::NumberPrototypeToExponential => jit_function_address!(number_to_exponential),
        Intrinsic::ObjectIs => jit_function_address!(object_is),
        Intrinsic::ParseIntOfString => jit_function_address!(parse_int_of_string),
        Intrinsic::NewStringObject => jit_function_address!(new_string_object),
        Intrinsic::NewMap => jit_function_address!(new_map),
        Intrinsic::NewSet => jit_function_address!(new_set),
        Intrinsic::NewWeakMap => jit_function_address!(new_weak_map),
        Intrinsic::NewWeakSet => jit_function_address!(new_weak_set),
        Intrinsic::NewProxy => jit_function_address!(new_proxy),
        Intrinsic::NewDateObject => jit_function_address!(new_date_object),
        Intrinsic::DatePrototypeSetTime => jit_function_address!(date_set_time),
        Intrinsic::DateParse => jit_function_address!(date_parse),
        Intrinsic::NewRegExpObject => jit_function_address!(new_regexp_object),
        Intrinsic::RegExpConstructor => jit_function_address!(regexp_call),
        Intrinsic::GetStringIterator => jit_function_address!(get_string_iterator),
        Intrinsic::GetMapIterator => jit_function_address!(get_map_iterator),
        Intrinsic::GetSetIterator => jit_function_address!(get_set_iterator),
        Intrinsic::GetArrayIterator => jit_function_address!(get_array_iterator),
        Intrinsic::ObjectKeys => jit_function_address!(object_keys),
        Intrinsic::ArrayPrototypeSlice => jit_function_address!(array_slice),
        Intrinsic::ObjectValues => jit_function_address!(object_values),
        Intrinsic::ObjectEntries => jit_function_address!(object_entries),
        Intrinsic::GetPrototypeOf => jit_function_address!(get_prototype_of),
        Intrinsic::ObjectPrototypeProtoGetter => jit_function_address!(proto_getter),
        Intrinsic::ObjectPrototypeToString => jit_function_address!(object_prototype_to_string),
        Intrinsic::FunctionPrototypeToString => jit_function_address!(function_prototype_to_string),
        Intrinsic::ReflectGet => jit_function_address!(reflect_get),
        Intrinsic::ErrorIsError => jit_function_address!(error_is_error),
        Intrinsic::ObjectIsFrozen => jit_function_address!(object_is_frozen),
        Intrinsic::ObjectIsSealed => jit_function_address!(object_is_sealed),
        Intrinsic::ObjectKeysLength => jit_function_address!(object_keys_length),
        Intrinsic::ObjectCreate => jit_function_address!(object_create),
        Intrinsic::ObjectAssign => jit_function_address!(object_assign),
        Intrinsic::ArraySpeciesCreate => jit_function_address!(array_species_create),
        Intrinsic::ObjectDefineProperty => jit_function_address!(object_define_property),
        Intrinsic::ReflectDefineProperty => jit_function_address!(reflect_define_property),
        Intrinsic::ObjectGetOwnPropertyNames => jit_function_address!(object_get_own_property_names),
        Intrinsic::ObjectGetOwnPropertySymbols => jit_function_address!(object_get_own_property_symbols),
        Intrinsic::ReflectOwnKeys => jit_function_address!(reflect_own_keys),
        Intrinsic::ObjectGetOwnPropertyDescriptor => jit_function_address!(object_get_own_property_descriptor),
        Intrinsic::FunctionPrototypeBind => jit_function_address!(function_bind),
        Intrinsic::MapPrototypeHas => jit_function_address!(map_has),
        Intrinsic::MapPrototypeSet => jit_function_address!(map_set),
        Intrinsic::MapPrototypeDelete => jit_function_address!(map_delete),
        Intrinsic::SetPrototypeHas => jit_function_address!(set_has),
        Intrinsic::SetPrototypeAdd => jit_function_address!(set_add),
        Intrinsic::SetPrototypeDelete => jit_function_address!(set_delete),
        Intrinsic::WeakMapPrototypeGet => jit_function_address!(weak_map_get),
        Intrinsic::WeakMapPrototypeHas => jit_function_address!(weak_map_has),
        Intrinsic::WeakMapPrototypeSet => jit_function_address!(weak_map_set),
        Intrinsic::WeakSetPrototypeHas => jit_function_address!(weak_set_has),
        Intrinsic::WeakSetPrototypeAdd => jit_function_address!(weak_set_add),
        Intrinsic::MapPrototypeSize => jit_function_address!(map_size),
        Intrinsic::SetPrototypeSize => jit_function_address!(set_size),
        Intrinsic::TypedArrayPrototypeByteLength => jit_function_address!(typed_array_byte_length),
        Intrinsic::TypedArrayPrototypeByteOffset => jit_function_address!(typed_array_byte_offset),
        Intrinsic::DataViewPrototypeBuffer => jit_function_address!(data_view_buffer),
        Intrinsic::DataViewPrototypeByteLength => jit_function_address!(data_view_byte_length),
        Intrinsic::DataViewPrototypeByteOffset => jit_function_address!(data_view_byte_offset),
        Intrinsic::ArrayBufferPrototypeByteLength => jit_function_address!(array_buffer_byte_length),
        Intrinsic::NewTypedArray => jit_function_address!(new_typed_array),
        Intrinsic::SharedArrayBufferPrototypeByteLength => jit_function_address!(shared_array_buffer_byte_length),
        Intrinsic::TypedArrayPrototypeBuffer => jit_function_address!(typed_array_buffer),
        Intrinsic::TypedArrayPrototypeToStringTag => jit_function_address!(typed_array_to_string_tag),
        Intrinsic::TypedArrayPrototypeSet => jit_function_address!(typed_array_set),
        Intrinsic::TypedArrayPrototypeFill => jit_function_address!(typed_array_fill),
        Intrinsic::TypedArrayPrototypeSubarray => jit_function_address!(typed_array_subarray),
        Intrinsic::ArrayBufferIsView => jit_function_address!(array_buffer_is_view),
        Intrinsic::PromisePrototypeThen => jit_function_address!(promise_then),
        Intrinsic::PromisePrototypeCatch => jit_function_address!(promise_catch),
        Intrinsic::PromisePrototypeFinally => jit_function_address!(promise_finally),
        Intrinsic::PromiseResolve => jit_function_address!(promise_resolve),
        Intrinsic::NewArrayBuffer => jit_function_address!(new_array_buffer),
        Intrinsic::NewSharedArrayBuffer => jit_function_address!(new_shared_array_buffer),
        Intrinsic::DataViewPrototypeGetFloat16 => jit_function_address!(data_view_get_float16),
        Intrinsic::DataViewPrototypeGetBigInt64 => jit_function_address!(data_view_get_big_int64),
        Intrinsic::DataViewPrototypeGetBigUint64 => jit_function_address!(data_view_get_big_uint64),
        Intrinsic::DataViewPrototypeSetFloat16 => jit_function_address!(data_view_set_float16),
        Intrinsic::DataViewPrototypeSetBigInt64 => jit_function_address!(data_view_set_big_int64),
        Intrinsic::DataViewPrototypeSetBigUint64 => jit_function_address!(data_view_set_big_uint64),
        Intrinsic::MapIteratorPrototypeNext => jit_function_address!(map_iterator_next),
        Intrinsic::SetIteratorPrototypeNext => jit_function_address!(set_iterator_next),
        Intrinsic::StringIteratorPrototypeNext => jit_function_address!(string_iterator_next),
        Intrinsic::RegExpStringIteratorPrototypeNext => jit_function_address!(regexp_string_iterator_next),
        Intrinsic::MapIteratorStep => jit_function_address!(map_iterator_step),
        Intrinsic::SetIteratorStep => jit_function_address!(set_iterator_step),
        Intrinsic::StringIteratorStep => jit_function_address!(string_iterator_step),
        Intrinsic::MapPrototypeEntries => jit_function_address!(map_entries),
        Intrinsic::MapPrototypeKeys => jit_function_address!(map_keys),
        Intrinsic::MapPrototypeValues => jit_function_address!(map_values),
        Intrinsic::SetPrototypeValues => jit_function_address!(set_values),
        Intrinsic::SetPrototypeEntries => jit_function_address!(set_entries),
        Intrinsic::ArrayPrototypeEntries => jit_function_address!(array_entries),
        Intrinsic::ArrayPrototypeKeys => jit_function_address!(array_keys),
        Intrinsic::ArrayPrototypeValues => jit_function_address!(array_values),
        Intrinsic::TypedArrayPrototypeEntries => jit_function_address!(typed_array_entries),
        Intrinsic::TypedArrayPrototypeKeys => jit_function_address!(typed_array_keys),
        Intrinsic::TypedArrayPrototypeValues => jit_function_address!(typed_array_values),
        Intrinsic::FunctionPrototypeApply
        | Intrinsic::FunctionPrototypeCall
        | Intrinsic::ReflectApply
        | Intrinsic::ReflectConstruct
        | Intrinsic::ArrayIsArray
        | Intrinsic::ArrayOf
        | Intrinsic::ArrayPrototypePush
        | Intrinsic::ArrayPrototypePop
        | Intrinsic::ArrayPrototypeSplice
        | Intrinsic::ObjectPrototypeHasOwnProperty
        | Intrinsic::ObjectPrototypeIsPrototypeOf
        | Intrinsic::ObjectHasOwn
        | Intrinsic::ReflectHas
        | Intrinsic::StringFromCharCode
        | Intrinsic::StringFromCodePoint
        | Intrinsic::StringConstructor
        | Intrinsic::MapConstructor
        | Intrinsic::SetConstructor
        | Intrinsic::WeakMapConstructor
        | Intrinsic::WeakSetConstructor
        | Intrinsic::TypedArrayConstructor
        | Intrinsic::ProxyConstructor
        | Intrinsic::ArrayBufferConstructor
        | Intrinsic::SharedArrayBufferConstructor
        | Intrinsic::StringPrototypeValueOf
        | Intrinsic::StringPrototypeConcat
        | Intrinsic::ArrayConstructor
        | Intrinsic::ObjectConstructor
        | Intrinsic::BooleanConstructor
        | Intrinsic::TypedArrayPrototypeLength
        | Intrinsic::MathMax
        | Intrinsic::MathMin
        | Intrinsic::GlobalIsNaN
        | Intrinsic::GlobalIsFinite
        | Intrinsic::NumberIsFinite
        | Intrinsic::NumberIsInteger
        | Intrinsic::NumberIsSafeInteger
        | Intrinsic::NumberIsNaN
        | Intrinsic::GlobalParseInt
        | Intrinsic::MathImul
        | Intrinsic::ReturnsThisValue
        | Intrinsic::ConsoleAssert
        | Intrinsic::ObjectIsExtensible
        | Intrinsic::ReflectIsExtensible
        | Intrinsic::ObjectPrototypeValueOf
        | Intrinsic::NumberPrototypeValueOf
        | Intrinsic::BooleanPrototypeValueOf
        | Intrinsic::DateNow
        | Intrinsic::DatePrototypeGetTime
        | Intrinsic::DatePrototypeGetter(_)
        | Intrinsic::DateConstructor => 0,
    }
}

/// Number(value) agrees with ToNumber for these primitives. Leave observable coercion,
/// Symbol errors and the special BigInt conversion to the native call.
#[jit_abi]
extern "C" fn number_constructor(vm: &Vm, _receiver: u64, argument: u64) -> u64 {
    let argument = Value::from_bits(argument);
    if argument.is_object() || argument.is_symbol() || argument.is_bigint() {
        return Value::EMPTY.0;
    }
    argument.to_number(vm).must().0
}

/// Object.keys(argument) when enumeration only needs the shape. The builder checks
/// that the builtin belongs to the calling realm, which supplies the array prototype.
#[jit_abi]
extern "C" fn object_keys(vm: &Vm, _receiver: u64, argument: u64) -> u64 {
    let argument = Value::from_bits(argument);
    if !argument.is_object() {
        return Value::EMPTY.0;
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    crate::runtime::object_constructor::try_keys_from_shape(vm, realm, argument.as_object())
        .unwrap_or(Value::EMPTY)
        .0
}

/// `Object.values(argument)` or `Object.entries(argument)` (by `kind`) of an object whose shape and storage hold its
/// own properties as data properties, or the empty value.
fn object_values_or_entries(vm: &Vm, argument: u64, kind: PropertyKind) -> u64 {
    let argument = Value::from_bits(argument);
    if !argument.is_object() {
        return Value::EMPTY.0;
    }
    crate::runtime::object_constructor::try_values_from_shape(vm, argument.as_object(), kind)
        .unwrap_or(Value::EMPTY)
        .0
}

/// `Object.values(argument)`, or the empty value (see `object_values_or_entries()`).
#[jit_abi]
extern "C" fn object_values(vm: &Vm, _receiver: u64, argument: u64) -> u64 {
    object_values_or_entries(vm, argument, PropertyKind::Value)
}

/// `Object.entries(argument)`, or the empty value (see `object_values_or_entries()`).
#[jit_abi]
extern "C" fn object_entries(vm: &Vm, _receiver: u64, argument: u64) -> u64 {
    object_values_or_entries(vm, argument, PropertyKind::KeyAndValue)
}

/// A new array of the own property keys of the types `types` of an object with the ordinary [[OwnPropertyKeys]], or the
/// empty value (see `try_own_property_keys_without_running_code()`). The builder checks that the builtin belongs to the
/// calling realm, which supplies the array prototype.
#[inline(always)]
fn own_property_keys(vm: &Vm, argument: u64, types: OwnPropertyKeyTypes) -> u64 {
    let argument = Value::from_bits(argument);
    // NB: The builtins convert primitives to objects or throw for them.
    if !argument.is_object() {
        return declined(vm);
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    running_no_code(
        vm,
        try_own_property_keys_without_running_code(vm, realm, argument.as_object(), types),
    )
}

/// `Object.getOwnPropertyNames(argument)`, or the empty value (see `own_property_keys()`).
#[jit_abi]
extern "C" fn object_get_own_property_names(vm: &Vm, _receiver: u64, argument: u64) -> u64 {
    own_property_keys(vm, argument, OwnPropertyKeyTypes::String)
}

/// `Object.getOwnPropertySymbols(argument)`, or the empty value (see `own_property_keys()`).
#[jit_abi]
extern "C" fn object_get_own_property_symbols(vm: &Vm, _receiver: u64, argument: u64) -> u64 {
    own_property_keys(vm, argument, OwnPropertyKeyTypes::Symbol)
}

/// `Reflect.ownKeys(argument)`, or the empty value (see `own_property_keys()`).
#[jit_abi]
extern "C" fn reflect_own_keys(vm: &Vm, _receiver: u64, argument: u64) -> u64 {
    own_property_keys(vm, argument, OwnPropertyKeyTypes::StringAndSymbol)
}

/// Object.getPrototypeOf(value) and Reflect.getPrototypeOf(value), for an object with the ordinary [[GetPrototypeOf]],
/// or the empty value.
#[jit_abi]
extern "C" fn get_prototype_of(_vm: &Vm, _receiver: u64, value: u64) -> u64 {
    let value = Value::from_bits(value);
    if !value.is_object() || !value.as_object().has_ordinary_get_prototype_of() {
        return Value::EMPTY.0;
    }
    value.as_object().prototype().map_or(Value::NULL, Value::from_object).0
}

/// `Object.create(prototype, properties)` where `properties` is absent or undefined, or the empty value. The object is
/// that of step 2 of the builtin, of the calling realm, whose builtin the builder checked it is.
#[jit_abi]
extern "C" fn object_create(vm: &Vm, _receiver: u64, prototype: u64, properties: u64) -> u64 {
    let prototype = Value::from_bits(prototype);
    let properties = Value::from_bits(properties);
    // NB: The builtin throws for other prototypes, and defines the properties.
    if !(prototype.is_object() || prototype.is_null()) || !(properties.is_empty() || properties.is_undefined()) {
        return Value::EMPTY.0;
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let prototype = prototype.is_object().then(|| prototype.as_object());
    Value::from_object(Object::create(vm, realm, prototype)).0
}

/// `Object.assign(target, source)` and `Object.assign(target)` of an object, where the source is absent (the empty
/// value), undefined or null, or an object whose properties the target takes in one go (see
/// `Object::copy_properties_in_one_go()`), or the empty value. Copying makes no object of a realm.
#[jit_abi]
extern "C" fn object_assign(vm: &Vm, _receiver: u64, target: u64, source: u64) -> u64 {
    let (target, source) = (Value::from_bits(target), Value::from_bits(source));
    // NB: The builtin converts primitive targets and sources to objects, and throws for an undefined or null target.
    if !target.is_object() {
        return Value::EMPTY.0;
    }
    if !(source.is_empty()
        || source.is_nullish()
        || (source.is_object()
            && target
                .as_object()
                .copy_properties_in_one_go(vm, &source.as_object(), CopyPropertiesWith::Set)))
    {
        return Value::EMPTY.0;
    }
    target.0
}

/// `Object.getOwnPropertyDescriptor(object, key)` of an object, where that runs no code and makes no shape (see
/// `try_own_property_descriptor_without_running_code()`), or the empty value.
#[jit_abi]
extern "C" fn object_get_own_property_descriptor(vm: &Vm, _receiver: u64, object: u64, key: u64) -> u64 {
    let object = Value::from_bits(object);
    // NB: The builtin converts primitives to objects, and throws for undefined and null.
    if !object.is_object() {
        return Value::EMPTY.0;
    }
    crate::runtime::object_constructor::try_own_property_descriptor_without_running_code(
        vm,
        object.as_object(),
        Value::from_bits(key),
    )
    .unwrap_or(Value::EMPTY)
    .0
}

/// `Object.defineProperty(target, key, attributes)` where it defines the property without running code (see
/// `try_define_property_without_running_code()`), or the empty value, also where the builtin throws.
#[jit_abi]
extern "C" fn object_define_property(vm: &Vm, _receiver: u64, target: u64, key: u64, attributes: u64) -> u64 {
    let target = Value::from_bits(target);
    if !target.is_object() {
        return Value::EMPTY.0;
    }
    let (key, attributes) = (Value::from_bits(key), Value::from_bits(attributes));
    match crate::runtime::object_constructor::try_define_property_without_running_code(
        vm,
        target.as_object(),
        key,
        attributes,
    ) {
        Some(true) => target.0,
        _ => Value::EMPTY.0,
    }
}

/// `Reflect.defineProperty(target, key, attributes)` where it runs no code (see
/// `try_define_property_without_running_code()`), or the empty value.
#[jit_abi]
extern "C" fn reflect_define_property(vm: &Vm, _receiver: u64, target: u64, key: u64, attributes: u64) -> u64 {
    let target = Value::from_bits(target);
    if !target.is_object() {
        return Value::EMPTY.0;
    }
    let (key, attributes) = (Value::from_bits(key), Value::from_bits(attributes));
    crate::runtime::object_constructor::try_define_property_without_running_code(
        vm,
        target.as_object(),
        key,
        attributes,
    )
    .map_or(Value::EMPTY, Value::from_bool)
    .0
}

/// `target.bind(thisArgument, ...arguments)`, or the empty value where binding may run other code. The bound function
/// is that of the builtin, of the calling realm, whose builtin the builder checked it is.
///
/// # Safety
///
/// `arguments` points to `argument_count` live, aligned values on the caller's native stack, where the garbage
/// collector sees them, for the duration of the call.
#[jit_abi]
unsafe extern "C" fn function_bind(
    vm: &Vm,
    target: u64,
    this_argument: u64,
    arguments: *const Value,
    argument_count: u32,
) -> u64 {
    let target = Value::from_bits(target);
    // NB: The builtin throws for targets that are not callable.
    if !target.is_function() {
        return Value::EMPTY.0;
    }
    let this_argument = Value::from_bits(this_argument);
    let this_argument = if this_argument.is_empty() {
        Value::UNDEFINED
    } else {
        this_argument
    };
    // SAFETY: The caller passes `argument_count` values at `arguments`.
    let arguments = unsafe { ak::slice_from_raw_parts(arguments, argument_count as usize) };
    let function = FunctionPrototype::bind_function::<false>(vm, target.as_function(), this_argument, arguments).must();
    function.map_or(Value::EMPTY, Value::from_object).0
}

/// get Object.prototype.__proto__ of an object with the ordinary [[GetPrototypeOf]], or the empty value.
#[jit_abi]
extern "C" fn proto_getter(vm: &Vm, receiver: u64) -> u64 {
    get_prototype_of(vm, Value::UNDEFINED.0, receiver)
}

/// Object.prototype.toString of a value where it is known without running code or making a cell (the builtin's own
/// shortcut), or the empty value.
#[jit_abi]
extern "C" fn object_prototype_to_string(vm: &Vm, receiver: u64) -> u64 {
    let receiver = Value::from_bits(receiver);
    // NB: The tests of the receiver come first, so that the call does nothing else before the code for objects, and
    //     declines for symbols and big ints, the primitives the builtin's own steps take, right away.
    if !receiver.is_object() {
        if ObjectPrototype::is_symbol_or_big_int(receiver) {
            return Value::EMPTY.0;
        }
        return primitive_object_prototype_to_string(vm, receiver);
    }
    ObjectPrototype::object_to_string_without_running_code(receiver.as_object())
        .map_or(Value::EMPTY, Value::from_string)
        .0
}

/// `object_prototype_to_string()` of a primitive.
#[inline(never)]
fn primitive_object_prototype_to_string(vm: &Vm, receiver: Value) -> u64 {
    ObjectPrototype::primitive_to_string_without_running_code(vm, receiver)
        .map_or(Value::EMPTY, Value::from_string)
        .0
}

/// Function.prototype.toString of a function, or the empty value.
#[jit_abi]
extern "C" fn function_prototype_to_string(vm: &Vm, receiver: u64) -> u64 {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_function() {
        return Value::EMPTY.0;
    }
    Value::from_string(source_text_of_function(vm, receiver.as_function())).0
}

/// Reflect.get(target, key) and Reflect.get(target, key, receiver) of a data property (or a missing one) that the VM's
/// keyed property lookup cache knows for an object and a string key, or of an element that indexed storage alone
/// decides for an index, as keyed gets read them, or the empty value.
#[jit_abi]
extern "C" fn reflect_get(vm: &Vm, _receiver: u64, target: u64, key: u64) -> u64 {
    let (target, key) = (Value::from_bits(target), Value::from_bits(key));
    // NB: The calls the helper declines return before the frame of the lookup. The VM's caches know nothing of
    //     proxies, whose [[Get]] runs their handlers.
    if !target.is_object() || !(key.is_string() || key.is_int32()) || target.as_object().is_proxy_object() {
        return Value::EMPTY.0;
    }
    reflect_get_of_object(vm, target.as_object(), key)
}

#[inline(never)]
fn reflect_get_of_object(vm: &Vm, target: Gc<Object>, key: Value) -> u64 {
    // NB: A data property has its value whatever the receiver is.
    if key.is_int32() {
        if key.as_i32() < 0 {
            return Value::EMPTY.0;
        }
        return try_get_indexed_element_without_lookup(target, key.as_i32() as u32)
            .unwrap_or(Value::EMPTY)
            .0;
    }
    // NB: ToPropertyKey of a string makes no cell and runs no code.
    let key = key.to_property_key(vm).must();
    // NB: A string that is an array index names an element, like the int32 of the index.
    if key.is_number() {
        return try_get_indexed_element_without_lookup(target, key.as_number())
            .unwrap_or(Value::EMPTY)
            .0;
    }
    // NB: The "length" of an array is its own data property, which no shape holds.
    if key == NAMES.length
        && let Some(array) = target.downcast::<Array>()
    {
        return Value::from_f64(f64::from(array.indexed_array_like_size())).0;
    }
    if !keyed_cache_applies(&target, &key) {
        return Value::EMPTY.0;
    }
    match keyed_cache_property_value(vm, target, &key) {
        Some((value, _)) if !value.is_accessor() => value.0,
        _ => Value::EMPTY.0,
    }
}

/// Error.isError(argument).
#[jit_abi]
extern "C" fn error_is_error(_vm: &Vm, _receiver: u64, argument: u64) -> u64 {
    Value::from_bool(is_error(Value::from_bits(argument))).0
}

/// Object.keys(argument).length, or -1 to resume at the call without running any user code.
#[jit_abi]
extern "C" fn object_keys_length(_vm: &Vm, _receiver: u64, argument: u64) -> u64 {
    let argument = Value::from_bits(argument);
    if argument.is_object() {
        let object = argument.as_object();
        if object.own_property_keys_are_those_of_its_shape()
            && let Some(count) = object.shape().cached_enumerable_string_key_count()
        {
            return count as u64;
        }
    }
    u64::from(u32::MAX)
}

/// `Object.isFrozen(value)`, or the empty value where testing the object may run code.
#[jit_abi]
extern "C" fn object_is_frozen(_vm: &Vm, _receiver: u64, value: u64) -> u64 {
    test_integrity_level(value, IntegrityLevel::Frozen)
}

/// `Object.isSealed(value)`, or the empty value where testing the object may run code.
#[jit_abi]
extern "C" fn object_is_sealed(_vm: &Vm, _receiver: u64, value: u64) -> u64 {
    test_integrity_level(value, IntegrityLevel::Sealed)
}

/// What `Object.isFrozen` or `Object.isSealed` of `value` returns, for primitives and for objects whose test runs no
/// code, or the empty value.
fn test_integrity_level(value: u64, level: IntegrityLevel) -> u64 {
    let value = Value::from_bits(value);
    if !value.is_object() {
        return Value::TRUE.0;
    }
    value
        .as_object()
        .test_integrity_level_without_running_code(level)
        .map_or(Value::EMPTY, Value::from_bool)
        .0
}

/// Object.is compares even NaN to itself. Identical bits always suffice, including for signed zero.
#[jit_abi]
extern "C" fn object_is(_vm: &Vm, _receiver: u64, lhs: u64, rhs: u64) -> u64 {
    if lhs == rhs {
        return 1;
    }
    let (lhs, rhs) = (Value::from_bits(lhs), Value::from_bits(rhs));
    if lhs.is_string() && rhs.is_string() {
        return u64::from(*lhs.as_string() == *rhs.as_string());
    }
    u64::from(crate::runtime::value::same_value(lhs, rhs))
}

/// The string of a value JIT code checked to be a string.
fn string(value: u64) -> Value {
    let value = Value::from_bits(value);
    assert!(value.is_string());
    value
}

/// An int32 result, zero-extended.
fn int32(value: Value) -> u64 {
    // NB: Strings are shorter than 2^31 code units, so their indices are int32 values.
    u64::from(value.as_i32() as u32)
}

/// `string.indexOf(search_string, position)`.
#[jit_abi]
extern "C" fn string_index_of(_vm: &Vm, string_value: u64, search_string: u64, position: i32) -> u64 {
    let (string_value, search_string) = (string(string_value), string(search_string));
    int32(StringPrototype::index_of_string(
        string_value.as_string(),
        search_string.as_string(),
        position,
    ))
}

/// Steps 2 to 16 of `parseInt(string, radix)`, which parse the string.
#[jit_abi]
extern "C" fn parse_int_of_string(_vm: &Vm, string_value: u64, radix: i32) -> u64 {
    GlobalObject::parse_int_string(string(string_value).as_string().utf16_string_view(), radix).0
}

/// `new String(string)` of the String constructor `constructor`, which runs in its realm and is its own NewTarget.
#[jit_abi]
extern "C" fn new_string_object(vm: &Vm, constructor: u64, string_value: u64) -> u64 {
    let constructor = Value::from_bits(constructor).as_function();
    let realm = constructor.realm().expect("the String constructor has a realm");
    // NB: The "prototype" property of the String constructor is a data property that cannot change.
    let object =
        StringConstructor::create_string_object(vm, realm, string(string_value).as_string(), constructor).must();
    Value::from_object(object).0
}

/// The realm of the constructor `constructor` (a Map, Set, WeakMap or WeakSet constructor) with it as a function.
fn constructor_and_realm(constructor: u64) -> (Gc<FunctionObject>, Gc<Realm>) {
    let constructor = Value::from_bits(constructor).as_function();
    (
        constructor,
        constructor.realm().expect("a builtin constructor has a realm"),
    )
}

// NB: The constructors run in their realm and are their own NewTarget. Their "prototype" property is a data property
//     that cannot change, so getting it runs no code and cannot throw.

/// `new Map()` of the Map constructor `constructor`.
#[jit_abi]
extern "C" fn new_map(vm: &Vm, constructor: u64) -> u64 {
    let (constructor, realm) = constructor_and_realm(constructor);
    Value::from_object(
        MapConstructor::create_map(vm, realm, constructor)
            .must()
            .upcast::<Object>(),
    )
    .0
}

/// `new Set()` of the Set constructor `constructor`.
#[jit_abi]
extern "C" fn new_set(vm: &Vm, constructor: u64) -> u64 {
    let (constructor, realm) = constructor_and_realm(constructor);
    Value::from_object(
        SetConstructor::create_set(vm, realm, constructor)
            .must()
            .upcast::<Object>(),
    )
    .0
}

/// `new WeakMap()` of the WeakMap constructor `constructor`.
#[jit_abi]
extern "C" fn new_weak_map(vm: &Vm, constructor: u64) -> u64 {
    let (constructor, realm) = constructor_and_realm(constructor);
    Value::from_object(
        WeakMapConstructor::create_weak_map(vm, realm, constructor)
            .must()
            .upcast::<Object>(),
    )
    .0
}

/// `new WeakSet()` of the WeakSet constructor `constructor`.
#[jit_abi]
extern "C" fn new_weak_set(vm: &Vm, constructor: u64) -> u64 {
    let (constructor, realm) = constructor_and_realm(constructor);
    Value::from_object(
        WeakSetConstructor::create_weak_set(vm, realm, constructor)
            .must()
            .upcast::<Object>(),
    )
    .0
}

/// `new Proxy(target, handler)` of an object target and handler, or the empty value.
#[jit_abi]
extern "C" fn new_proxy(vm: &Vm, _constructor: u64, target: u64, handler: u64) -> u64 {
    let (target, handler) = (Value::from_bits(target), Value::from_bits(handler));
    if !target.is_object() || !handler.is_object() {
        return Value::EMPTY.0;
    }
    Value::from_object(proxy_create(vm, target, handler).must().upcast::<Object>()).0
}

/// `new Date()` and `new Date(number)` of the Date constructor `constructor`, which runs in its realm and is its own
/// NewTarget, for the time value `date_value` the code computed.
#[jit_abi]
extern "C" fn new_date_object(vm: &Vm, constructor: u64, date_value: u64) -> u64 {
    let constructor = Value::from_bits(constructor).as_function();
    let realm = constructor.realm().expect("the Date constructor has a realm");
    // NB: The "prototype" property of the Date constructor is a data property that cannot change.
    let object =
        DateConstructor::create_date_object(vm, realm, constructor, Value::from_bits(date_value).as_f64()).must();
    Value::from_object(object).0
}

/// `date.setTime(time)` of a Date object and a number, or the empty value.
#[jit_abi]
extern "C" fn date_set_time(_vm: &Vm, date: u64, time: u64) -> u64 {
    let (date, time) = (Value::from_bits(date), Value::from_bits(time));
    if !date.is_object() || !time.is_number() {
        return Value::EMPTY.0;
    }
    let Some(date) = date.as_object().downcast::<Date>() else {
        return Value::EMPTY.0;
    };
    Value::from_f64(set_time_of_date(&date, time.as_f64())).0
}

/// `Date.parse(string)` of a string that parses, or the empty value.
#[jit_abi]
extern "C" fn date_parse(_vm: &Vm, _receiver: u64, string_value: u64) -> u64 {
    parse_recognized_date_string(string(string_value).as_string().utf16_string_view())
        .map_or(Value::EMPTY, Value::from_f64)
        .0
}

/// The RegExp object the RegExp constructor `constructor` makes as its own NewTarget, for a string pattern and flags
/// that are a string or absent (the empty value) or undefined. The empty value for other flags, for patterns and flags
/// it throws for, and for a constructor of another realm than the current one: the steps run in the realm of the
/// constructor, where RegExpAlloc compares NewTarget with %RegExp% for the legacy features.
fn regexp_of_strings(vm: &Vm, constructor: Gc<FunctionObject>, pattern: u64, flags: u64) -> u64 {
    let realm = constructor.realm().expect("the RegExp constructor has a realm");
    if vm.current_realm() != Some(realm) {
        return declined(vm);
    }
    let flags = match Value::from_bits(flags) {
        absent if absent == Value::EMPTY => Value::UNDEFINED,
        flags if flags.is_undefined() || flags.is_string() => flags,
        _ => return declined(vm),
    };
    let pattern = string(pattern).as_string().utf16_string();
    let flags = if flags.is_undefined() {
        Utf16String::default()
    } else {
        flags.as_string().utf16_string()
    };
    // NB: The "prototype" property of the RegExp constructor is a data property that cannot change.
    let regexp_object = regexp_alloc(vm, realm, constructor).must();
    regexp_object
        .initialize_new_object(vm, pattern, flags)
        .map_or_else(|| declined(vm), |regexp_object| Value::from_object(regexp_object).0)
}

/// `new RegExp(pattern, flags)` of the RegExp constructor `constructor`, which is its own NewTarget (see
/// `regexp_of_strings()`).
#[jit_abi]
extern "C" fn new_regexp_object(vm: &Vm, constructor: u64, pattern: u64, flags: u64) -> u64 {
    regexp_of_strings(vm, Value::from_bits(constructor).as_function(), pattern, flags)
}

/// `RegExp(pattern, flags)` of the RegExp constructor of the realm of the code, called with a string pattern, which is
/// no RegExp object, so NewTarget becomes the constructor itself (see `regexp_of_strings()`).
#[jit_abi]
extern "C" fn regexp_call(vm: &Vm, _this_value: u64, pattern: u64, flags: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    regexp_of_strings(vm, realm.intrinsics().regexp_constructor(vm).upcast(), pattern, flags)
}

/// The String iterator that GetIterator gets for `string`: what %String.prototype%[@@iterator] of the realm returns for
/// it. Or the empty value, where strings are not iterated with the builtin iterators of the realm, or not without
/// running code.
#[jit_abi]
extern "C" fn get_string_iterator(vm: &Vm, string_value: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    if !realm_watchpoints::strings_are_iterated_with_builtin_iterators(vm, realm) {
        return Value::EMPTY.0;
    }
    let string = string(string_value).as_string().utf16_string();
    Value::from_object(StringIterator::create(vm, realm, string).upcast::<Object>()).0
}

/// The Map iterator that GetIterator gets for `value` without running any code, or the empty value.
#[jit_abi]
extern "C" fn get_map_iterator(vm: &Vm, value: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    MapIterator::get_iterator_without_running_code(vm, realm, Value::from_bits(value))
        .map_or(Value::EMPTY, |iterator| Value::from_object(iterator.upcast::<Object>()))
        .0
}

/// The Set iterator that GetIterator gets for `value` without running any code, or the empty value.
#[jit_abi]
extern "C" fn get_set_iterator(vm: &Vm, value: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    SetIterator::get_iterator_without_running_code(vm, realm, Value::from_bits(value))
        .map_or(Value::EMPTY, |iterator| Value::from_object(iterator.upcast::<Object>()))
        .0
}

/// The array iterator that GetIterator gets for `value` without running any code, or the empty value.
#[jit_abi]
extern "C" fn get_array_iterator(vm: &Vm, value: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    ArrayIterator::get_iterator_without_running_code(vm, realm, Value::from_bits(value))
        .map_or(Value::EMPTY, |iterator| Value::from_object(iterator.upcast::<Object>()))
        .0
}

/// `string.toLowerCase()`.
#[jit_abi]
extern "C" fn string_to_lowercase(vm: &Vm, string_value: u64) -> u64 {
    StringPrototype::to_lowercase_string(vm, string(string_value).as_string()).0
}

/// `string.toUpperCase()`.
#[jit_abi]
extern "C" fn string_to_uppercase(vm: &Vm, string_value: u64) -> u64 {
    StringPrototype::to_uppercase_string(vm, string(string_value).as_string()).0
}

/// `string.lastIndexOf(search_string, position)`.
#[jit_abi]
extern "C" fn string_last_index_of(_vm: &Vm, string_value: u64, search_string: u64, position: i32) -> u64 {
    let (string_value, search_string) = (string(string_value), string(search_string));
    int32(StringPrototype::last_index_of_string(
        string_value.as_string(),
        search_string.as_string(),
        position,
    ))
}

/// `string.includes(search_string, position)`.
#[jit_abi]
extern "C" fn string_includes(_vm: &Vm, string_value: u64, search_string: u64, position: i32) -> u64 {
    let (string_value, search_string) = (string(string_value), string(search_string));
    u64::from(StringPrototype::includes_string(
        string_value.as_string(),
        search_string.as_string(),
        position,
    ))
}

/// `string.startsWith(search_string, position)`.
#[jit_abi]
extern "C" fn string_starts_with(_vm: &Vm, string_value: u64, search_string: u64, position: i32) -> u64 {
    let (string_value, search_string) = (string(string_value), string(search_string));
    u64::from(StringPrototype::starts_with_string(
        string_value.as_string(),
        search_string.as_string(),
        position,
    ))
}

/// `string.endsWith(search_string, end_position)`.
#[jit_abi]
extern "C" fn string_ends_with(_vm: &Vm, string_value: u64, search_string: u64, end_position: i32) -> u64 {
    let (string_value, search_string) = (string(string_value), string(search_string));
    u64::from(StringPrototype::ends_with_string(
        string_value.as_string(),
        search_string.as_string(),
        end_position,
    ))
}

/// `string.slice(start, end)`.
#[jit_abi]
extern "C" fn string_slice(vm: &Vm, string_value: u64, start: i32, end: i32) -> u64 {
    StringPrototype::slice_string(vm, string(string_value).as_string(), start, end).0
}

/// `string.substring(start, end)`.
#[jit_abi]
extern "C" fn string_substring(vm: &Vm, string_value: u64, start: i32, end: i32) -> u64 {
    StringPrototype::substring_string(vm, string(string_value).as_string(), start, end).0
}

/// `string.substr(start, length)`.
#[jit_abi]
extern "C" fn string_substr(vm: &Vm, string_value: u64, start: i32, length: i32) -> u64 {
    StringPrototype::substr_string(
        vm,
        string(string_value).as_string(),
        f64::from(start),
        Some(f64::from(length)),
    )
    .0
}

/// `string.trim()`.
#[jit_abi]
extern "C" fn string_trim(vm: &Vm, string_value: u64) -> u64 {
    trim_primitive_string(vm, string(string_value).as_string(), TrimMode::Both).0
}

/// `string.trimStart()`.
#[jit_abi]
extern "C" fn string_trim_start(vm: &Vm, string_value: u64) -> u64 {
    trim_primitive_string(vm, string(string_value).as_string(), TrimMode::Left).0
}

/// `string.trimEnd()`.
#[jit_abi]
extern "C" fn string_trim_end(vm: &Vm, string_value: u64) -> u64 {
    trim_primitive_string(vm, string(string_value).as_string(), TrimMode::Right).0
}

/// The empty value, for a helper that takes the steps of a builtin where they run no code and that declines, which JIT
/// code then calls the builtin for. Counted for tests (see `jit.helperDeclineCount()`).
fn declined(vm: &Vm) -> u64 {
    vm.jit.count_helper_decline();
    Value::EMPTY.0
}

/// The result of a function of the runtime that takes the steps of a builtin where they run no code and throw nothing,
/// or the empty value where it does not take them (see `declined()`).
fn running_no_code(vm: &Vm, result: Option<Value>) -> u64 {
    match result {
        Some(value) => value.0,
        None => declined(vm),
    }
}

/// `string.replace(search_value, replace_value)` where it runs no code (see
/// `StringPrototype::replace_running_no_code()`). The empty value otherwise.
#[jit_abi]
extern "C" fn string_replace(vm: &Vm, string_value: u64, search_value: u64, replace_value: u64) -> u64 {
    running_no_code(
        vm,
        StringPrototype::replace_running_no_code(
            vm,
            string(string_value).as_string(),
            Value::from_bits(search_value),
            Value::from_bits(replace_value),
        ),
    )
}

/// `string.replaceAll(search_value, replace_value)` where it runs no code (see
/// `StringPrototype::replace_all_running_no_code()`). The empty value otherwise.
#[jit_abi]
extern "C" fn string_replace_all(vm: &Vm, string_value: u64, search_value: u64, replace_value: u64) -> u64 {
    running_no_code(
        vm,
        StringPrototype::replace_all_running_no_code(
            vm,
            string(string_value).as_string(),
            Value::from_bits(search_value),
            Value::from_bits(replace_value),
        ),
    )
}

/// `string.match(regexp)` where it runs no code (see `StringPrototype::match_running_no_code()`). The empty value
/// otherwise.
#[jit_abi]
extern "C" fn string_match(vm: &Vm, string_value: u64, regexp: u64) -> u64 {
    running_no_code(
        vm,
        StringPrototype::match_running_no_code(vm, string(string_value).as_string(), Value::from_bits(regexp)),
    )
}

/// `string.search(regexp)` where it runs no code (see `StringPrototype::search_running_no_code()`). The empty value
/// otherwise.
#[jit_abi]
extern "C" fn string_search(vm: &Vm, string_value: u64, regexp: u64) -> u64 {
    running_no_code(
        vm,
        StringPrototype::search_running_no_code(vm, string(string_value).as_string(), Value::from_bits(regexp)),
    )
}

/// `string.matchAll(regexp)` where it runs no code (see `StringPrototype::match_all_running_no_code()`). The empty
/// value otherwise.
#[jit_abi]
extern "C" fn string_match_all(vm: &Vm, string_value: u64, regexp: u64) -> u64 {
    running_no_code(
        vm,
        StringPrototype::match_all_running_no_code(vm, string(string_value).as_string(), Value::from_bits(regexp)),
    )
}

/// `string.split(separator, limit)` for a limit that is absent (the empty value) or anything else, where it runs no
/// code (see `StringPrototype::split_running_no_code()`). The empty value otherwise.
#[jit_abi]
extern "C" fn string_split(vm: &Vm, string_value: u64, separator: u64, limit: u64) -> u64 {
    let limit = match Value::from_bits(limit) {
        absent if absent == Value::EMPTY => Value::UNDEFINED,
        limit => limit,
    };
    running_no_code(
        vm,
        StringPrototype::split_running_no_code(
            vm,
            string(string_value).as_string(),
            Value::from_bits(separator),
            limit,
        ),
    )
}

/// `string.localeCompare(that_value)`, or the empty value where the comparison needs the default collator of the realm
/// and the realm has not made it yet.
#[jit_abi]
extern "C" fn string_locale_compare(vm: &Vm, string_value: u64, that_value: u64) -> u64 {
    StringPrototype::locale_compare_strings(
        vm,
        string(string_value).as_string(),
        string(that_value).as_string(),
        false,
    )
    .must()
    .unwrap_or(Value::EMPTY)
    .0
}

/// `string.toLocaleLowerCase()`, which maps the case for the default locale.
#[jit_abi]
extern "C" fn string_to_locale_lowercase(vm: &Vm, string_value: u64) -> u64 {
    transform_case_string(
        vm,
        string(string_value).as_string(),
        Value::UNDEFINED,
        TargetCase::Lower,
    )
    .must()
    .0
}

/// `string.toLocaleUpperCase()`, which maps the case for the default locale.
#[jit_abi]
extern "C" fn string_to_locale_uppercase(vm: &Vm, string_value: u64) -> u64 {
    transform_case_string(
        vm,
        string(string_value).as_string(),
        Value::UNDEFINED,
        TargetCase::Upper,
    )
    .must()
    .0
}

/// StringPad(string, max_length, fill_string, placement), for a fill string that is absent (the empty value) or no
/// object, or the empty value for objects, whose conversion may run code, and where the builtin throws: for symbols,
/// and where the result is too long for a string.
fn pad(vm: &Vm, string_value: u64, max_length: i32, fill_string: u64, placement: PadPlacement) -> u64 {
    let fill_string = match Value::from_bits(fill_string) {
        absent if absent == Value::EMPTY => Value::UNDEFINED,
        object if object.is_object() => return Value::EMPTY.0,
        fill_string => fill_string,
    };
    pad_string(
        vm,
        string(string_value).as_string(),
        Value::from_i32(max_length),
        fill_string,
        placement,
    )
    .unwrap_or(Value::EMPTY)
    .0
}

/// `string.padStart(max_length, fill_string)`, or the empty value (see `pad()`).
#[jit_abi]
extern "C" fn string_pad_start(vm: &Vm, string_value: u64, max_length: i32, fill_string: u64) -> u64 {
    pad(vm, string_value, max_length, fill_string, PadPlacement::Start)
}

/// `string.padEnd(max_length, fill_string)`, or the empty value (see `pad()`).
#[jit_abi]
extern "C" fn string_pad_end(vm: &Vm, string_value: u64, max_length: i32, fill_string: u64) -> u64 {
    pad(vm, string_value, max_length, fill_string, PadPlacement::End)
}

/// `Symbol(description)`, for a description that is a string or absent (the empty value) or undefined, or the empty
/// value for other descriptions, whose conversion may run code.
#[jit_abi]
extern "C" fn symbol(vm: &Vm, _receiver: u64, description: u64) -> u64 {
    let description = Value::from_bits(description);
    if description == Value::EMPTY || description.is_undefined() {
        return SymbolConstructor::create_symbol(vm, None).0;
    }
    if !description.is_string() {
        return Value::EMPTY.0;
    }
    SymbolConstructor::create_symbol(vm, Some(description.as_string().utf16_string())).0
}

/// `symbol.toString()` of a symbol, or the empty value for other `this` values.
#[jit_abi]
extern "C" fn symbol_to_string(vm: &Vm, symbol: u64) -> u64 {
    let symbol = Value::from_bits(symbol);
    if !symbol.is_symbol() {
        return Value::EMPTY.0;
    }
    SymbolPrototype::descriptive_string(vm, symbol.as_symbol()).0
}

/// `regexp.test(string)`, or the empty value when the call needs the ordinary path.
#[jit_abi]
extern "C" fn regexp_test(vm: &Vm, regexp: u64, string_value: u64) -> u64 {
    let receiver = Value::from_bits(regexp);
    if !receiver.is_object() {
        return Value::EMPTY.0;
    }
    RegExpPrototype::test_running_no_code(vm, receiver.as_object(), string(string_value).as_string())
        .ok()
        .flatten()
        .unwrap_or(Value::EMPTY)
        .0
}

/// `regexp.exec(string)`, for a RegExp object `regexp` whose exec runs no code (see
/// `regexp_builtin_exec_running_no_code()`).
#[jit_abi]
extern "C" fn regexp_exec(vm: &Vm, regexp: u64, string_value: u64) -> u64 {
    regexp_builtin_exec_running_no_code(vm, Value::from_bits(regexp), string(string_value).as_string())
        .map_or(Value::EMPTY.0, |result| result.0)
}

/// `regexp[Symbol.match](string)`, or the empty value where it would run code or throw.
#[jit_abi]
extern "C" fn regexp_symbol_match(vm: &Vm, regexp: u64, string_value: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let Some(regexp) = RegExpPrototype::known_unmodified_regexp(realm, Value::from_bits(regexp)) else {
        return declined(vm);
    };
    running_no_code(
        vm,
        RegExpPrototype::symbol_match_fast_path(vm, realm, regexp, string(string_value).as_string()).ok(),
    )
}

/// `regexp[Symbol.search](string)`, or the empty value where it would run code or throw.
#[jit_abi]
extern "C" fn regexp_symbol_search(vm: &Vm, regexp: u64, string_value: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let Some(regexp) = RegExpPrototype::known_unmodified_regexp(realm, Value::from_bits(regexp)) else {
        return declined(vm);
    };
    running_no_code(
        vm,
        RegExpPrototype::symbol_search_fast_path(vm, regexp, string(string_value).as_string()).ok(),
    )
}

/// `regexp[Symbol.replace](string, replace_string)` of a string replacement, or the empty value where it would run
/// code or throw.
#[jit_abi]
extern "C" fn regexp_symbol_replace(vm: &Vm, regexp: u64, string_value: u64, replace_string: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let Some(regexp) = RegExpPrototype::known_unmodified_regexp(realm, Value::from_bits(regexp)) else {
        return declined(vm);
    };
    let string_value = string(string_value).as_string();
    let replace_string = string(replace_string).as_string();
    let Some(replacement) = StringPrototype::literal_replacement_that_fits(string_value, &replace_string) else {
        return declined(vm);
    };
    running_no_code(
        vm,
        RegExpPrototype::symbol_replace_running_no_code(vm, realm, regexp, string_value, replacement)
            .ok()
            .flatten(),
    )
}

/// `regexp[Symbol.split](string, limit)`, for a limit that is a number or absent (the empty value) or undefined, or the
/// empty value where it would run code or throw.
#[jit_abi]
extern "C" fn regexp_symbol_split(vm: &Vm, regexp: u64, string_value: u64, limit: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let Some(regexp) = RegExpPrototype::known_unmodified_regexp(realm, Value::from_bits(regexp)) else {
        return declined(vm);
    };
    let limit = match Value::from_bits(limit) {
        absent if absent == Value::EMPTY => Value::UNDEFINED,
        limit => limit,
    };
    running_no_code(
        vm,
        RegExpPrototype::symbol_split_running_no_code(vm, realm, regexp, string(string_value).as_string(), limit)
            .ok()
            .flatten(),
    )
}

/// `regexp[Symbol.matchAll](string)`, or the empty value where it would run code or throw.
#[jit_abi]
extern "C" fn regexp_symbol_match_all(vm: &Vm, regexp: u64, string_value: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let Some(regexp) = RegExpPrototype::known_unmodified_regexp(realm, Value::from_bits(regexp)) else {
        return declined(vm);
    };
    running_no_code(
        vm,
        RegExpPrototype::symbol_match_all_fast_path(vm, realm, regexp, string(string_value).as_string()).ok(),
    )
}

/// `iterator.next()` of a RegExp String iterator, or the empty value for other receivers, and where it would run code,
/// or throw (see `RegExpStringIteratorPrototype::step()`).
#[jit_abi]
extern "C" fn regexp_string_iterator_next(vm: &Vm, iterator: u64) -> u64 {
    let Some(iterator) = this_object::<RegExpStringIterator>(iterator) else {
        return declined(vm);
    };
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    running_no_code(
        vm,
        RegExpStringIteratorPrototype::step(vm, realm, iterator, true)
            .ok()
            .flatten(),
    )
}

/// Whether the RegExp object a `this` value is has `flag`, as the getter of the flag returns it, or the empty value if
/// it is no RegExp object.
fn regexp_flag(regexp: u64, flag: RegExpFlags) -> u64 {
    this_object::<RegExpObject>(regexp)
        .map_or(Value::EMPTY, |regexp| Value::from_bool(regexp.flag_bits().has(flag)))
        .0
}

/// `regexp.hasIndices`.
#[jit_abi]
extern "C" fn regexp_has_indices(_vm: &Vm, regexp: u64) -> u64 {
    regexp_flag(regexp, RegExpFlags::HAS_INDICES)
}

/// `regexp.global`.
#[jit_abi]
extern "C" fn regexp_global(_vm: &Vm, regexp: u64) -> u64 {
    regexp_flag(regexp, RegExpFlags::GLOBAL)
}

/// `regexp.ignoreCase`.
#[jit_abi]
extern "C" fn regexp_ignore_case(_vm: &Vm, regexp: u64) -> u64 {
    regexp_flag(regexp, RegExpFlags::IGNORE_CASE)
}

/// `regexp.multiline`.
#[jit_abi]
extern "C" fn regexp_multiline(_vm: &Vm, regexp: u64) -> u64 {
    regexp_flag(regexp, RegExpFlags::MULTILINE)
}

/// `regexp.dotAll`.
#[jit_abi]
extern "C" fn regexp_dot_all(_vm: &Vm, regexp: u64) -> u64 {
    regexp_flag(regexp, RegExpFlags::DOT_ALL)
}

/// `regexp.unicode`.
#[jit_abi]
extern "C" fn regexp_unicode(_vm: &Vm, regexp: u64) -> u64 {
    regexp_flag(regexp, RegExpFlags::UNICODE)
}

/// `regexp.unicodeSets`.
#[jit_abi]
extern "C" fn regexp_unicode_sets(_vm: &Vm, regexp: u64) -> u64 {
    regexp_flag(regexp, RegExpFlags::UNICODE_SETS)
}

/// `regexp.sticky`.
#[jit_abi]
extern "C" fn regexp_sticky(_vm: &Vm, regexp: u64) -> u64 {
    regexp_flag(regexp, RegExpFlags::STICKY)
}

/// A field of the time of a Temporal.PlainTime `this` value, or the empty value if it is no PlainTime.
fn plain_time_field(plain_time: u64, field: impl FnOnce(&Time) -> i32) -> u64 {
    this_object::<PlainTime>(plain_time)
        .map_or(Value::EMPTY, |plain_time| Value::from_i32(field(&plain_time.time())))
        .0
}

/// A field of the time of a Temporal.PlainDateTime `this` value, or the empty value if it is no PlainDateTime.
fn plain_date_time_field(plain_date_time: u64, field: impl FnOnce(&Time) -> i32) -> u64 {
    this_object::<PlainDateTime>(plain_date_time)
        .map_or(Value::EMPTY, |plain_date_time| {
            Value::from_i32(field(&plain_date_time.iso_date_time().time))
        })
        .0
}

/// `duration.years`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_years(_vm: &Vm, duration: u64) -> u64 {
    this_object::<Duration>(duration)
        .map_or(Value::EMPTY, |duration| Value::from_f64(duration.years()))
        .0
}

/// `duration.months`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_months(_vm: &Vm, duration: u64) -> u64 {
    this_object::<Duration>(duration)
        .map_or(Value::EMPTY, |duration| Value::from_f64(duration.months()))
        .0
}

/// `duration.weeks`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_weeks(_vm: &Vm, duration: u64) -> u64 {
    this_object::<Duration>(duration)
        .map_or(Value::EMPTY, |duration| Value::from_f64(duration.weeks()))
        .0
}

/// `duration.days`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_days(_vm: &Vm, duration: u64) -> u64 {
    this_object::<Duration>(duration)
        .map_or(Value::EMPTY, |duration| Value::from_f64(duration.days()))
        .0
}

/// `duration.hours`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_hours(_vm: &Vm, duration: u64) -> u64 {
    this_object::<Duration>(duration)
        .map_or(Value::EMPTY, |duration| Value::from_f64(duration.hours()))
        .0
}

/// `duration.minutes`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_minutes(_vm: &Vm, duration: u64) -> u64 {
    this_object::<Duration>(duration)
        .map_or(Value::EMPTY, |duration| Value::from_f64(duration.minutes()))
        .0
}

/// `duration.seconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_seconds(_vm: &Vm, duration: u64) -> u64 {
    this_object::<Duration>(duration)
        .map_or(Value::EMPTY, |duration| Value::from_f64(duration.seconds()))
        .0
}

/// `duration.milliseconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_milliseconds(_vm: &Vm, duration: u64) -> u64 {
    this_object::<Duration>(duration)
        .map_or(Value::EMPTY, |duration| Value::from_f64(duration.milliseconds()))
        .0
}

/// `duration.microseconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_microseconds(_vm: &Vm, duration: u64) -> u64 {
    this_object::<Duration>(duration)
        .map_or(Value::EMPTY, |duration| Value::from_f64(duration.microseconds()))
        .0
}

/// `duration.nanoseconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_nanoseconds(_vm: &Vm, duration: u64) -> u64 {
    this_object::<Duration>(duration)
        .map_or(Value::EMPTY, |duration| Value::from_f64(duration.nanoseconds()))
        .0
}

/// `instant.epochMilliseconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_instant_epoch_milliseconds(_vm: &Vm, instant: u64) -> u64 {
    this_object::<Instant>(instant)
        .map_or(Value::EMPTY, |instant| {
            epoch_milliseconds(instant.epoch_nanoseconds().big_integer())
        })
        .0
}

/// `zonedDateTime.epochMilliseconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_zoned_date_time_epoch_milliseconds(_vm: &Vm, zoned_date_time: u64) -> u64 {
    this_object::<ZonedDateTime>(zoned_date_time)
        .map_or(Value::EMPTY, |zoned_date_time| {
            epoch_milliseconds(zoned_date_time.epoch_nanoseconds().big_integer())
        })
        .0
}

/// `plainTime.hour`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_hour(_vm: &Vm, plain_time: u64) -> u64 {
    plain_time_field(plain_time, |time| i32::from(time.hour))
}

/// `plainTime.minute`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_minute(_vm: &Vm, plain_time: u64) -> u64 {
    plain_time_field(plain_time, |time| i32::from(time.minute))
}

/// `plainTime.second`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_second(_vm: &Vm, plain_time: u64) -> u64 {
    plain_time_field(plain_time, |time| i32::from(time.second))
}

/// `plainTime.millisecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_millisecond(_vm: &Vm, plain_time: u64) -> u64 {
    plain_time_field(plain_time, |time| i32::from(time.millisecond))
}

/// `plainTime.microsecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_microsecond(_vm: &Vm, plain_time: u64) -> u64 {
    plain_time_field(plain_time, |time| i32::from(time.microsecond))
}

/// `plainTime.nanosecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_nanosecond(_vm: &Vm, plain_time: u64) -> u64 {
    plain_time_field(plain_time, |time| i32::from(time.nanosecond))
}

/// `plainDateTime.hour`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_hour(_vm: &Vm, plain_date_time: u64) -> u64 {
    plain_date_time_field(plain_date_time, |time| i32::from(time.hour))
}

/// `plainDateTime.minute`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_minute(_vm: &Vm, plain_date_time: u64) -> u64 {
    plain_date_time_field(plain_date_time, |time| i32::from(time.minute))
}

/// `plainDateTime.second`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_second(_vm: &Vm, plain_date_time: u64) -> u64 {
    plain_date_time_field(plain_date_time, |time| i32::from(time.second))
}

/// `plainDateTime.millisecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_millisecond(_vm: &Vm, plain_date_time: u64) -> u64 {
    plain_date_time_field(plain_date_time, |time| i32::from(time.millisecond))
}

/// `plainDateTime.microsecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_microsecond(_vm: &Vm, plain_date_time: u64) -> u64 {
    plain_date_time_field(plain_date_time, |time| i32::from(time.microsecond))
}

/// `plainDateTime.nanosecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_nanosecond(_vm: &Vm, plain_date_time: u64) -> u64 {
    plain_date_time_field(plain_date_time, |time| i32::from(time.nanosecond))
}

/// `array.concat(argument)`, or the empty value where the call needs the ordinary path.
#[jit_abi]
extern "C" fn array_concat(vm: &Vm, receiver: u64, argument: u64) -> u64 {
    crate::runtime::array_prototype::try_concat_arrays(vm, Value::from_bits(receiver), Value::from_bits(argument))
        .unwrap_or(Value::EMPTY)
        .0
}

/// `ArraySpeciesCreate(originalArray, length)` of the builtins written in JavaScript, where it is ArrayCreate(length)
/// in the calling realm, whose abstract operation the builder checked it is, or the empty value.
#[jit_abi]
extern "C" fn array_species_create(vm: &Vm, _receiver: u64, original_array: u64, length: i32) -> u64 {
    let original_array = Value::from_bits(original_array);
    // NB: The builtins pass an object and a length from ToLength, which is never negative.
    if length < 0 || !original_array.is_object() {
        return Value::EMPTY.0;
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    if !crate::runtime::array_prototype::array_species_create_is_array_create(vm, realm, &original_array.as_object()) {
        return Value::EMPTY.0;
    }
    // NB: ArrayCreate throws only for lengths above 2^32 - 1.
    let array = Array::create(vm, realm, length as u64, None).must();
    crate::runtime::intrinsics::reserve_species_array_elements(&array, length as u64);
    Value::from_object(array).0
}

/// `array.includes(search_element, from_index)` of a simple packed array, or the empty value.
#[jit_abi]
extern "C" fn array_includes(_vm: &Vm, receiver: u64, search_element: u64, from_index: i32) -> u64 {
    search_array(receiver, search_element, from_index, true)
}

/// `array.indexOf(search_element, from_index)` of a simple packed array, or the empty value.
#[jit_abi]
extern "C" fn array_index_of(_vm: &Vm, receiver: u64, search_element: u64, from_index: i32) -> u64 {
    search_array(receiver, search_element, from_index, false)
}

fn search_array(receiver: u64, search_element: u64, from_index: i32, includes: bool) -> u64 {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return Value::EMPTY.0;
    }
    crate::runtime::array_prototype::try_search_array(
        receiver.as_object(),
        Value::from_bits(search_element),
        from_index,
        includes,
    )
    .unwrap_or(Value::EMPTY)
    .0
}

/// `array.join(separator)` of a simple packed array of primitives that convert without running code, for an
/// undefined or string separator, or the empty value.
#[jit_abi]
extern "C" fn array_join(vm: &Vm, receiver: u64, separator: u64) -> u64 {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return Value::EMPTY.0;
    }
    // NB: Calls that pass no separator pass the empty value, which stands for undefined here.
    let separator = Value::from_bits(separator);
    let separator = if separator.is_empty() {
        Value::UNDEFINED
    } else {
        separator
    };
    crate::runtime::array_prototype::try_join_array(vm, receiver.as_object(), separator)
        .unwrap_or(Value::EMPTY)
        .0
}

/// `array.unshift(item)`, or the empty value where the call needs the ordinary path.
#[jit_abi]
extern "C" fn array_unshift(_vm: &Vm, receiver: u64, item: u64) -> u64 {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return Value::EMPTY.0;
    }
    crate::runtime::array_prototype::try_unshift_array(receiver.as_object(), [Value::from_bits(item)].into_iter())
        .unwrap_or(Value::EMPTY)
        .0
}

/// `BigInt(value)` of an integral number or a BigInt, which converts without running code or throwing, or the
/// empty value.
#[jit_abi]
extern "C" fn bigint_of_value(vm: &Vm, _receiver: u64, value: u64) -> u64 {
    let value = Value::from_bits(value);
    if value.is_bigint() {
        return value.0;
    }
    if !value.is_number() || !value.is_integral_number() {
        return Value::EMPTY.0;
    }
    Value::from_bigint(number_to_bigint(vm, value).must()).0
}

/// `BigInt.asIntN(bits, bigint)` of a BigInt and a non-negative number of bits, or the empty value.
#[jit_abi]
extern "C" fn bigint_as_int_n(vm: &Vm, _receiver: u64, bits: i32, bigint: u64) -> u64 {
    bigint_modulo(vm, bits, bigint, big_int_algorithms::as_int_n)
}

/// `BigInt.asUintN(bits, bigint)` of a BigInt and a non-negative number of bits, or the empty value.
#[jit_abi]
extern "C" fn bigint_as_uint_n(vm: &Vm, _receiver: u64, bits: i32, bigint: u64) -> u64 {
    bigint_modulo(vm, bits, bigint, big_int_algorithms::as_uint_n)
}

/// The BigInt `bigint` modulo 2^`bits` by `modulo`, for steps where ToIndex and ToBigInt convert nothing.
fn bigint_modulo(
    vm: &Vm,
    bits: i32,
    bigint: u64,
    modulo: fn(u64, &SignedBigInteger) -> Result<SignedBigInteger, NumericOperationError>,
) -> u64 {
    let bigint = Value::from_bits(bigint);
    let Ok(bits) = u64::try_from(bits) else {
        return Value::EMPTY.0;
    };
    if !bigint.is_bigint() {
        return Value::EMPTY.0;
    }
    match modulo(bits, bigint.as_bigint().big_integer()) {
        Ok(result) => Value::from_bigint(BigInt::create(vm, result)).0,
        Err(_) => Value::EMPTY.0,
    }
}

/// `array.slice(start, end)` of a simple packed array, or the empty value where the call needs the ordinary path.
#[jit_abi]
extern "C" fn array_slice(vm: &Vm, receiver: u64, start: i32, end: i32) -> u64 {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return Value::EMPTY.0;
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    crate::runtime::array_prototype::try_slice_packed_array(vm, realm, receiver.as_object(), start, end)
        .unwrap_or(Value::EMPTY)
        .0
}

/// `array.shift()`, or the empty value where the call needs the ordinary path.
#[jit_abi]
extern "C" fn array_shift(_vm: &Vm, receiver: u64) -> u64 {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return Value::EMPTY.0;
    }
    crate::runtime::array_prototype::try_shift_array(receiver.as_object())
        .unwrap_or(Value::EMPTY)
        .0
}

/// `array.reverse()`, or the empty value where the call needs the ordinary path.
#[jit_abi]
extern "C" fn array_reverse(_vm: &Vm, receiver: u64) -> u64 {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return Value::EMPTY.0;
    }
    crate::runtime::array_prototype::try_reverse_array(receiver.as_object())
        .unwrap_or(Value::EMPTY)
        .0
}

/// Number.prototype.toString on a primitive number. Leave unboxing, coercion and errors to the builtin.
#[jit_abi]
extern "C" fn number_to_string(vm: &Vm, receiver: u64, radix: i32) -> u64 {
    let number = Value::from_bits(receiver);
    if !number.is_number() || !(2..=36).contains(&radix) {
        return Value::EMPTY.0;
    }
    NumberPrototype::to_string_with_radix(vm, number, radix as u32).0
}

/// ToIntegerOrInfinity of a digit count that is absent (the empty value) or undefined, as None, or of a number, or
/// None inside the Option for other values, whose conversion may run code.
fn digit_count(value: u64) -> Option<Option<f64>> {
    let value = Value::from_bits(value);
    if value.is_empty() || value.is_undefined() {
        return Some(None);
    }
    if !value.is_number() {
        return None;
    }
    Some(Some(to_integer_or_infinity(value.as_f64())))
}

/// `x.toFixed(fraction_digits)` of a number or Number object, or the empty value where the builtin throws or the
/// conversion of the digit count may run code.
#[jit_abi]
extern "C" fn number_to_fixed(vm: &Vm, receiver: u64, fraction_digits: u64) -> u64 {
    let Some(number) = number_prototype::number_value(Value::from_bits(receiver)) else {
        return Value::EMPTY.0;
    };
    let Some(fraction_digits) = digit_count(fraction_digits) else {
        return Value::EMPTY.0;
    };
    NumberPrototype::fixed_string(vm, number, fraction_digits.unwrap_or(0.0))
        .unwrap_or(Value::EMPTY)
        .0
}

/// `x.toPrecision(precision)` of a number or Number object, or the empty value (see `number_to_fixed()`).
#[jit_abi]
extern "C" fn number_to_precision(vm: &Vm, receiver: u64, precision: u64) -> u64 {
    let Some(number) = number_prototype::number_value(Value::from_bits(receiver)) else {
        return Value::EMPTY.0;
    };
    let Some(precision) = digit_count(precision) else {
        return Value::EMPTY.0;
    };
    NumberPrototype::precision_string(vm, number, precision)
        .unwrap_or(Value::EMPTY)
        .0
}

/// `x.toExponential(fraction_digits)` of a number or Number object, or the empty value (see `number_to_fixed()`).
#[jit_abi]
extern "C" fn number_to_exponential(vm: &Vm, receiver: u64, fraction_digits: u64) -> u64 {
    let Some(number) = number_prototype::number_value(Value::from_bits(receiver)) else {
        return Value::EMPTY.0;
    };
    let Some(fraction_digits) = digit_count(fraction_digits) else {
        return Value::EMPTY.0;
    };
    NumberPrototype::exponential_string(vm, number, fraction_digits)
        .unwrap_or(Value::EMPTY)
        .0
}

/// The object of class `T` (a Map, a Set, ...) a `this` value is, if it is one. The builtins throw for other `this`
/// values.
fn this_object<T: GcCell + Extends<Object>>(value: u64) -> Option<Gc<T>> {
    let value = Value::from_bits(value);
    if !value.is_object() {
        return None;
    }
    value.as_object().downcast::<T>()
}

/// The Map a `this` value is, if it is one.
fn map(value: u64) -> Option<Gc<Map>> {
    this_object::<Map>(value)
}

/// `map.get(key)`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_get(_vm: &Vm, map_value: u64, key: u64) -> u64 {
    let Some(map) = map(map_value) else {
        return Value::EMPTY.0;
    };
    map.map_get(canonicalize_keyed_collection_key(Value::from_bits(key)))
        .unwrap_or(Value::UNDEFINED)
        .0
}

/// `map.has(key)`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_has(_vm: &Vm, map_value: u64, key: u64) -> u64 {
    let Some(map) = map(map_value) else {
        return Value::EMPTY.0;
    };
    Value::from_bool(map.map_has(canonicalize_keyed_collection_key(Value::from_bits(key)))).0
}

/// `map.set(key, value)`, or the empty value for an incompatible receiver.
#[jit_abi]
extern "C" fn map_set(vm: &Vm, map_value: u64, key: u64, value: u64) -> u64 {
    let Some(map) = map(map_value) else {
        return Value::EMPTY.0;
    };
    map.map_set(
        vm,
        canonicalize_keyed_collection_key(Value::from_bits(key)),
        Value::from_bits(value),
    );
    map_value
}

/// `map.delete(key)`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_delete(vm: &Vm, map_value: u64, key: u64) -> u64 {
    let Some(map) = map(map_value) else {
        return Value::EMPTY.0;
    };
    Value::from_bool(map.map_remove(vm, canonicalize_keyed_collection_key(Value::from_bits(key)))).0
}

/// `set.has(value)`, or the empty value if the `this` value is no Set.
#[jit_abi]
extern "C" fn set_has(_vm: &Vm, set_value: u64, value: u64) -> u64 {
    let Some(set) = this_object::<Set>(set_value) else {
        return Value::EMPTY.0;
    };
    Value::from_bool(set.set_has(canonicalize_keyed_collection_key(Value::from_bits(value)))).0
}

/// `set.add(value)`, or the empty value if the `this` value is no Set.
#[jit_abi]
extern "C" fn set_add(vm: &Vm, set_value: u64, value: u64) -> u64 {
    let Some(set) = this_object::<Set>(set_value) else {
        return Value::EMPTY.0;
    };
    set.set_add(vm, canonicalize_keyed_collection_key(Value::from_bits(value)));
    set_value
}

/// `set.delete(value)`, or the empty value if the `this` value is no Set.
#[jit_abi]
extern "C" fn set_delete(vm: &Vm, set_value: u64, value: u64) -> u64 {
    let Some(set) = this_object::<Set>(set_value) else {
        return Value::EMPTY.0;
    };
    Value::from_bool(set.set_remove(vm, canonicalize_keyed_collection_key(Value::from_bits(value)))).0
}

/// `weak_map.get(key)`, or the empty value if the `this` value is no WeakMap.
#[jit_abi]
extern "C" fn weak_map_get(_vm: &Vm, weak_map_value: u64, key: u64) -> u64 {
    let Some(weak_map) = this_object::<WeakMap>(weak_map_value) else {
        return Value::EMPTY.0;
    };
    let key = Value::from_bits(key);
    if !can_be_held_weakly(key) {
        return Value::UNDEFINED.0;
    }
    weak_map.weak_map_get(key.as_cell()).unwrap_or(Value::UNDEFINED).0
}

/// `weak_map.has(key)`, or the empty value if the `this` value is no WeakMap.
#[jit_abi]
extern "C" fn weak_map_has(_vm: &Vm, weak_map_value: u64, key: u64) -> u64 {
    let Some(weak_map) = this_object::<WeakMap>(weak_map_value) else {
        return Value::EMPTY.0;
    };
    let key = Value::from_bits(key);
    Value::from_bool(can_be_held_weakly(key) && weak_map.weak_map_has(key.as_cell())).0
}

/// `weak_map.set(key, value)`, or the empty value if the `this` value is no WeakMap or the key cannot be held weakly,
/// which the builtin throws for.
#[jit_abi]
extern "C" fn weak_map_set(vm: &Vm, weak_map_value: u64, key: u64, value: u64) -> u64 {
    let Some(weak_map) = this_object::<WeakMap>(weak_map_value) else {
        return Value::EMPTY.0;
    };
    let key = Value::from_bits(key);
    if !can_be_held_weakly(key) {
        return Value::EMPTY.0;
    }
    preserve_identity_of_value_held_weakly(key);
    weak_map.weak_map_set(vm, key.as_cell(), Value::from_bits(value));
    weak_map_value
}

/// `weak_set.has(value)`, or the empty value if the `this` value is no WeakSet.
#[jit_abi]
extern "C" fn weak_set_has(_vm: &Vm, weak_set_value: u64, value: u64) -> u64 {
    let Some(weak_set) = this_object::<WeakSet>(weak_set_value) else {
        return Value::EMPTY.0;
    };
    let value = Value::from_bits(value);
    Value::from_bool(can_be_held_weakly(value) && weak_set.weak_set_has(value.as_cell())).0
}

/// `weak_set.add(value)`, or the empty value if the `this` value is no WeakSet or the value cannot be held weakly, which
/// the builtin throws for.
#[jit_abi]
extern "C" fn weak_set_add(vm: &Vm, weak_set_value: u64, value: u64) -> u64 {
    let Some(weak_set) = this_object::<WeakSet>(weak_set_value) else {
        return Value::EMPTY.0;
    };
    let value = Value::from_bits(value);
    if !can_be_held_weakly(value) {
        return Value::EMPTY.0;
    }
    preserve_identity_of_value_held_weakly(value);
    weak_set.weak_set_add(vm, value.as_cell());
    weak_set_value
}

/// `map.size`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_size(_vm: &Vm, map_value: u64) -> u64 {
    let Some(map) = map(map_value) else {
        return Value::EMPTY.0;
    };
    Value::from_f64(map.map_size() as f64).0
}

/// `set.size`, or the empty value if the `this` value is no Set.
#[jit_abi]
extern "C" fn set_size(_vm: &Vm, set_value: u64) -> u64 {
    let Some(set) = this_object::<Set>(set_value) else {
        return Value::EMPTY.0;
    };
    Value::from_f64(set.set_size() as f64).0
}

/// The Map iterator of `kind` that %Map.prototype.entries%, `keys` or `values` of the realm makes for `map_value`, or the
/// empty value if it is no Map.
fn map_iterator(vm: &Vm, map_value: u64, kind: PropertyKind) -> u64 {
    let Some(map) = map(map_value) else {
        return Value::EMPTY.0;
    };
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    Value::from_object(MapIterator::create(vm, realm, map, kind).upcast::<Object>()).0
}

/// `map.entries()`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_entries(vm: &Vm, map_value: u64) -> u64 {
    map_iterator(vm, map_value, PropertyKind::KeyAndValue)
}

/// `map.keys()`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_keys(vm: &Vm, map_value: u64) -> u64 {
    map_iterator(vm, map_value, PropertyKind::Key)
}

/// `map.values()`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_values(vm: &Vm, map_value: u64) -> u64 {
    map_iterator(vm, map_value, PropertyKind::Value)
}

/// The Set iterator of `kind` that %Set.prototype.values% or `entries` of the realm makes for `set_value`, or the empty
/// value if it is no Set.
fn set_iterator(vm: &Vm, set_value: u64, kind: PropertyKind) -> u64 {
    let Some(set) = this_object::<Set>(set_value) else {
        return Value::EMPTY.0;
    };
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    Value::from_object(SetIterator::create(vm, realm, set, kind).upcast::<Object>()).0
}

/// `set.values()`, which is also `set.keys()`, or the empty value if the `this` value is no Set.
#[jit_abi]
extern "C" fn set_values(vm: &Vm, set_value: u64) -> u64 {
    set_iterator(vm, set_value, PropertyKind::Value)
}

/// `set.entries()`, or the empty value if the `this` value is no Set.
#[jit_abi]
extern "C" fn set_entries(vm: &Vm, set_value: u64) -> u64 {
    set_iterator(vm, set_value, PropertyKind::KeyAndValue)
}

/// The array iterator of `kind` that %Array.prototype.entries%, `keys` or `values` of the realm makes for `object`, or
/// the empty value if it is no object, which ToObject would make a new one of.
fn array_iterator(vm: &Vm, object: u64, kind: PropertyKind) -> u64 {
    let object = Value::from_bits(object);
    if !object.is_object() {
        return Value::EMPTY.0;
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    Value::from_object(ArrayIterator::create(vm, realm, object, kind).upcast::<Object>()).0
}

/// `array.entries()` of an object, or the empty value.
#[jit_abi]
extern "C" fn array_entries(vm: &Vm, object: u64) -> u64 {
    array_iterator(vm, object, PropertyKind::KeyAndValue)
}

/// `array.keys()` of an object, or the empty value.
#[jit_abi]
extern "C" fn array_keys(vm: &Vm, object: u64) -> u64 {
    array_iterator(vm, object, PropertyKind::Key)
}

/// `array.values()` of an object, or the empty value.
#[jit_abi]
extern "C" fn array_values(vm: &Vm, object: u64) -> u64 {
    array_iterator(vm, object, PropertyKind::Value)
}

/// The array iterator of `kind` that %TypedArray%.prototype.entries, `keys` or `values` of the realm makes for
/// `typed_array`, or the empty value if it is no typed array, or one that ValidateTypedArray throws for.
fn typed_array_iterator(vm: &Vm, typed_array: u64, kind: PropertyKind) -> u64 {
    let typed_array = Value::from_bits(typed_array);
    let Some(typed_array_record) = typed_array
        .is_object()
        .then(|| typed_array_record_if_valid(&typed_array.as_object(), Order::SeqCst))
        .flatten()
    else {
        return Value::EMPTY.0;
    };
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let typed_array = Value::from_object(typed_array_record.object.upcast::<Object>());
    Value::from_object(ArrayIterator::create(vm, realm, typed_array, kind).upcast::<Object>()).0
}

/// `typed_array.entries()`, or the empty value.
#[jit_abi]
extern "C" fn typed_array_entries(vm: &Vm, typed_array: u64) -> u64 {
    typed_array_iterator(vm, typed_array, PropertyKind::KeyAndValue)
}

/// `typed_array.keys()`, or the empty value.
#[jit_abi]
extern "C" fn typed_array_keys(vm: &Vm, typed_array: u64) -> u64 {
    typed_array_iterator(vm, typed_array, PropertyKind::Key)
}

/// `typed_array.values()`, or the empty value.
#[jit_abi]
extern "C" fn typed_array_values(vm: &Vm, typed_array: u64) -> u64 {
    typed_array_iterator(vm, typed_array, PropertyKind::Value)
}

/// The iterator result object that the builtin `next` of Map, Set and String iterators makes of a step.
fn iterator_next_result(vm: &Vm, done: bool, value: Value) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    Value::from_object(create_iterator_result_object(vm, realm, value, done)).0
}

/// `map_iterator.next()`, or the empty value if the `this` value is no Map iterator.
#[jit_abi]
extern "C" fn map_iterator_next(vm: &Vm, iterator: u64) -> u64 {
    let Some(iterator) = this_object::<MapIterator>(iterator) else {
        return Value::EMPTY.0;
    };
    let (mut done, mut value) = (false, Value::UNDEFINED);
    iterator.next(vm, &mut done, &mut value).must();
    iterator_next_result(vm, done, value)
}

/// `set_iterator.next()`, or the empty value if the `this` value is no Set iterator.
#[jit_abi]
extern "C" fn set_iterator_next(vm: &Vm, iterator: u64) -> u64 {
    let Some(iterator) = this_object::<SetIterator>(iterator) else {
        return Value::EMPTY.0;
    };
    let (mut done, mut value) = (false, Value::UNDEFINED);
    iterator.next(vm, &mut done, &mut value).must();
    iterator_next_result(vm, done, value)
}

/// `string_iterator.next()`, or the empty value if the `this` value is no String iterator.
#[jit_abi]
extern "C" fn string_iterator_next(vm: &Vm, iterator: u64) -> u64 {
    let Some(iterator) = this_object::<StringIterator>(iterator) else {
        return Value::EMPTY.0;
    };
    let (mut done, mut value) = (false, Value::UNDEFINED);
    iterator.next(vm, &mut done, &mut value).must();
    iterator_next_result(vm, done, value)
}

/// The value of the next step of a Map iterator, whose builtin next method the runtime does not call to take it (see
/// `iterator_step_impl()`), or the empty value if the `this` value is no Map iterator, having done nothing, or if the
/// iterator has no entry left, having made it done, which next() does too: the slow path then takes the step, or
/// finishes the iteration.
#[jit_abi]
extern "C" fn map_iterator_step(vm: &Vm, iterator: u64) -> u64 {
    this_object::<MapIterator>(iterator)
        .and_then(|iterator| iterator.step(vm))
        .unwrap_or(Value::EMPTY)
        .0
}

/// The value of the next step of a Set iterator, like `map_iterator_step()`.
#[jit_abi]
extern "C" fn set_iterator_step(vm: &Vm, iterator: u64) -> u64 {
    this_object::<SetIterator>(iterator)
        .and_then(|iterator| iterator.step(vm))
        .unwrap_or(Value::EMPTY)
        .0
}

/// The value of the next step of a String iterator, like `map_iterator_step()`.
#[jit_abi]
extern "C" fn string_iterator_step(vm: &Vm, iterator: u64) -> u64 {
    this_object::<StringIterator>(iterator)
        .and_then(|iterator| iterator.step(vm))
        .unwrap_or(Value::EMPTY)
        .0
}

/// Whether another thread may change the length of `buffer`, a growable SharedArrayBuffer. The helpers of the getters
/// of its views decline: they are lookups, which compiled code may take out of a loop.
fn is_growable_shared_array_buffer(buffer: &ArrayBuffer) -> bool {
    buffer.is_shared_array_buffer() && !buffer.is_fixed_length()
}

/// `typed_array.byteLength`, or the empty value if the `this` value is no typed array or views a growable
/// SharedArrayBuffer.
#[jit_abi]
extern "C" fn typed_array_byte_length(_vm: &Vm, typed_array_value: u64) -> u64 {
    let Some(typed_array) = this_object::<TypedArrayBase>(typed_array_value)
        .filter(|typed_array| !is_growable_shared_array_buffer(&typed_array.viewed_array_buffer()))
    else {
        return Value::EMPTY.0;
    };
    typed_array_byte_length_value(&typed_array).0
}

/// `typed_array.byteOffset`, or the empty value if the `this` value is no typed array or views a growable
/// SharedArrayBuffer.
#[jit_abi]
extern "C" fn typed_array_byte_offset(_vm: &Vm, typed_array_value: u64) -> u64 {
    let Some(typed_array) = this_object::<TypedArrayBase>(typed_array_value)
        .filter(|typed_array| !is_growable_shared_array_buffer(&typed_array.viewed_array_buffer()))
    else {
        return Value::EMPTY.0;
    };
    typed_array_byte_offset_value(&typed_array).0
}

/// `data_view.buffer`, or the empty value if the `this` value is no DataView.
#[jit_abi]
extern "C" fn data_view_buffer(_vm: &Vm, data_view_value: u64) -> u64 {
    let Some(data_view) = this_object::<DataView>(data_view_value) else {
        return Value::EMPTY.0;
    };
    Value::from_object(data_view.viewed_array_buffer()).0
}

/// `data_view.byteLength`, or the empty value if the `this` value is no DataView or views a growable
/// SharedArrayBuffer.
#[jit_abi]
extern "C" fn data_view_byte_length(_vm: &Vm, data_view_value: u64) -> u64 {
    let Some(data_view) = this_object::<DataView>(data_view_value)
        .filter(|data_view| !is_growable_shared_array_buffer(&data_view.viewed_array_buffer()))
    else {
        return Value::EMPTY.0;
    };
    data_view_byte_length_value(data_view).0
}

/// `data_view.byteOffset`, or the empty value if the `this` value is no DataView or views a growable
/// SharedArrayBuffer.
#[jit_abi]
extern "C" fn data_view_byte_offset(_vm: &Vm, data_view_value: u64) -> u64 {
    let Some(data_view) = this_object::<DataView>(data_view_value)
        .filter(|data_view| !is_growable_shared_array_buffer(&data_view.viewed_array_buffer()))
    else {
        return Value::EMPTY.0;
    };
    data_view_byte_offset_value(data_view).0
}

/// `array_buffer.byteLength`, or the empty value if the `this` value is no ArrayBuffer or a shared one.
#[jit_abi]
extern "C" fn array_buffer_byte_length(_vm: &Vm, array_buffer_value: u64) -> u64 {
    this_object::<ArrayBuffer>(array_buffer_value)
        .and_then(|array_buffer| array_buffer_byte_length_value(&array_buffer))
        .unwrap_or(Value::EMPTY)
        .0
}

/// `new T(length)` of the typed array constructor T (the `this` value) as its construct() makes it, in the realm of T,
/// or the empty value if the `this` value is no typed array constructor, the length is negative or too long (checked
/// before the construct makes its error), or the buffer cannot be allocated.
#[jit_abi]
extern "C" fn new_typed_array(vm: &Vm, constructor_value: u64, length: i32) -> u64 {
    let Some(constructor) = this_object::<FunctionObject>(constructor_value) else {
        return Value::EMPTY.0;
    };
    let (Some(kind), Some(realm), Ok(length)) = (
        typed_array_constructor_kind(&constructor),
        constructor.realm(),
        usize::try_from(length),
    ) else {
        return Value::EMPTY.0;
    };
    if !typed_array_length_fits(length, kind.element_type().size()) {
        return Value::EMPTY.0;
    }
    construct_typed_array_of_length(vm, realm, kind, length, constructor)
        .map_or(Value::EMPTY, Value::from_object)
        .0
}

/// `shared_array_buffer.byteLength`, or the empty value if the `this` value is no SharedArrayBuffer or a growable one,
/// whose length another thread may change.
#[jit_abi]
extern "C" fn shared_array_buffer_byte_length(_vm: &Vm, array_buffer_value: u64) -> u64 {
    this_object::<ArrayBuffer>(array_buffer_value)
        .filter(|array_buffer| array_buffer.is_shared_array_buffer() && array_buffer.is_fixed_length())
        .map_or(Value::EMPTY, |array_buffer| {
            shared_array_buffer_byte_length_value(&array_buffer)
        })
        .0
}

/// `typed_array.buffer`, or the empty value if the `this` value is no typed array.
#[jit_abi]
extern "C" fn typed_array_buffer(_vm: &Vm, typed_array_value: u64) -> u64 {
    this_object::<TypedArrayBase>(typed_array_value)
        .map_or(Value::EMPTY, |typed_array| {
            Value::from_object(typed_array.viewed_array_buffer())
        })
        .0
}

/// `value[Symbol.toStringTag]` of the getter of %TypedArray%.prototype.
#[jit_abi]
extern "C" fn typed_array_to_string_tag(vm: &Vm, value: u64) -> u64 {
    typed_array_to_string_tag_value(vm, Value::from_bits(value)).0
}

/// `ArrayBuffer.isView(argument)`, for the empty value if the call passes no argument.
#[jit_abi]
extern "C" fn array_buffer_is_view(_vm: &Vm, _receiver: u64, argument: u64) -> u64 {
    u64::from(is_view(Value::from_bits(argument)))
}

/// An argument the call may not pass, which is undefined where it is the empty value.
fn argument_or_undefined(argument: u64) -> Value {
    let argument = Value::from_bits(argument);
    if argument.is_empty() {
        Value::UNDEFINED
    } else {
        argument
    }
}

/// `promise.then(on_fulfilled, on_rejected)`, or the empty value where the steps of the builtin would take another path
/// (see `try_then()`).
#[jit_abi]
extern "C" fn promise_then(vm: &Vm, promise: u64, on_fulfilled: u64, on_rejected: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let result = as_promise(Value::from_bits(promise)).and_then(|promise| {
        let on_fulfilled = argument_or_undefined(on_fulfilled);
        let on_rejected = argument_or_undefined(on_rejected);
        try_then(vm, realm, promise, on_fulfilled, on_rejected, FastPathCaller::JitHelper)
    });
    running_no_code(vm, result)
}

/// `promise.catch(on_rejected)`, or the empty value where the steps of the builtin would take another path (see
/// `try_catch()`).
#[jit_abi]
extern "C" fn promise_catch(vm: &Vm, promise: u64, on_rejected: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let result = as_promise(Value::from_bits(promise)).and_then(|promise| {
        let on_rejected = argument_or_undefined(on_rejected);
        try_catch(vm, realm, promise, on_rejected, FastPathCaller::JitHelper)
    });
    running_no_code(vm, result)
}

/// `promise.finally(on_finally)`, or the empty value where the steps of the builtin would take another path (see
/// `try_finally()`).
#[jit_abi]
extern "C" fn promise_finally(vm: &Vm, promise: u64, on_finally: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let result = as_promise(Value::from_bits(promise)).and_then(|promise| {
        let on_finally = argument_or_undefined(on_finally);
        try_finally(vm, realm, promise, on_finally, FastPathCaller::JitHelper)
    });
    running_no_code(vm, result)
}

/// `constructor.resolve(value)` of Promise.resolve, or the empty value where the steps of the builtin may run code (see
/// `try_promise_resolve()`).
#[jit_abi]
extern "C" fn promise_resolve(vm: &Vm, constructor: u64, value: u64) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let result = try_promise_resolve(
        vm,
        realm,
        Value::from_bits(constructor),
        argument_or_undefined(value),
        FastPathCaller::JitHelper,
    );
    running_no_code(vm, result.map(Value::from_object))
}

/// `typed_array.set(source, target_offset)` for an int32 target offset, or the empty value if the `this` value is no
/// typed array, the offset is negative, or the steps would run code, clone a buffer or throw.
#[jit_abi]
extern "C" fn typed_array_set(vm: &Vm, typed_array_value: u64, source: u64, target_offset: i32) -> u64 {
    let (Some(typed_array), Ok(target_offset)) = (
        this_object::<TypedArrayBase>(typed_array_value),
        usize::try_from(target_offset),
    ) else {
        return declined(vm);
    };
    if !set_typed_array_without_running_code(vm, &typed_array, target_offset, Value::from_bits(source)) {
        return declined(vm);
    }
    Value::UNDEFINED.0
}

/// `typed_array.fill(value, start, end)` for an int32 start and an int32 or undefined end (the empty value if the call
/// passes none), or the empty value if the `this` value is no typed array or is out of bounds, or the value is not of
/// the type of its elements or the end of another type, which take steps that may run code.
#[jit_abi]
extern "C" fn typed_array_fill(vm: &Vm, typed_array_value: u64, value: u64, start: i32, end: u64) -> u64 {
    let Some(typed_array) = this_object::<TypedArrayBase>(typed_array_value) else {
        return declined(vm);
    };
    let (value, end) = (Value::from_bits(value), Value::from_bits(end));
    // NB: ToBigInt of a BigInt, ToNumber of a Number and ToIntegerOrInfinity of an int32 are the values themselves.
    let converts_to_itself = if typed_array.content_type() == ContentType::BigInt {
        value.is_bigint()
    } else {
        value.is_number()
    };
    if !converts_to_itself || !(end.is_empty() || end.is_undefined() || end.is_int32()) {
        return declined(vm);
    }
    let Some(typed_array_record) = typed_array_record_if_valid(&typed_array, Order::SeqCst) else {
        return declined(vm);
    };
    let length = typed_array_length(&typed_array_record);
    let relative_end = if end.is_int32() {
        f64::from(end.as_i32())
    } else {
        length as f64
    };
    let k = clamped_relative_index(f64::from(start), length);
    let final_ = clamped_relative_index(relative_end, length);
    if !fill_typed_array(vm, &typed_array, value, k, final_) {
        return declined(vm);
    }
    typed_array_value
}

/// `typed_array.subarray(begin, end)` for an int32 begin and an int32 or undefined end (the empty value if the call
/// passes none), or the empty value if the `this` value is no typed array or is out of bounds, the end is of another
/// type, or the steps would run code to find the constructor of the new view (see `subarray_without_running_code()`).
#[jit_abi]
extern "C" fn typed_array_subarray(vm: &Vm, typed_array_value: u64, begin: i32, end: u64) -> u64 {
    let Some(typed_array) = this_object::<TypedArrayBase>(typed_array_value) else {
        return declined(vm);
    };
    let end = Value::from_bits(end);
    let end = if end.is_empty() || end.is_undefined() {
        None
    } else if end.is_int32() {
        Some(end.as_i32())
    } else {
        return declined(vm);
    };
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    running_no_code(
        vm,
        subarray_without_running_code(vm, realm, typed_array, begin, end).map(Value::from_object),
    )
}

/// `new C(length)` of the ArrayBuffer or SharedArrayBuffer constructor C (the `this` value) as its construct() makes
/// it, in the realm of C, or the empty value if the `this` value is no such constructor, or the length is negative, too
/// long or cannot be allocated.
fn new_array_buffer_of_length(vm: &Vm, constructor_value: u64, length: i32, is_shared: Shared) -> u64 {
    let Some(constructor) = this_object::<FunctionObject>(constructor_value) else {
        return declined(vm);
    };
    let is_constructor = match is_shared {
        Shared::No => constructor.is::<ArrayBufferConstructor>(),
        Shared::Yes => constructor.is::<SharedArrayBufferConstructor>(),
    };
    let (true, Some(realm), Ok(length)) = (is_constructor, constructor.realm(), usize::try_from(length)) else {
        return declined(vm);
    };
    running_no_code(
        vm,
        construct_array_buffer_of_length(vm, realm, constructor.upcast(), is_shared, length).map(Value::from_object),
    )
}

/// `new ArrayBuffer(length)` (see `new_array_buffer_of_length()`).
#[jit_abi]
extern "C" fn new_array_buffer(vm: &Vm, constructor_value: u64, length: i32) -> u64 {
    new_array_buffer_of_length(vm, constructor_value, length, Shared::No)
}

/// `new SharedArrayBuffer(length)` (see `new_array_buffer_of_length()`).
#[jit_abi]
extern "C" fn new_shared_array_buffer(vm: &Vm, constructor_value: u64, length: i32) -> u64 {
    new_array_buffer_of_length(vm, constructor_value, length, Shared::Yes)
}

/// `data_view.get<type>(index, little_endian)` of the element type `element_type`, for an index and a byte order (not
/// zero for little-endian) that are int32 values, or the empty value if the `this` value is no DataView, the index is
/// negative or the access is out of bounds.
fn data_view_get(vm: &Vm, data_view_value: u64, index: i32, little_endian: i32, element_type: ElementType) -> u64 {
    let (Some(data_view), Ok(index)) = (this_object::<DataView>(data_view_value), usize::try_from(index)) else {
        return Value::EMPTY.0;
    };
    get_view_value_at(vm, data_view, index, little_endian != 0, element_type)
        .unwrap_or(Value::EMPTY)
        .0
}

/// `data_view.getFloat16(index, little_endian)` (see `data_view_get()`).
#[jit_abi]
extern "C" fn data_view_get_float16(vm: &Vm, data_view_value: u64, index: i32, little_endian: i32) -> u64 {
    data_view_get(vm, data_view_value, index, little_endian, ElementType::Float16)
}

/// `data_view.getBigInt64(index, little_endian)` (see `data_view_get()`).
#[jit_abi]
extern "C" fn data_view_get_big_int64(vm: &Vm, data_view_value: u64, index: i32, little_endian: i32) -> u64 {
    data_view_get(vm, data_view_value, index, little_endian, ElementType::BigInt64)
}

/// `data_view.getBigUint64(index, little_endian)` (see `data_view_get()`).
#[jit_abi]
extern "C" fn data_view_get_big_uint64(vm: &Vm, data_view_value: u64, index: i32, little_endian: i32) -> u64 {
    data_view_get(vm, data_view_value, index, little_endian, ElementType::BigUint64)
}

/// `data_view.set<type>(index, value, little_endian)` of the element type `element_type`, for an index and a byte
/// order (not zero for little-endian) that are int32 values, which returns undefined, or the empty value if the `this`
/// value is no DataView, the index is negative, the value is of another type than the element (which the builtin
/// converts) or the access is out of bounds.
fn data_view_set(
    vm: &Vm,
    data_view_value: u64,
    index: i32,
    value: u64,
    little_endian: i32,
    element_type: ElementType,
) -> u64 {
    let value = Value::from_bits(value);
    let is_big_int_element = matches!(element_type, ElementType::BigInt64 | ElementType::BigUint64);
    let (Some(data_view), Ok(index), true) = (
        this_object::<DataView>(data_view_value),
        usize::try_from(index),
        if is_big_int_element {
            value.is_bigint()
        } else {
            value.is_number()
        },
    ) else {
        return Value::EMPTY.0;
    };
    set_view_value_at(vm, data_view, index, little_endian != 0, element_type, value)
        .map_or(Value::EMPTY, |()| Value::UNDEFINED)
        .0
}

/// `data_view.setFloat16(index, value, little_endian)` (see `data_view_set()`).
#[jit_abi]
extern "C" fn data_view_set_float16(vm: &Vm, data_view_value: u64, index: i32, value: u64, little_endian: i32) -> u64 {
    data_view_set(vm, data_view_value, index, value, little_endian, ElementType::Float16)
}

/// `data_view.setBigInt64(index, value, little_endian)` (see `data_view_set()`).
#[jit_abi]
extern "C" fn data_view_set_big_int64(
    vm: &Vm,
    data_view_value: u64,
    index: i32,
    value: u64,
    little_endian: i32,
) -> u64 {
    data_view_set(vm, data_view_value, index, value, little_endian, ElementType::BigInt64)
}

/// `data_view.setBigUint64(index, value, little_endian)` (see `data_view_set()`).
#[jit_abi]
extern "C" fn data_view_set_big_uint64(
    vm: &Vm,
    data_view_value: u64,
    index: i32,
    value: u64,
    little_endian: i32,
) -> u64 {
    data_view_set(vm, data_view_value, index, value, little_endian, ElementType::BigUint64)
}
