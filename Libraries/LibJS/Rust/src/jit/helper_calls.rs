/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The runtime helpers of the builtins JIT code calls without a native frame (`libjs_jit::snapshot::HelperCall`).
//! Each takes the VM, the `this` value and the arguments of the kinds its `HelperCall` lists (strings as values, int32
//! values as `i32`), runs no code, and returns what its `HelperResult` says, in 64 bits: the empty value where it
//! declines, having done nothing observable.

use crate::layout::cell::CellHeader;
use crate::layout_forward::RawNativeFunctionPointer;
use ak::Utf16String;
use libjs_abi::Builtin;
use libjs_jit::ir::DateGetter;
use libjs_jit::snapshot::{HelperCall, HelperOperand, HelperResult, Intrinsic};
use libjs_jit::snapshot::{RegExpFlag, TemporalField};
use libjs_runtime_macros::{jit_abi, jit_function_address, jit_function_signature};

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
use crate::runtime::array_constructor::ArrayConstructor;
use crate::runtime::array_iterator::ArrayIterator;
use crate::runtime::big_int::{BigInt, SignedBigInteger, number_to_bigint};
use crate::runtime::big_int_algorithms;
use crate::runtime::big_int_constructor::BigIntConstructor;
use crate::runtime::boolean_constructor::BooleanConstructor;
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
use crate::runtime::number_constructor::NumberConstructor;
use crate::runtime::number_prototype::{self, NumberPrototype};
use crate::runtime::object::CopyPropertiesWith;
use crate::runtime::object::IntegrityLevel;
use crate::runtime::object::PropertyKind;
use crate::runtime::object_constructor::ObjectConstructor;
use crate::runtime::object_constructor::{OwnPropertyKeyTypes, try_own_property_keys_without_running_code};
use crate::runtime::object_prototype::ObjectPrototype;
use crate::runtime::promise::{FastPathCaller, as_promise, try_promise_resolve};
use crate::runtime::promise_prototype::{try_catch, try_finally, try_then};
use crate::runtime::proxy_constructor::{ProxyConstructor, proxy_create};
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::regexp_constructor::RegExpConstructor;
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
use crate::runtime::temporal::{
    duration_prototype, instant_prototype, plain_date_time_prototype, plain_time_prototype, zoned_date_time_prototype,
};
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
use crate::runtime::{
    abstract_operations, array_buffer_constructor, array_buffer_prototype, array_constructor, array_prototype,
    async_iterator_prototype, big_int_constructor, boolean_prototype, console_object, data_view_prototype,
    date_constructor, date_prototype, error_constructor, function_prototype, intrinsics, iterator_prototype,
    map_prototype, math_object, number_constructor, object_constructor, object_prototype, promise_constructor,
    promise_prototype, reflect_object, regexp_prototype, regexp_string_iterator_prototype, set_prototype,
    shared_array_buffer_prototype, string_prototype, symbol_prototype, typed_array_prototype, weak_map_prototype,
    weak_set_prototype,
};
use crate::utf16::TrimMode;

/// Generates what the runtime knows about each intrinsic from one row per `Intrinsic`: the native functions the
/// compiler knows it by (of any realm), the `Builtin` or constructor type it knows it by otherwise, and the runtime
/// helper JIT code calls it through. Every variant has a row, so that a new one does not build without one.
macro_rules! jit_intrinsics {
    (
        intrinsics {
            $($variant:ident:
                $(native($native:path))*
                $(builtin($builtin:ident))?
                $(downcast($constructor:ty))?
                $(helper($helper:ident))?;)*
        }
        $($parametric:ident($parameter:ident) {
            $($value:ident: $(native($value_native:path))* $(helper($value_helper:ident))?;)*
        })*
    ) => {
        /// The address of the runtime helper of `intrinsic`, or 0 if JIT code calls it in another way.
        pub fn address(intrinsic: Intrinsic) -> u64 {
            match intrinsic {
                $(Intrinsic::$variant => jit_intrinsics!(@address $($helper)?),)*
                $($(Intrinsic::$parametric($parameter::$value) => jit_intrinsics!(@address $($value_helper)?),)*)*
            }
        }

        /// The intrinsics the compiler knows by their native functions (of any realm).
        pub(super) static NATIVE_INTRINSICS: &[(&RawNativeFunctionPointer, Intrinsic)] = &[
            $($((&$native, Intrinsic::$variant),)*)*
            $($($((&$value_native, Intrinsic::$parametric($parameter::$value)),)*)*)*
        ];

        /// The intrinsic the compiler knows the native functions of a builtin as, if any.
        pub(super) fn builtin_intrinsic(builtin: Builtin) -> Option<Intrinsic> {
            match builtin {
                $($(Builtin::$builtin => Some(Intrinsic::$variant),)?)*
                _ => None,
            }
        }

        /// The intrinsic the compiler knows a constructor as, if any.
        pub(super) fn constructor_intrinsic(cell: Gc<CellHeader>) -> Option<Intrinsic> {
            $($(if cell.downcast::<$constructor>().is_some() {
                return Some(Intrinsic::$variant);
            })?)*
            None
        }

        $(jit_intrinsics!(@check Intrinsic::$variant $(, $helper)?);)*
        $($(jit_intrinsics!(@check Intrinsic::$parametric($parameter::$value) $(, $value_helper)?);)*)*
    };
    (@address) => {
        0
    };
    (@address $helper:ident) => {
        jit_function_address!($helper)
    };
    (@check $intrinsic:expr) => {
        const _: () = assert!(
            $intrinsic.helper_call().is_none(),
            concat!(stringify!($intrinsic), " has a HelperCall but no helper")
        );
    };
    (@check $intrinsic:expr, $helper:ident) => {
        const _: () = assert!(
            helper_takes($intrinsic.helper_call(), jit_function_signature!($helper)),
            concat!(
                stringify!($helper),
                " does not take or return what the HelperCall of ",
                stringify!($intrinsic),
                " says"
            )
        );
    };
}

// What helpers return for each kind of `HelperResult`: the u64 that JIT code reads, under a type of its own, so that
// the signature check covers the result too.
#[repr(transparent)]
struct Int32Result(u64);
#[repr(transparent)]
struct BoolResult(u64);
#[repr(transparent)]
struct StringResult(u64);
#[repr(transparent)]
struct ValueResult(u64);
#[repr(transparent)]
struct LookupResult(u64);

impl ValueResult {
    const DECLINED: Self = Self(Value::EMPTY.0);
}

impl LookupResult {
    const DECLINED: Self = Self(Value::EMPTY.0);
}

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether `signature` (see `jit_function_signature!`) is that of a function of the types `parameters` that returns a
/// `result`.
pub(super) const fn signature_is(signature: (&[&str], &str), parameters: &[&str], result: &str) -> bool {
    if signature.0.len() != parameters.len() || !same(signature.1, result) {
        return false;
    }
    let mut i = 0;
    while i < parameters.len() {
        if !same(signature.0[i], parameters[i]) {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether a helper of the parameter and return types `signature` (see `jit_function_signature!`) takes what JIT code
/// passes for `call` and returns what it expects: the VM, then a u64 for each tagged operand, an i32 for each int32
/// operand, and a pointer and a count for `HelperOperand::Values`, and the result type of `call.result` back.
const fn helper_takes(call: Option<&HelperCall>, (parameters, result): (&[&str], &str)) -> bool {
    let Some(call) = call else {
        return false;
    };
    let result_type = match call.result {
        HelperResult::Int32 => "Int32Result",
        HelperResult::Bool => "BoolResult",
        HelperResult::String => "StringResult",
        HelperResult::Value => "ValueResult",
        HelperResult::Lookup => "LookupResult",
    };
    if !same(result, result_type) || parameters.is_empty() || !same(parameters[0], "&Vm") {
        return false;
    }
    let mut parameter = 1;
    let mut operand = 0;
    while operand <= call.arguments.len() {
        let kind = if operand == 0 {
            call.receiver
        } else {
            call.arguments[operand - 1]
        };
        // NB: The code generator passes a list of values only as the last argument.
        if matches!(kind, HelperOperand::Values) && (operand == 0 || operand != call.arguments.len()) {
            return false;
        }
        let types: &[&str] = match kind {
            HelperOperand::Int32 { .. } => &["i32"],
            HelperOperand::Values => &["*constValue", "u32"],
            _ => &["u64"],
        };
        let mut i = 0;
        while i < types.len() {
            if parameter == parameters.len() || !same(parameters[parameter], types[i]) {
                return false;
            }
            parameter += 1;
            i += 1;
        }
        operand += 1;
    }
    parameter == parameters.len()
}

jit_intrinsics! {
    intrinsics {
        FunctionPrototypeApply: native(function_prototype::APPLY_FUNCTION);
        FunctionPrototypeCall: native(function_prototype::CALL_FUNCTION);
        FunctionPrototypeBind: native(function_prototype::BIND_FUNCTION) helper(function_bind);
        FunctionPrototypeToString: native(function_prototype::TO_STRING_FUNCTION) helper(function_prototype_to_string);
        ReflectApply: native(reflect_object::APPLY_FUNCTION);
        ReflectConstruct: native(reflect_object::CONSTRUCT_FUNCTION);
        ArrayIsArray: native(array_constructor::IS_ARRAY_FUNCTION);
        ArrayOf: native(array_constructor::OF_FUNCTION);
        BigIntConstructor: downcast(BigIntConstructor) helper(bigint_of_value);
        BigIntAsIntN: native(big_int_constructor::AS_INT_N_FUNCTION) helper(bigint_as_int_n);
        BigIntAsUintN: native(big_int_constructor::AS_UINT_N_FUNCTION) helper(bigint_as_uint_n);
        ArrayPrototypeConcat: native(array_prototype::CONCAT_FUNCTION) helper(array_concat);
        ArrayPrototypePush: native(array_prototype::PUSH_FUNCTION);
        ArrayPrototypeIncludes: native(array_prototype::INCLUDES_FUNCTION) helper(array_includes);
        ArrayPrototypeIndexOf: native(array_prototype::INDEX_OF_FUNCTION) helper(array_index_of);
        ArrayPrototypeJoin: native(array_prototype::JOIN_FUNCTION) helper(array_join);
        ArrayPrototypePop: native(array_prototype::POP_FUNCTION);
        ArrayPrototypeShift: native(array_prototype::SHIFT_FUNCTION) helper(array_shift);
        ArrayPrototypeSlice: native(array_prototype::SLICE_FUNCTION) helper(array_slice);
        ArrayPrototypeSplice: native(array_prototype::SPLICE_FUNCTION);
        ArrayPrototypeUnshift: native(array_prototype::UNSHIFT_FUNCTION) helper(array_unshift);
        ArrayPrototypeReverse: native(array_prototype::REVERSE_FUNCTION) helper(array_reverse);
        ArraySpeciesCreate: native(intrinsics::ARRAY_SPECIES_CREATE_FUNCTION) helper(array_species_create);
        ObjectIs: native(object_constructor::IS_FUNCTION) helper(object_is);
        ObjectKeys: native(object_constructor::KEYS_FUNCTION) helper(object_keys);
        ObjectKeysLength: helper(object_keys_length);
        ObjectValues: native(object_constructor::VALUES_FUNCTION) helper(object_values);
        ObjectEntries: native(object_constructor::ENTRIES_FUNCTION) helper(object_entries);
        GetPrototypeOf: native(object_constructor::GET_PROTOTYPE_OF_FUNCTION)
            native(reflect_object::GET_PROTOTYPE_OF_FUNCTION) helper(get_prototype_of);
        ObjectCreate: native(object_constructor::CREATE_FUNCTION) helper(object_create);
        ObjectAssign: native(object_constructor::ASSIGN_FUNCTION) helper(object_assign);
        ObjectGetOwnPropertyNames: native(object_constructor::GET_OWN_PROPERTY_NAMES_FUNCTION)
            helper(object_get_own_property_names);
        ObjectGetOwnPropertySymbols: native(object_constructor::GET_OWN_PROPERTY_SYMBOLS_FUNCTION)
            helper(object_get_own_property_symbols);
        ObjectGetOwnPropertyDescriptor: native(object_constructor::GET_OWN_PROPERTY_DESCRIPTOR_FUNCTION)
            helper(object_get_own_property_descriptor);
        ObjectDefineProperty: native(object_constructor::DEFINE_PROPERTY_FUNCTION) helper(object_define_property);
        ReflectDefineProperty: native(reflect_object::DEFINE_PROPERTY_FUNCTION) helper(reflect_define_property);
        ObjectPrototypeHasOwnProperty: native(object_prototype::HAS_OWN_PROPERTY_FUNCTION);
        ObjectPrototypeIsPrototypeOf: native(object_prototype::IS_PROTOTYPE_OF_FUNCTION);
        ObjectPrototypeProtoGetter: native(object_prototype::PROTO_GETTER) helper(proto_getter);
        ObjectPrototypeToString: native(object_prototype::TO_STRING_FUNCTION) helper(object_prototype_to_string);
        ObjectHasOwn: native(object_constructor::HAS_OWN_FUNCTION);
        ReflectHas: native(reflect_object::HAS_FUNCTION);
        ReflectOwnKeys: native(reflect_object::OWN_KEYS_FUNCTION) helper(reflect_own_keys);
        ReflectGet: native(reflect_object::GET_FUNCTION) helper(reflect_get);
        HostObjectIndexedValue: helper(host_object_indexed_value);
        ErrorIsError: native(error_constructor::IS_ERROR_FUNCTION) helper(error_is_error);
        ObjectIsExtensible: native(object_constructor::IS_EXTENSIBLE_FUNCTION);
        ReflectIsExtensible: native(reflect_object::IS_EXTENSIBLE_FUNCTION);
        ObjectIsFrozen: native(object_constructor::IS_FROZEN_FUNCTION) helper(object_is_frozen);
        ObjectIsSealed: native(object_constructor::IS_SEALED_FUNCTION) helper(object_is_sealed);
        StringFromCharCode: builtin(StringFromCharCode);
        StringFromCodePoint: builtin(StringFromCodePoint);
        StringConstructor: downcast(StringConstructor);
        NewStringObject: helper(new_string_object);
        MapConstructor: downcast(MapConstructor);
        SetConstructor: downcast(SetConstructor);
        WeakMapConstructor: downcast(WeakMapConstructor);
        WeakSetConstructor: downcast(WeakSetConstructor);
        NewMap: helper(new_map);
        NewSet: helper(new_set);
        NewWeakMap: helper(new_weak_map);
        NewWeakSet: helper(new_weak_set);
        ProxyConstructor: downcast(ProxyConstructor);
        NewProxy: helper(new_proxy);
        ArrayConstructor: downcast(ArrayConstructor);
        ObjectConstructor: downcast(ObjectConstructor);
        NumberConstructor: downcast(NumberConstructor) helper(number_constructor);
        NumberPrototypeToString: builtin(NumberPrototypeToString) helper(number_to_string);
        NumberPrototypeToFixed: native(number_prototype::TO_FIXED_FUNCTION) helper(number_to_fixed);
        NumberPrototypeToPrecision: native(number_prototype::TO_PRECISION_FUNCTION) helper(number_to_precision);
        NumberPrototypeToExponential: native(number_prototype::TO_EXPONENTIAL_FUNCTION) helper(number_to_exponential);
        GlobalIsNaN: native(intrinsics::IS_NAN_FUNCTION);
        NumberIsNaN: native(number_constructor::IS_NAN_FUNCTION);
        GlobalIsFinite: native(intrinsics::IS_FINITE_FUNCTION);
        NumberIsFinite: native(number_constructor::IS_FINITE_FUNCTION);
        NumberIsInteger: native(number_constructor::IS_INTEGER_FUNCTION);
        NumberIsSafeInteger: native(number_constructor::IS_SAFE_INTEGER_FUNCTION);
        GlobalParseInt: native(intrinsics::PARSE_INT_FUNCTION);
        ParseIntOfString: helper(parse_int_of_string);
        BooleanConstructor: downcast(BooleanConstructor);
        SymbolConstructor: downcast(SymbolConstructor) helper(symbol);
        SymbolPrototypeToString: native(symbol_prototype::TO_STRING_FUNCTION) helper(symbol_to_string);
        RegExpConstructor: downcast(RegExpConstructor) helper(regexp_call);
        NewRegExpObject: helper(new_regexp_object);
        TypedArrayPrototypeLength: native(typed_array_prototype::LENGTH_GETTER);
        MathMax: native(math_object::MAX_FUNCTION);
        MathMin: native(math_object::MIN_FUNCTION);
        MathImul: native(math_object::IMUL_FUNCTION);
        StringPrototypeIndexOf: native(string_prototype::INDEX_OF_FUNCTION) helper(string_index_of);
        StringPrototypeToLowerCase: native(string_prototype::TO_LOWERCASE_FUNCTION) helper(string_to_lowercase);
        StringPrototypeToUpperCase: native(string_prototype::TO_UPPERCASE_FUNCTION) helper(string_to_uppercase);
        StringPrototypeLastIndexOf: native(string_prototype::LAST_INDEX_OF_FUNCTION) helper(string_last_index_of);
        StringPrototypeIncludes: native(string_prototype::INCLUDES_FUNCTION) helper(string_includes);
        StringPrototypeStartsWith: native(string_prototype::STARTS_WITH_FUNCTION) helper(string_starts_with);
        StringPrototypeEndsWith: native(string_prototype::ENDS_WITH_FUNCTION) helper(string_ends_with);
        StringPrototypeSlice: native(string_prototype::SLICE_FUNCTION) helper(string_slice);
        StringPrototypeSubstring: native(string_prototype::SUBSTRING_FUNCTION) helper(string_substring);
        StringPrototypeSubstr: native(string_prototype::SUBSTR_FUNCTION) helper(string_substr);
        StringPrototypeTrim: native(string_prototype::TRIM_FUNCTION) helper(string_trim);
        StringPrototypeTrimStart: native(string_prototype::TRIM_START_FUNCTION) helper(string_trim_start);
        StringPrototypeTrimEnd: native(string_prototype::TRIM_END_FUNCTION) helper(string_trim_end);
        StringPrototypeValueOf: native(string_prototype::VALUE_OF_FUNCTION)
            native(string_prototype::TO_STRING_FUNCTION);
        StringPrototypeConcat: native(string_prototype::CONCAT_FUNCTION);
        StringPrototypePadStart: native(string_prototype::PAD_START_FUNCTION) helper(string_pad_start);
        StringPrototypePadEnd: native(string_prototype::PAD_END_FUNCTION) helper(string_pad_end);
        StringPrototypeLocaleCompare: native(string_prototype::LOCALE_COMPARE_FUNCTION) helper(string_locale_compare);
        StringPrototypeToLocaleLowerCase: native(string_prototype::TO_LOCALE_LOWERCASE_FUNCTION)
            helper(string_to_locale_lowercase);
        StringPrototypeToLocaleUpperCase: native(string_prototype::TO_LOCALE_UPPERCASE_FUNCTION)
            helper(string_to_locale_uppercase);
        StringPrototypeMatch: native(string_prototype::MATCH_FUNCTION) helper(string_match);
        StringPrototypeSearch: native(string_prototype::SEARCH_FUNCTION) helper(string_search);
        StringPrototypeMatchAll: native(string_prototype::MATCH_ALL_FUNCTION) helper(string_match_all);
        StringPrototypeReplace: native(string_prototype::REPLACE_FUNCTION) helper(string_replace);
        StringPrototypeReplaceAll: native(string_prototype::REPLACE_ALL_FUNCTION) helper(string_replace_all);
        StringPrototypeSplit: native(string_prototype::SPLIT_FUNCTION) helper(string_split);
        RegExpPrototypeExec: builtin(RegExpPrototypeExec) helper(regexp_exec);
        RegExpPrototypeTest: native(regexp_prototype::TEST_FUNCTION) helper(regexp_test);
        RegExpPrototypeSymbolMatch: native(regexp_prototype::SYMBOL_MATCH_FUNCTION) helper(regexp_symbol_match);
        RegExpPrototypeSymbolSearch: native(regexp_prototype::SYMBOL_SEARCH_FUNCTION) helper(regexp_symbol_search);
        RegExpPrototypeSymbolReplace: native(regexp_prototype::SYMBOL_REPLACE_FUNCTION) helper(regexp_symbol_replace);
        RegExpPrototypeSymbolSplit: native(regexp_prototype::SYMBOL_SPLIT_FUNCTION) helper(regexp_symbol_split);
        RegExpPrototypeSymbolMatchAll: native(regexp_prototype::SYMBOL_MATCH_ALL_FUNCTION)
            helper(regexp_symbol_match_all);
        MapPrototypeGet: native(map_prototype::GET_FUNCTION) helper(map_get);
        MapPrototypeHas: native(map_prototype::HAS_FUNCTION) helper(map_has);
        MapPrototypeSet: native(map_prototype::SET_FUNCTION) helper(map_set);
        MapPrototypeDelete: native(map_prototype::DELETE_FUNCTION) helper(map_delete);
        SetPrototypeHas: native(set_prototype::HAS_FUNCTION) helper(set_has);
        SetPrototypeAdd: native(set_prototype::ADD_FUNCTION) helper(set_add);
        SetPrototypeDelete: native(set_prototype::DELETE_FUNCTION) helper(set_delete);
        WeakMapPrototypeGet: native(weak_map_prototype::GET_FUNCTION) helper(weak_map_get);
        WeakMapPrototypeHas: native(weak_map_prototype::HAS_FUNCTION) helper(weak_map_has);
        WeakMapPrototypeSet: native(weak_map_prototype::SET_FUNCTION) helper(weak_map_set);
        WeakSetPrototypeHas: native(weak_set_prototype::HAS_FUNCTION) helper(weak_set_has);
        WeakSetPrototypeAdd: native(weak_set_prototype::ADD_FUNCTION) helper(weak_set_add);
        MapPrototypeSize: native(map_prototype::SIZE_GETTER) helper(map_size);
        SetPrototypeSize: native(set_prototype::SIZE_GETTER) helper(set_size);
        TypedArrayPrototypeByteLength: native(typed_array_prototype::BYTE_LENGTH_GETTER)
            helper(typed_array_byte_length);
        TypedArrayPrototypeByteOffset: native(typed_array_prototype::BYTE_OFFSET_GETTER)
            helper(typed_array_byte_offset);
        DataViewPrototypeBuffer: native(data_view_prototype::BUFFER_GETTER) helper(data_view_buffer);
        DataViewPrototypeByteLength: native(data_view_prototype::BYTE_LENGTH_GETTER) helper(data_view_byte_length);
        DataViewPrototypeByteOffset: native(data_view_prototype::BYTE_OFFSET_GETTER) helper(data_view_byte_offset);
        ArrayBufferPrototypeByteLength: native(array_buffer_prototype::BYTE_LENGTH_GETTER)
            helper(array_buffer_byte_length);
        SharedArrayBufferPrototypeByteLength: native(shared_array_buffer_prototype::BYTE_LENGTH_GETTER)
            helper(shared_array_buffer_byte_length);
        TypedArrayPrototypeBuffer: native(typed_array_prototype::BUFFER_GETTER) helper(typed_array_buffer);
        TypedArrayPrototypeToStringTag: native(typed_array_prototype::TO_STRING_TAG_GETTER)
            helper(typed_array_to_string_tag);
        TypedArrayPrototypeSet: native(typed_array_prototype::SET_FUNCTION) helper(typed_array_set);
        TypedArrayPrototypeFill: native(typed_array_prototype::FILL_FUNCTION) helper(typed_array_fill);
        TypedArrayPrototypeSubarray: native(typed_array_prototype::SUBARRAY_FUNCTION) helper(typed_array_subarray);
        ArrayBufferIsView: native(array_buffer_constructor::IS_VIEW_FUNCTION) helper(array_buffer_is_view);
        PromisePrototypeThen: native(promise_prototype::THEN_FUNCTION) helper(promise_then);
        PromisePrototypeCatch: native(promise_prototype::CATCH_FUNCTION) helper(promise_catch);
        PromisePrototypeFinally: native(promise_prototype::FINALLY_FUNCTION) helper(promise_finally);
        PromiseResolve: native(promise_constructor::RESOLVE_FUNCTION) helper(promise_resolve);
        ArrayBufferConstructor: downcast(ArrayBufferConstructor);
        SharedArrayBufferConstructor: downcast(SharedArrayBufferConstructor);
        NewArrayBuffer: helper(new_array_buffer);
        NewSharedArrayBuffer: helper(new_shared_array_buffer);
        TypedArrayConstructor:;
        NewTypedArray: helper(new_typed_array);
        DataViewPrototypeGetFloat16: helper(data_view_get_float16);
        DataViewPrototypeGetBigInt64: helper(data_view_get_big_int64);
        DataViewPrototypeGetBigUint64: helper(data_view_get_big_uint64);
        DataViewPrototypeSetFloat16: helper(data_view_set_float16);
        DataViewPrototypeSetBigInt64: helper(data_view_set_big_int64);
        DataViewPrototypeSetBigUint64: helper(data_view_set_big_uint64);
        MapIteratorPrototypeNext: builtin(MapIteratorPrototypeNext) helper(map_iterator_next);
        SetIteratorPrototypeNext: builtin(SetIteratorPrototypeNext) helper(set_iterator_next);
        StringIteratorPrototypeNext: builtin(StringIteratorPrototypeNext) helper(string_iterator_next);
        RegExpStringIteratorPrototypeNext: native(regexp_string_iterator_prototype::NEXT_FUNCTION)
            helper(regexp_string_iterator_next);
        MapIteratorStep: helper(map_iterator_step);
        SetIteratorStep: helper(set_iterator_step);
        StringIteratorStep: helper(string_iterator_step);
        GetStringIterator: helper(get_string_iterator);
        GetMapIterator: helper(get_map_iterator);
        GetSetIterator: helper(get_set_iterator);
        GetArrayIterator: helper(get_array_iterator);
        MapPrototypeEntries: native(map_prototype::ENTRIES_FUNCTION) helper(map_entries);
        MapPrototypeKeys: native(map_prototype::KEYS_FUNCTION) helper(map_keys);
        MapPrototypeValues: native(map_prototype::VALUES_FUNCTION) helper(map_values);
        SetPrototypeValues: native(set_prototype::VALUES_FUNCTION) helper(set_values);
        SetPrototypeEntries: native(set_prototype::ENTRIES_FUNCTION) helper(set_entries);
        ArrayPrototypeEntries: native(array_prototype::ENTRIES_FUNCTION) helper(array_entries);
        ArrayPrototypeKeys: native(array_prototype::KEYS_FUNCTION) helper(array_keys);
        ArrayPrototypeValues: native(array_prototype::VALUES_FUNCTION) helper(array_values);
        TypedArrayPrototypeEntries: native(typed_array_prototype::ENTRIES_FUNCTION) helper(typed_array_entries);
        TypedArrayPrototypeKeys: native(typed_array_prototype::KEYS_FUNCTION) helper(typed_array_keys);
        TypedArrayPrototypeValues: native(typed_array_prototype::VALUES_FUNCTION) helper(typed_array_values);
        ReturnsThisValue: native(iterator_prototype::SYMBOL_ITERATOR_FUNCTION)
            native(async_iterator_prototype::SYMBOL_ASYNC_ITERATOR_FUNCTION)
            native(abstract_operations::SYMBOL_SPECIES_GETTER);
        ConsoleAssert: native(console_object::ASSERT_FUNCTION);
        ObjectPrototypeValueOf: native(object_prototype::VALUE_OF_FUNCTION);
        NumberPrototypeValueOf: native(number_prototype::VALUE_OF_FUNCTION);
        BooleanPrototypeValueOf: native(boolean_prototype::VALUE_OF_FUNCTION);
        DateNow: native(date_constructor::NOW_FUNCTION);
        DatePrototypeGetTime: native(date_prototype::GET_TIME_FUNCTION);
        DatePrototypeSetTime: native(date_prototype::SET_TIME_FUNCTION) helper(date_set_time);
        DateParse: native(date_constructor::PARSE_FUNCTION) helper(date_parse);
        DateConstructor: downcast(DateConstructor);
        NewDateObject: helper(new_date_object);
    }
    RegExpPrototypeFlag(RegExpFlag) {
        HasIndices: native(regexp_prototype::HAS_INDICES_GETTER) helper(regexp_has_indices);
        Global: native(regexp_prototype::GLOBAL_GETTER) helper(regexp_global);
        IgnoreCase: native(regexp_prototype::IGNORE_CASE_GETTER) helper(regexp_ignore_case);
        Multiline: native(regexp_prototype::MULTILINE_GETTER) helper(regexp_multiline);
        DotAll: native(regexp_prototype::DOT_ALL_GETTER) helper(regexp_dot_all);
        Unicode: native(regexp_prototype::UNICODE_GETTER) helper(regexp_unicode);
        UnicodeSets: native(regexp_prototype::UNICODE_SETS_GETTER) helper(regexp_unicode_sets);
        Sticky: native(regexp_prototype::STICKY_GETTER) helper(regexp_sticky);
    }
    TemporalGetter(TemporalField) {
        DurationYears: native(duration_prototype::YEARS_GETTER) helper(temporal_duration_years);
        DurationMonths: native(duration_prototype::MONTHS_GETTER) helper(temporal_duration_months);
        DurationWeeks: native(duration_prototype::WEEKS_GETTER) helper(temporal_duration_weeks);
        DurationDays: native(duration_prototype::DAYS_GETTER) helper(temporal_duration_days);
        DurationHours: native(duration_prototype::HOURS_GETTER) helper(temporal_duration_hours);
        DurationMinutes: native(duration_prototype::MINUTES_GETTER) helper(temporal_duration_minutes);
        DurationSeconds: native(duration_prototype::SECONDS_GETTER) helper(temporal_duration_seconds);
        DurationMilliseconds: native(duration_prototype::MILLISECONDS_GETTER) helper(temporal_duration_milliseconds);
        DurationMicroseconds: native(duration_prototype::MICROSECONDS_GETTER) helper(temporal_duration_microseconds);
        DurationNanoseconds: native(duration_prototype::NANOSECONDS_GETTER) helper(temporal_duration_nanoseconds);
        InstantEpochMilliseconds: native(instant_prototype::EPOCH_MILLISECONDS_GETTER)
            helper(temporal_instant_epoch_milliseconds);
        ZonedDateTimeEpochMilliseconds: native(zoned_date_time_prototype::EPOCH_MILLISECONDS_GETTER)
            helper(temporal_zoned_date_time_epoch_milliseconds);
        PlainTimeHour: native(plain_time_prototype::HOUR_GETTER) helper(temporal_plain_time_hour);
        PlainTimeMinute: native(plain_time_prototype::MINUTE_GETTER) helper(temporal_plain_time_minute);
        PlainTimeSecond: native(plain_time_prototype::SECOND_GETTER) helper(temporal_plain_time_second);
        PlainTimeMillisecond: native(plain_time_prototype::MILLISECOND_GETTER) helper(temporal_plain_time_millisecond);
        PlainTimeMicrosecond: native(plain_time_prototype::MICROSECOND_GETTER) helper(temporal_plain_time_microsecond);
        PlainTimeNanosecond: native(plain_time_prototype::NANOSECOND_GETTER) helper(temporal_plain_time_nanosecond);
        PlainDateTimeHour: native(plain_date_time_prototype::HOUR_GETTER) helper(temporal_plain_date_time_hour);
        PlainDateTimeMinute: native(plain_date_time_prototype::MINUTE_GETTER) helper(temporal_plain_date_time_minute);
        PlainDateTimeSecond: native(plain_date_time_prototype::SECOND_GETTER) helper(temporal_plain_date_time_second);
        PlainDateTimeMillisecond: native(plain_date_time_prototype::MILLISECOND_GETTER)
            helper(temporal_plain_date_time_millisecond);
        PlainDateTimeMicrosecond: native(plain_date_time_prototype::MICROSECOND_GETTER)
            helper(temporal_plain_date_time_microsecond);
        PlainDateTimeNanosecond: native(plain_date_time_prototype::NANOSECOND_GETTER)
            helper(temporal_plain_date_time_nanosecond);
    }
    DatePrototypeGetter(DateGetter) {
        Date: native(date_prototype::GET_DATE_FUNCTION);
        Day: native(date_prototype::GET_DAY_FUNCTION);
        FullYear: native(date_prototype::GET_FULL_YEAR_FUNCTION);
        Year: native(date_prototype::GET_YEAR_FUNCTION);
        Hours: native(date_prototype::GET_HOURS_FUNCTION);
        Milliseconds: native(date_prototype::GET_MILLISECONDS_FUNCTION);
        Minutes: native(date_prototype::GET_MINUTES_FUNCTION);
        Month: native(date_prototype::GET_MONTH_FUNCTION);
        Seconds: native(date_prototype::GET_SECONDS_FUNCTION);
        TimezoneOffset: native(date_prototype::GET_TIMEZONE_OFFSET_FUNCTION);
        UtcDate: native(date_prototype::GET_UTC_DATE_FUNCTION);
        UtcDay: native(date_prototype::GET_UTC_DAY_FUNCTION);
        UtcFullYear: native(date_prototype::GET_UTC_FULL_YEAR_FUNCTION);
        UtcHours: native(date_prototype::GET_UTC_HOURS_FUNCTION);
        UtcMilliseconds: native(date_prototype::GET_UTC_MILLISECONDS_FUNCTION);
        UtcMinutes: native(date_prototype::GET_UTC_MINUTES_FUNCTION);
        UtcMonth: native(date_prototype::GET_UTC_MONTH_FUNCTION);
        UtcSeconds: native(date_prototype::GET_UTC_SECONDS_FUNCTION);
    }
}

/// Number(value) agrees with ToNumber for these primitives. Leave observable coercion,
/// Symbol errors and the special BigInt conversion to the native call.
#[jit_abi]
extern "C" fn number_constructor(vm: &Vm, _receiver: u64, argument: u64) -> ValueResult {
    let argument = Value::from_bits(argument);
    if argument.is_object() || argument.is_symbol() || argument.is_bigint() {
        return ValueResult::DECLINED;
    }
    ValueResult(argument.to_number(vm).must().0)
}

/// Object.keys(argument) when enumeration only needs the shape. The builder checks
/// that the builtin belongs to the calling realm, which supplies the array prototype.
#[jit_abi]
extern "C" fn object_keys(vm: &Vm, _receiver: u64, argument: u64) -> ValueResult {
    let argument = Value::from_bits(argument);
    if !argument.is_object() {
        return ValueResult::DECLINED;
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    ValueResult(
        crate::runtime::object_constructor::try_keys_from_shape(vm, realm, argument.as_object())
            .unwrap_or(Value::EMPTY)
            .0,
    )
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
extern "C" fn object_values(vm: &Vm, _receiver: u64, argument: u64) -> ValueResult {
    ValueResult(object_values_or_entries(vm, argument, PropertyKind::Value))
}

/// `Object.entries(argument)`, or the empty value (see `object_values_or_entries()`).
#[jit_abi]
extern "C" fn object_entries(vm: &Vm, _receiver: u64, argument: u64) -> ValueResult {
    ValueResult(object_values_or_entries(vm, argument, PropertyKind::KeyAndValue))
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
extern "C" fn object_get_own_property_names(vm: &Vm, _receiver: u64, argument: u64) -> ValueResult {
    ValueResult(own_property_keys(vm, argument, OwnPropertyKeyTypes::String))
}

/// `Object.getOwnPropertySymbols(argument)`, or the empty value (see `own_property_keys()`).
#[jit_abi]
extern "C" fn object_get_own_property_symbols(vm: &Vm, _receiver: u64, argument: u64) -> ValueResult {
    ValueResult(own_property_keys(vm, argument, OwnPropertyKeyTypes::Symbol))
}

/// `Reflect.ownKeys(argument)`, or the empty value (see `own_property_keys()`).
#[jit_abi]
extern "C" fn reflect_own_keys(vm: &Vm, _receiver: u64, argument: u64) -> ValueResult {
    ValueResult(own_property_keys(vm, argument, OwnPropertyKeyTypes::StringAndSymbol))
}

/// Object.getPrototypeOf(value) and Reflect.getPrototypeOf(value), for an object with the ordinary [[GetPrototypeOf]],
/// or the empty value.
#[jit_abi]
extern "C" fn get_prototype_of(_vm: &Vm, _receiver: u64, value: u64) -> LookupResult {
    let value = Value::from_bits(value);
    if !value.is_object() || !value.as_object().has_ordinary_get_prototype_of() {
        return LookupResult::DECLINED;
    }
    LookupResult(value.as_object().prototype().map_or(Value::NULL, Value::from_object).0)
}

/// `Object.create(prototype, properties)` where `properties` is absent or undefined, or the empty value. The object is
/// that of step 2 of the builtin, of the calling realm, whose builtin the builder checked it is.
#[jit_abi]
extern "C" fn object_create(vm: &Vm, _receiver: u64, prototype: u64, properties: u64) -> ValueResult {
    let prototype = Value::from_bits(prototype);
    let properties = Value::from_bits(properties);
    // NB: The builtin throws for other prototypes, and defines the properties.
    if !(prototype.is_object() || prototype.is_null()) || !(properties.is_empty() || properties.is_undefined()) {
        return ValueResult::DECLINED;
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let prototype = prototype.is_object().then(|| prototype.as_object());
    ValueResult(Value::from_object(Object::create(vm, realm, prototype)).0)
}

/// `Object.assign(target, source)` and `Object.assign(target)` of an object, where the source is absent (the empty
/// value), undefined or null, or an object whose properties the target takes in one go (see
/// `Object::copy_properties_in_one_go()`), or the empty value. Copying makes no object of a realm.
#[jit_abi]
extern "C" fn object_assign(vm: &Vm, _receiver: u64, target: u64, source: u64) -> ValueResult {
    let (target, source) = (Value::from_bits(target), Value::from_bits(source));
    // NB: The builtin converts primitive targets and sources to objects, and throws for an undefined or null target.
    if !target.is_object() {
        return ValueResult::DECLINED;
    }
    if !(source.is_empty()
        || source.is_nullish()
        || (source.is_object()
            && target
                .as_object()
                .copy_properties_in_one_go(vm, &source.as_object(), CopyPropertiesWith::Set)))
    {
        return ValueResult::DECLINED;
    }
    ValueResult(target.0)
}

/// `Object.getOwnPropertyDescriptor(object, key)` of an object, where that runs no code and makes no shape (see
/// `try_own_property_descriptor_without_running_code()`), or the empty value.
#[jit_abi]
extern "C" fn object_get_own_property_descriptor(vm: &Vm, _receiver: u64, object: u64, key: u64) -> ValueResult {
    let object = Value::from_bits(object);
    // NB: The builtin converts primitives to objects, and throws for undefined and null.
    if !object.is_object() {
        return ValueResult::DECLINED;
    }
    ValueResult(
        crate::runtime::object_constructor::try_own_property_descriptor_without_running_code(
            vm,
            object.as_object(),
            Value::from_bits(key),
        )
        .unwrap_or(Value::EMPTY)
        .0,
    )
}

/// `Object.defineProperty(target, key, attributes)` where it defines the property without running code (see
/// `try_define_property_without_running_code()`), or the empty value, also where the builtin throws.
#[jit_abi]
extern "C" fn object_define_property(vm: &Vm, _receiver: u64, target: u64, key: u64, attributes: u64) -> ValueResult {
    let target = Value::from_bits(target);
    if !target.is_object() {
        return ValueResult::DECLINED;
    }
    let (key, attributes) = (Value::from_bits(key), Value::from_bits(attributes));
    match crate::runtime::object_constructor::try_define_property_without_running_code(
        vm,
        target.as_object(),
        key,
        attributes,
    ) {
        Some(true) => ValueResult(target.0),
        _ => ValueResult::DECLINED,
    }
}

/// `Reflect.defineProperty(target, key, attributes)` where it runs no code (see
/// `try_define_property_without_running_code()`), or the empty value.
#[jit_abi]
extern "C" fn reflect_define_property(vm: &Vm, _receiver: u64, target: u64, key: u64, attributes: u64) -> ValueResult {
    let target = Value::from_bits(target);
    if !target.is_object() {
        return ValueResult::DECLINED;
    }
    let (key, attributes) = (Value::from_bits(key), Value::from_bits(attributes));
    ValueResult(
        crate::runtime::object_constructor::try_define_property_without_running_code(
            vm,
            target.as_object(),
            key,
            attributes,
        )
        .map_or(Value::EMPTY, Value::from_bool)
        .0,
    )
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
) -> ValueResult {
    let target = Value::from_bits(target);
    // NB: The builtin throws for targets that are not callable.
    if !target.is_function() {
        return ValueResult::DECLINED;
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
    ValueResult(function.map_or(Value::EMPTY, Value::from_object).0)
}

/// get Object.prototype.__proto__ of an object with the ordinary [[GetPrototypeOf]], or the empty value.
#[jit_abi]
extern "C" fn proto_getter(vm: &Vm, receiver: u64) -> LookupResult {
    get_prototype_of(vm, Value::UNDEFINED.0, receiver)
}

/// Object.prototype.toString of a value where it is known without running code or making a cell (the builtin's own
/// shortcut), or the empty value.
#[jit_abi]
extern "C" fn object_prototype_to_string(vm: &Vm, receiver: u64) -> LookupResult {
    let receiver = Value::from_bits(receiver);
    // NB: The tests of the receiver come first, so that the call does nothing else before the code for objects, and
    //     declines for symbols and big ints, the primitives the builtin's own steps take, right away.
    if !receiver.is_object() {
        if ObjectPrototype::is_symbol_or_big_int(receiver) {
            return LookupResult::DECLINED;
        }
        return LookupResult(primitive_object_prototype_to_string(vm, receiver));
    }
    LookupResult(
        ObjectPrototype::object_to_string_without_running_code(receiver.as_object())
            .map_or(Value::EMPTY, Value::from_string)
            .0,
    )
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
extern "C" fn function_prototype_to_string(vm: &Vm, receiver: u64) -> ValueResult {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_function() {
        return ValueResult::DECLINED;
    }
    ValueResult(Value::from_string(source_text_of_function(vm, receiver.as_function())).0)
}

/// Reflect.get(target, key) and Reflect.get(target, key, receiver) of a data property (or a missing one) that the VM's
/// keyed property lookup cache knows for an object and a string key, or of an element that indexed storage alone
/// decides for an index, as keyed gets read them, or the empty value.
#[jit_abi]
extern "C" fn reflect_get(vm: &Vm, _receiver: u64, target: u64, key: u64) -> LookupResult {
    let (target, key) = (Value::from_bits(target), Value::from_bits(key));
    // NB: The calls the helper declines return before the frame of the lookup. The VM's caches know nothing of
    //     proxies, whose [[Get]] runs their handlers.
    if !target.is_object() || !(key.is_string() || key.is_int32()) || target.as_object().is_proxy_object() {
        return LookupResult::DECLINED;
    }
    LookupResult(reflect_get_of_object(vm, target.as_object(), key))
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

/// The value of the object at the index, if the class of the object answers for its indices and has one, or the empty
/// value.
#[jit_abi]
extern "C" fn host_object_indexed_value(_vm: &Vm, object: u64, index: i32) -> ValueResult {
    let object = Value::from_bits(object);
    if !object.is_object() || index < 0 {
        return ValueResult::DECLINED;
    }
    let object = object.as_object();
    let Some(get_own_index) = object.methods().get_own_index else {
        return ValueResult::DECLINED;
    };
    // NB: Where the class throws, the slow path asks it again and throws what it throws then.
    get_own_index(&object, index as u32).map_or(ValueResult::DECLINED, |value| ValueResult(value.0))
}

/// Error.isError(argument).
#[jit_abi]
extern "C" fn error_is_error(_vm: &Vm, _receiver: u64, argument: u64) -> LookupResult {
    LookupResult(Value::from_bool(is_error(Value::from_bits(argument))).0)
}

/// Object.keys(argument).length, or -1 to resume at the call without running any user code.
#[jit_abi]
extern "C" fn object_keys_length(_vm: &Vm, _receiver: u64, argument: u64) -> Int32Result {
    let argument = Value::from_bits(argument);
    if argument.is_object() {
        let object = argument.as_object();
        if object.own_property_keys_are_those_of_its_shape()
            && let Some(count) = object.shape().cached_enumerable_string_key_count()
        {
            return Int32Result(count as u64);
        }
    }
    Int32Result(u64::from(u32::MAX))
}

/// `Object.isFrozen(value)`, or the empty value where testing the object may run code.
#[jit_abi]
extern "C" fn object_is_frozen(_vm: &Vm, _receiver: u64, value: u64) -> LookupResult {
    LookupResult(test_integrity_level(value, IntegrityLevel::Frozen))
}

/// `Object.isSealed(value)`, or the empty value where testing the object may run code.
#[jit_abi]
extern "C" fn object_is_sealed(_vm: &Vm, _receiver: u64, value: u64) -> LookupResult {
    LookupResult(test_integrity_level(value, IntegrityLevel::Sealed))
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
extern "C" fn object_is(_vm: &Vm, _receiver: u64, lhs: u64, rhs: u64) -> BoolResult {
    if lhs == rhs {
        return BoolResult(1);
    }
    let (lhs, rhs) = (Value::from_bits(lhs), Value::from_bits(rhs));
    if lhs.is_string() && rhs.is_string() {
        return BoolResult(u64::from(*lhs.as_string() == *rhs.as_string()));
    }
    BoolResult(u64::from(crate::runtime::value::same_value(lhs, rhs)))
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
extern "C" fn string_index_of(_vm: &Vm, string_value: u64, search_string: u64, position: i32) -> Int32Result {
    let (string_value, search_string) = (string(string_value), string(search_string));
    Int32Result(int32(StringPrototype::index_of_string(
        string_value.as_string(),
        search_string.as_string(),
        position,
    )))
}

/// Steps 2 to 16 of `parseInt(string, radix)`, which parse the string.
#[jit_abi]
extern "C" fn parse_int_of_string(_vm: &Vm, string_value: u64, radix: i32) -> LookupResult {
    LookupResult(GlobalObject::parse_int_string(string(string_value).as_string().utf16_string_view(), radix).0)
}

/// `new String(string)` of the String constructor `constructor`, which runs in its realm and is its own NewTarget.
#[jit_abi]
extern "C" fn new_string_object(vm: &Vm, constructor: u64, string_value: u64) -> ValueResult {
    let constructor = Value::from_bits(constructor).as_function();
    let realm = constructor.realm().expect("the String constructor has a realm");
    // NB: The "prototype" property of the String constructor is a data property that cannot change.
    let object =
        StringConstructor::create_string_object(vm, realm, string(string_value).as_string(), constructor).must();
    ValueResult(Value::from_object(object).0)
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
extern "C" fn new_map(vm: &Vm, constructor: u64) -> ValueResult {
    let (constructor, realm) = constructor_and_realm(constructor);
    ValueResult(
        Value::from_object(
            MapConstructor::create_map(vm, realm, constructor)
                .must()
                .upcast::<Object>(),
        )
        .0,
    )
}

/// `new Set()` of the Set constructor `constructor`.
#[jit_abi]
extern "C" fn new_set(vm: &Vm, constructor: u64) -> ValueResult {
    let (constructor, realm) = constructor_and_realm(constructor);
    ValueResult(
        Value::from_object(
            SetConstructor::create_set(vm, realm, constructor)
                .must()
                .upcast::<Object>(),
        )
        .0,
    )
}

/// `new WeakMap()` of the WeakMap constructor `constructor`.
#[jit_abi]
extern "C" fn new_weak_map(vm: &Vm, constructor: u64) -> ValueResult {
    let (constructor, realm) = constructor_and_realm(constructor);
    ValueResult(
        Value::from_object(
            WeakMapConstructor::create_weak_map(vm, realm, constructor)
                .must()
                .upcast::<Object>(),
        )
        .0,
    )
}

/// `new WeakSet()` of the WeakSet constructor `constructor`.
#[jit_abi]
extern "C" fn new_weak_set(vm: &Vm, constructor: u64) -> ValueResult {
    let (constructor, realm) = constructor_and_realm(constructor);
    ValueResult(
        Value::from_object(
            WeakSetConstructor::create_weak_set(vm, realm, constructor)
                .must()
                .upcast::<Object>(),
        )
        .0,
    )
}

/// `new Proxy(target, handler)` of an object target and handler, or the empty value.
#[jit_abi]
extern "C" fn new_proxy(vm: &Vm, _constructor: u64, target: u64, handler: u64) -> ValueResult {
    let (target, handler) = (Value::from_bits(target), Value::from_bits(handler));
    if !target.is_object() || !handler.is_object() {
        return ValueResult::DECLINED;
    }
    ValueResult(Value::from_object(proxy_create(vm, target, handler).must().upcast::<Object>()).0)
}

/// `new Date()` and `new Date(number)` of the Date constructor `constructor`, which runs in its realm and is its own
/// NewTarget, for the time value `date_value` the code computed.
#[jit_abi]
extern "C" fn new_date_object(vm: &Vm, constructor: u64, date_value: u64) -> ValueResult {
    let constructor = Value::from_bits(constructor).as_function();
    let realm = constructor.realm().expect("the Date constructor has a realm");
    // NB: The "prototype" property of the Date constructor is a data property that cannot change.
    let object =
        DateConstructor::create_date_object(vm, realm, constructor, Value::from_bits(date_value).as_f64()).must();
    ValueResult(Value::from_object(object).0)
}

/// `date.setTime(time)` of a Date object and a number, or the empty value.
#[jit_abi]
extern "C" fn date_set_time(_vm: &Vm, date: u64, time: u64) -> ValueResult {
    let (date, time) = (Value::from_bits(date), Value::from_bits(time));
    if !date.is_object() || !time.is_number() {
        return ValueResult::DECLINED;
    }
    let Some(date) = date.as_object().downcast::<Date>() else {
        return ValueResult::DECLINED;
    };
    ValueResult(Value::from_f64(set_time_of_date(&date, time.as_f64())).0)
}

/// `Date.parse(string)` of a string that parses, or the empty value.
#[jit_abi]
extern "C" fn date_parse(_vm: &Vm, _receiver: u64, string_value: u64) -> LookupResult {
    LookupResult(
        parse_recognized_date_string(string(string_value).as_string().utf16_string_view())
            .map_or(Value::EMPTY, Value::from_f64)
            .0,
    )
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
extern "C" fn new_regexp_object(vm: &Vm, constructor: u64, pattern: u64, flags: u64) -> ValueResult {
    ValueResult(regexp_of_strings(
        vm,
        Value::from_bits(constructor).as_function(),
        pattern,
        flags,
    ))
}

/// `RegExp(pattern, flags)` of the RegExp constructor of the realm of the code, called with a string pattern, which is
/// no RegExp object, so NewTarget becomes the constructor itself (see `regexp_of_strings()`).
#[jit_abi]
extern "C" fn regexp_call(vm: &Vm, _this_value: u64, pattern: u64, flags: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    ValueResult(regexp_of_strings(
        vm,
        realm.intrinsics().regexp_constructor(vm).upcast(),
        pattern,
        flags,
    ))
}

/// The String iterator that GetIterator gets for `string`: what %String.prototype%[@@iterator] of the realm returns for
/// it. Or the empty value, where strings are not iterated with the builtin iterators of the realm, or not without
/// running code.
#[jit_abi]
extern "C" fn get_string_iterator(vm: &Vm, string_value: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    if !realm_watchpoints::strings_are_iterated_with_builtin_iterators(vm, realm) {
        return ValueResult::DECLINED;
    }
    let string = string(string_value).as_string().utf16_string();
    ValueResult(Value::from_object(StringIterator::create(vm, realm, string).upcast::<Object>()).0)
}

/// The Map iterator that GetIterator gets for `value` without running any code, or the empty value.
#[jit_abi]
extern "C" fn get_map_iterator(vm: &Vm, value: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    ValueResult(
        MapIterator::get_iterator_without_running_code(vm, realm, Value::from_bits(value))
            .map_or(Value::EMPTY, |iterator| Value::from_object(iterator.upcast::<Object>()))
            .0,
    )
}

/// The Set iterator that GetIterator gets for `value` without running any code, or the empty value.
#[jit_abi]
extern "C" fn get_set_iterator(vm: &Vm, value: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    ValueResult(
        SetIterator::get_iterator_without_running_code(vm, realm, Value::from_bits(value))
            .map_or(Value::EMPTY, |iterator| Value::from_object(iterator.upcast::<Object>()))
            .0,
    )
}

/// The array iterator that GetIterator gets for `value` without running any code, or the empty value.
#[jit_abi]
extern "C" fn get_array_iterator(vm: &Vm, value: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    ValueResult(
        ArrayIterator::get_iterator_without_running_code(vm, realm, Value::from_bits(value))
            .map_or(Value::EMPTY, |iterator| Value::from_object(iterator.upcast::<Object>()))
            .0,
    )
}

/// `string.toLowerCase()`.
#[jit_abi]
extern "C" fn string_to_lowercase(vm: &Vm, string_value: u64) -> ValueResult {
    ValueResult(
        StringPrototype::to_lowercase_string(vm, string(string_value).as_string())
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `string.toUpperCase()`.
#[jit_abi]
extern "C" fn string_to_uppercase(vm: &Vm, string_value: u64) -> ValueResult {
    ValueResult(
        StringPrototype::to_uppercase_string(vm, string(string_value).as_string())
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `string.lastIndexOf(search_string, position)`.
#[jit_abi]
extern "C" fn string_last_index_of(_vm: &Vm, string_value: u64, search_string: u64, position: i32) -> Int32Result {
    let (string_value, search_string) = (string(string_value), string(search_string));
    Int32Result(int32(StringPrototype::last_index_of_string(
        string_value.as_string(),
        search_string.as_string(),
        position,
    )))
}

/// `string.includes(search_string, position)`.
#[jit_abi]
extern "C" fn string_includes(_vm: &Vm, string_value: u64, search_string: u64, position: i32) -> BoolResult {
    let (string_value, search_string) = (string(string_value), string(search_string));
    BoolResult(u64::from(StringPrototype::includes_string(
        string_value.as_string(),
        search_string.as_string(),
        position,
    )))
}

/// `string.startsWith(search_string, position)`.
#[jit_abi]
extern "C" fn string_starts_with(_vm: &Vm, string_value: u64, search_string: u64, position: i32) -> BoolResult {
    let (string_value, search_string) = (string(string_value), string(search_string));
    BoolResult(u64::from(StringPrototype::starts_with_string(
        string_value.as_string(),
        search_string.as_string(),
        position,
    )))
}

/// `string.endsWith(search_string, end_position)`.
#[jit_abi]
extern "C" fn string_ends_with(_vm: &Vm, string_value: u64, search_string: u64, end_position: i32) -> BoolResult {
    let (string_value, search_string) = (string(string_value), string(search_string));
    BoolResult(u64::from(StringPrototype::ends_with_string(
        string_value.as_string(),
        search_string.as_string(),
        end_position,
    )))
}

/// `string.slice(start, end)`.
#[jit_abi]
extern "C" fn string_slice(vm: &Vm, string_value: u64, start: i32, end: i32) -> StringResult {
    StringResult(StringPrototype::slice_string(vm, string(string_value).as_string(), start, end).0)
}

/// `string.substring(start, end)`.
#[jit_abi]
extern "C" fn string_substring(vm: &Vm, string_value: u64, start: i32, end: i32) -> StringResult {
    StringResult(StringPrototype::substring_string(vm, string(string_value).as_string(), start, end).0)
}

/// `string.substr(start, length)`.
#[jit_abi]
extern "C" fn string_substr(vm: &Vm, string_value: u64, start: i32, length: i32) -> StringResult {
    StringResult(
        StringPrototype::substr_string(
            vm,
            string(string_value).as_string(),
            f64::from(start),
            Some(f64::from(length)),
        )
        .0,
    )
}

/// `string.trim()`.
#[jit_abi]
extern "C" fn string_trim(vm: &Vm, string_value: u64) -> StringResult {
    StringResult(trim_primitive_string(vm, string(string_value).as_string(), TrimMode::Both).0)
}

/// `string.trimStart()`.
#[jit_abi]
extern "C" fn string_trim_start(vm: &Vm, string_value: u64) -> StringResult {
    StringResult(trim_primitive_string(vm, string(string_value).as_string(), TrimMode::Left).0)
}

/// `string.trimEnd()`.
#[jit_abi]
extern "C" fn string_trim_end(vm: &Vm, string_value: u64) -> StringResult {
    StringResult(trim_primitive_string(vm, string(string_value).as_string(), TrimMode::Right).0)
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
extern "C" fn string_replace(vm: &Vm, string_value: u64, search_value: u64, replace_value: u64) -> ValueResult {
    ValueResult(running_no_code(
        vm,
        StringPrototype::replace_running_no_code(
            vm,
            string(string_value).as_string(),
            Value::from_bits(search_value),
            Value::from_bits(replace_value),
        ),
    ))
}

/// `string.replaceAll(search_value, replace_value)` where it runs no code (see
/// `StringPrototype::replace_all_running_no_code()`). The empty value otherwise.
#[jit_abi]
extern "C" fn string_replace_all(vm: &Vm, string_value: u64, search_value: u64, replace_value: u64) -> ValueResult {
    ValueResult(running_no_code(
        vm,
        StringPrototype::replace_all_running_no_code(
            vm,
            string(string_value).as_string(),
            Value::from_bits(search_value),
            Value::from_bits(replace_value),
        ),
    ))
}

/// `string.match(regexp)` where it runs no code (see `StringPrototype::match_running_no_code()`). The empty value
/// otherwise.
#[jit_abi]
extern "C" fn string_match(vm: &Vm, string_value: u64, regexp: u64) -> ValueResult {
    ValueResult(running_no_code(
        vm,
        StringPrototype::match_running_no_code(vm, string(string_value).as_string(), Value::from_bits(regexp)),
    ))
}

/// `string.search(regexp)` where it runs no code (see `StringPrototype::search_running_no_code()`). The empty value
/// otherwise.
#[jit_abi]
extern "C" fn string_search(vm: &Vm, string_value: u64, regexp: u64) -> ValueResult {
    ValueResult(running_no_code(
        vm,
        StringPrototype::search_running_no_code(vm, string(string_value).as_string(), Value::from_bits(regexp)),
    ))
}

/// `string.matchAll(regexp)` where it runs no code (see `StringPrototype::match_all_running_no_code()`). The empty
/// value otherwise.
#[jit_abi]
extern "C" fn string_match_all(vm: &Vm, string_value: u64, regexp: u64) -> ValueResult {
    ValueResult(running_no_code(
        vm,
        StringPrototype::match_all_running_no_code(vm, string(string_value).as_string(), Value::from_bits(regexp)),
    ))
}

/// `string.split(separator, limit)` for a limit that is absent (the empty value) or anything else, where it runs no
/// code (see `StringPrototype::split_running_no_code()`). The empty value otherwise.
#[jit_abi]
extern "C" fn string_split(vm: &Vm, string_value: u64, separator: u64, limit: u64) -> ValueResult {
    let limit = match Value::from_bits(limit) {
        absent if absent == Value::EMPTY => Value::UNDEFINED,
        limit => limit,
    };
    ValueResult(running_no_code(
        vm,
        StringPrototype::split_running_no_code(
            vm,
            string(string_value).as_string(),
            Value::from_bits(separator),
            limit,
        ),
    ))
}

/// `string.localeCompare(that_value)`, or the empty value where the comparison needs the default collator of the realm
/// and the realm has not made it yet.
#[jit_abi]
extern "C" fn string_locale_compare(vm: &Vm, string_value: u64, that_value: u64) -> ValueResult {
    ValueResult(
        StringPrototype::locale_compare_strings(
            vm,
            string(string_value).as_string(),
            string(that_value).as_string(),
            false,
        )
        .must()
        .unwrap_or(Value::EMPTY)
        .0,
    )
}

/// `string.toLocaleLowerCase()`, which maps the case for the default locale.
#[jit_abi]
extern "C" fn string_to_locale_lowercase(vm: &Vm, string_value: u64) -> ValueResult {
    ValueResult(
        transform_case_string(
            vm,
            string(string_value).as_string(),
            Value::UNDEFINED,
            TargetCase::Lower,
        )
        .unwrap_or(Value::EMPTY)
        .0,
    )
}

/// `string.toLocaleUpperCase()`, which maps the case for the default locale.
#[jit_abi]
extern "C" fn string_to_locale_uppercase(vm: &Vm, string_value: u64) -> ValueResult {
    ValueResult(
        transform_case_string(
            vm,
            string(string_value).as_string(),
            Value::UNDEFINED,
            TargetCase::Upper,
        )
        .unwrap_or(Value::EMPTY)
        .0,
    )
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
extern "C" fn string_pad_start(vm: &Vm, string_value: u64, max_length: i32, fill_string: u64) -> ValueResult {
    ValueResult(pad(vm, string_value, max_length, fill_string, PadPlacement::Start))
}

/// `string.padEnd(max_length, fill_string)`, or the empty value (see `pad()`).
#[jit_abi]
extern "C" fn string_pad_end(vm: &Vm, string_value: u64, max_length: i32, fill_string: u64) -> ValueResult {
    ValueResult(pad(vm, string_value, max_length, fill_string, PadPlacement::End))
}

/// `Symbol(description)`, for a description that is a string or absent (the empty value) or undefined, or the empty
/// value for other descriptions, whose conversion may run code.
#[jit_abi]
extern "C" fn symbol(vm: &Vm, _receiver: u64, description: u64) -> ValueResult {
    let description = Value::from_bits(description);
    if description == Value::EMPTY || description.is_undefined() {
        return ValueResult(SymbolConstructor::create_symbol(vm, None).0);
    }
    if !description.is_string() {
        return ValueResult::DECLINED;
    }
    ValueResult(SymbolConstructor::create_symbol(vm, Some(description.as_string().utf16_string())).0)
}

/// `symbol.toString()` of a symbol, or the empty value for other `this` values.
#[jit_abi]
extern "C" fn symbol_to_string(vm: &Vm, symbol: u64) -> ValueResult {
    let symbol = Value::from_bits(symbol);
    if !symbol.is_symbol() {
        return ValueResult::DECLINED;
    }
    ValueResult(
        SymbolPrototype::descriptive_string(vm, symbol.as_symbol())
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `regexp.test(string)`, or the empty value when the call needs the ordinary path.
#[jit_abi]
extern "C" fn regexp_test(vm: &Vm, regexp: u64, string_value: u64) -> ValueResult {
    let receiver = Value::from_bits(regexp);
    if !receiver.is_object() {
        return ValueResult::DECLINED;
    }
    ValueResult(
        RegExpPrototype::test_running_no_code(vm, receiver.as_object(), string(string_value).as_string())
            .ok()
            .flatten()
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `regexp.exec(string)`, for a RegExp object `regexp` whose exec runs no code (see
/// `regexp_builtin_exec_running_no_code()`).
#[jit_abi]
extern "C" fn regexp_exec(vm: &Vm, regexp: u64, string_value: u64) -> ValueResult {
    ValueResult(
        regexp_builtin_exec_running_no_code(vm, Value::from_bits(regexp), string(string_value).as_string())
            .map_or(Value::EMPTY.0, |result| result.0),
    )
}

/// `regexp[Symbol.match](string)`, or the empty value where it would run code or throw.
#[jit_abi]
extern "C" fn regexp_symbol_match(vm: &Vm, regexp: u64, string_value: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let Some(regexp) = RegExpPrototype::known_unmodified_regexp(realm, Value::from_bits(regexp)) else {
        return ValueResult(declined(vm));
    };
    ValueResult(running_no_code(
        vm,
        RegExpPrototype::symbol_match_fast_path(vm, realm, regexp, string(string_value).as_string()).ok(),
    ))
}

/// `regexp[Symbol.search](string)`, or the empty value where it would run code or throw.
#[jit_abi]
extern "C" fn regexp_symbol_search(vm: &Vm, regexp: u64, string_value: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let Some(regexp) = RegExpPrototype::known_unmodified_regexp(realm, Value::from_bits(regexp)) else {
        return ValueResult(declined(vm));
    };
    ValueResult(running_no_code(
        vm,
        RegExpPrototype::symbol_search_fast_path(vm, regexp, string(string_value).as_string()).ok(),
    ))
}

/// `regexp[Symbol.replace](string, replace_string)` of a string replacement, or the empty value where it would run
/// code or throw.
#[jit_abi]
extern "C" fn regexp_symbol_replace(vm: &Vm, regexp: u64, string_value: u64, replace_string: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let Some(regexp) = RegExpPrototype::known_unmodified_regexp(realm, Value::from_bits(regexp)) else {
        return ValueResult(declined(vm));
    };
    let string_value = string(string_value).as_string();
    let replace_string = string(replace_string).as_string();
    let Some(replacement) = StringPrototype::literal_replacement_that_fits(string_value, &replace_string) else {
        return ValueResult(declined(vm));
    };
    ValueResult(running_no_code(
        vm,
        RegExpPrototype::symbol_replace_running_no_code(vm, realm, regexp, string_value, replacement)
            .ok()
            .flatten(),
    ))
}

/// `regexp[Symbol.split](string, limit)`, for a limit that is a number or absent (the empty value) or undefined, or the
/// empty value where it would run code or throw.
#[jit_abi]
extern "C" fn regexp_symbol_split(vm: &Vm, regexp: u64, string_value: u64, limit: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let Some(regexp) = RegExpPrototype::known_unmodified_regexp(realm, Value::from_bits(regexp)) else {
        return ValueResult(declined(vm));
    };
    let limit = match Value::from_bits(limit) {
        absent if absent == Value::EMPTY => Value::UNDEFINED,
        limit => limit,
    };
    ValueResult(running_no_code(
        vm,
        RegExpPrototype::symbol_split_running_no_code(vm, realm, regexp, string(string_value).as_string(), limit)
            .ok()
            .flatten(),
    ))
}

/// `regexp[Symbol.matchAll](string)`, or the empty value where it would run code or throw.
#[jit_abi]
extern "C" fn regexp_symbol_match_all(vm: &Vm, regexp: u64, string_value: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let Some(regexp) = RegExpPrototype::known_unmodified_regexp(realm, Value::from_bits(regexp)) else {
        return ValueResult(declined(vm));
    };
    ValueResult(running_no_code(
        vm,
        RegExpPrototype::symbol_match_all_fast_path(vm, realm, regexp, string(string_value).as_string()).ok(),
    ))
}

/// `iterator.next()` of a RegExp String iterator, or the empty value for other receivers, and where it would run code,
/// or throw (see `RegExpStringIteratorPrototype::step()`).
#[jit_abi]
extern "C" fn regexp_string_iterator_next(vm: &Vm, iterator: u64) -> ValueResult {
    let Some(iterator) = this_object::<RegExpStringIterator>(iterator) else {
        return ValueResult(declined(vm));
    };
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    ValueResult(running_no_code(
        vm,
        RegExpStringIteratorPrototype::step(vm, realm, iterator, true)
            .ok()
            .flatten(),
    ))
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
extern "C" fn regexp_has_indices(_vm: &Vm, regexp: u64) -> LookupResult {
    LookupResult(regexp_flag(regexp, RegExpFlags::HAS_INDICES))
}

/// `regexp.global`.
#[jit_abi]
extern "C" fn regexp_global(_vm: &Vm, regexp: u64) -> LookupResult {
    LookupResult(regexp_flag(regexp, RegExpFlags::GLOBAL))
}

/// `regexp.ignoreCase`.
#[jit_abi]
extern "C" fn regexp_ignore_case(_vm: &Vm, regexp: u64) -> LookupResult {
    LookupResult(regexp_flag(regexp, RegExpFlags::IGNORE_CASE))
}

/// `regexp.multiline`.
#[jit_abi]
extern "C" fn regexp_multiline(_vm: &Vm, regexp: u64) -> LookupResult {
    LookupResult(regexp_flag(regexp, RegExpFlags::MULTILINE))
}

/// `regexp.dotAll`.
#[jit_abi]
extern "C" fn regexp_dot_all(_vm: &Vm, regexp: u64) -> LookupResult {
    LookupResult(regexp_flag(regexp, RegExpFlags::DOT_ALL))
}

/// `regexp.unicode`.
#[jit_abi]
extern "C" fn regexp_unicode(_vm: &Vm, regexp: u64) -> LookupResult {
    LookupResult(regexp_flag(regexp, RegExpFlags::UNICODE))
}

/// `regexp.unicodeSets`.
#[jit_abi]
extern "C" fn regexp_unicode_sets(_vm: &Vm, regexp: u64) -> LookupResult {
    LookupResult(regexp_flag(regexp, RegExpFlags::UNICODE_SETS))
}

/// `regexp.sticky`.
#[jit_abi]
extern "C" fn regexp_sticky(_vm: &Vm, regexp: u64) -> LookupResult {
    LookupResult(regexp_flag(regexp, RegExpFlags::STICKY))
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
extern "C" fn temporal_duration_years(_vm: &Vm, duration: u64) -> LookupResult {
    LookupResult(
        this_object::<Duration>(duration)
            .map_or(Value::EMPTY, |duration| Value::from_f64(duration.years()))
            .0,
    )
}

/// `duration.months`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_months(_vm: &Vm, duration: u64) -> LookupResult {
    LookupResult(
        this_object::<Duration>(duration)
            .map_or(Value::EMPTY, |duration| Value::from_f64(duration.months()))
            .0,
    )
}

/// `duration.weeks`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_weeks(_vm: &Vm, duration: u64) -> LookupResult {
    LookupResult(
        this_object::<Duration>(duration)
            .map_or(Value::EMPTY, |duration| Value::from_f64(duration.weeks()))
            .0,
    )
}

/// `duration.days`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_days(_vm: &Vm, duration: u64) -> LookupResult {
    LookupResult(
        this_object::<Duration>(duration)
            .map_or(Value::EMPTY, |duration| Value::from_f64(duration.days()))
            .0,
    )
}

/// `duration.hours`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_hours(_vm: &Vm, duration: u64) -> LookupResult {
    LookupResult(
        this_object::<Duration>(duration)
            .map_or(Value::EMPTY, |duration| Value::from_f64(duration.hours()))
            .0,
    )
}

/// `duration.minutes`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_minutes(_vm: &Vm, duration: u64) -> LookupResult {
    LookupResult(
        this_object::<Duration>(duration)
            .map_or(Value::EMPTY, |duration| Value::from_f64(duration.minutes()))
            .0,
    )
}

/// `duration.seconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_seconds(_vm: &Vm, duration: u64) -> LookupResult {
    LookupResult(
        this_object::<Duration>(duration)
            .map_or(Value::EMPTY, |duration| Value::from_f64(duration.seconds()))
            .0,
    )
}

/// `duration.milliseconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_milliseconds(_vm: &Vm, duration: u64) -> LookupResult {
    LookupResult(
        this_object::<Duration>(duration)
            .map_or(Value::EMPTY, |duration| Value::from_f64(duration.milliseconds()))
            .0,
    )
}

/// `duration.microseconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_microseconds(_vm: &Vm, duration: u64) -> LookupResult {
    LookupResult(
        this_object::<Duration>(duration)
            .map_or(Value::EMPTY, |duration| Value::from_f64(duration.microseconds()))
            .0,
    )
}

/// `duration.nanoseconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_duration_nanoseconds(_vm: &Vm, duration: u64) -> LookupResult {
    LookupResult(
        this_object::<Duration>(duration)
            .map_or(Value::EMPTY, |duration| Value::from_f64(duration.nanoseconds()))
            .0,
    )
}

/// `instant.epochMilliseconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_instant_epoch_milliseconds(_vm: &Vm, instant: u64) -> LookupResult {
    LookupResult(
        this_object::<Instant>(instant)
            .map_or(Value::EMPTY, |instant| {
                epoch_milliseconds(instant.epoch_nanoseconds().big_integer())
            })
            .0,
    )
}

/// `zonedDateTime.epochMilliseconds`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_zoned_date_time_epoch_milliseconds(_vm: &Vm, zoned_date_time: u64) -> LookupResult {
    LookupResult(
        this_object::<ZonedDateTime>(zoned_date_time)
            .map_or(Value::EMPTY, |zoned_date_time| {
                epoch_milliseconds(zoned_date_time.epoch_nanoseconds().big_integer())
            })
            .0,
    )
}

/// `plainTime.hour`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_hour(_vm: &Vm, plain_time: u64) -> LookupResult {
    LookupResult(plain_time_field(plain_time, |time| i32::from(time.hour)))
}

/// `plainTime.minute`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_minute(_vm: &Vm, plain_time: u64) -> LookupResult {
    LookupResult(plain_time_field(plain_time, |time| i32::from(time.minute)))
}

/// `plainTime.second`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_second(_vm: &Vm, plain_time: u64) -> LookupResult {
    LookupResult(plain_time_field(plain_time, |time| i32::from(time.second)))
}

/// `plainTime.millisecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_millisecond(_vm: &Vm, plain_time: u64) -> LookupResult {
    LookupResult(plain_time_field(plain_time, |time| i32::from(time.millisecond)))
}

/// `plainTime.microsecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_microsecond(_vm: &Vm, plain_time: u64) -> LookupResult {
    LookupResult(plain_time_field(plain_time, |time| i32::from(time.microsecond)))
}

/// `plainTime.nanosecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_time_nanosecond(_vm: &Vm, plain_time: u64) -> LookupResult {
    LookupResult(plain_time_field(plain_time, |time| i32::from(time.nanosecond)))
}

/// `plainDateTime.hour`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_hour(_vm: &Vm, plain_date_time: u64) -> LookupResult {
    LookupResult(plain_date_time_field(plain_date_time, |time| i32::from(time.hour)))
}

/// `plainDateTime.minute`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_minute(_vm: &Vm, plain_date_time: u64) -> LookupResult {
    LookupResult(plain_date_time_field(plain_date_time, |time| i32::from(time.minute)))
}

/// `plainDateTime.second`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_second(_vm: &Vm, plain_date_time: u64) -> LookupResult {
    LookupResult(plain_date_time_field(plain_date_time, |time| i32::from(time.second)))
}

/// `plainDateTime.millisecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_millisecond(_vm: &Vm, plain_date_time: u64) -> LookupResult {
    LookupResult(plain_date_time_field(plain_date_time, |time| {
        i32::from(time.millisecond)
    }))
}

/// `plainDateTime.microsecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_microsecond(_vm: &Vm, plain_date_time: u64) -> LookupResult {
    LookupResult(plain_date_time_field(plain_date_time, |time| {
        i32::from(time.microsecond)
    }))
}

/// `plainDateTime.nanosecond`, or the empty value if the `this` value is no Temporal object of its kind.
#[jit_abi]
extern "C" fn temporal_plain_date_time_nanosecond(_vm: &Vm, plain_date_time: u64) -> LookupResult {
    LookupResult(plain_date_time_field(plain_date_time, |time| {
        i32::from(time.nanosecond)
    }))
}

/// `array.concat(argument)`, or the empty value where the call needs the ordinary path.
#[jit_abi]
extern "C" fn array_concat(vm: &Vm, receiver: u64, argument: u64) -> ValueResult {
    ValueResult(
        crate::runtime::array_prototype::try_concat_arrays(vm, Value::from_bits(receiver), Value::from_bits(argument))
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `ArraySpeciesCreate(originalArray, length)` of the builtins written in JavaScript, where it is ArrayCreate(length)
/// in the calling realm, whose abstract operation the builder checked it is, or the empty value.
#[jit_abi]
extern "C" fn array_species_create(vm: &Vm, _receiver: u64, original_array: u64, length: i32) -> ValueResult {
    let original_array = Value::from_bits(original_array);
    // NB: The builtins pass an object and a length from ToLength, which is never negative.
    if length < 0 || !original_array.is_object() {
        return ValueResult::DECLINED;
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    if !crate::runtime::array_prototype::array_species_create_is_array_create(vm, realm, &original_array.as_object()) {
        return ValueResult::DECLINED;
    }
    // NB: ArrayCreate throws only for lengths above 2^32 - 1.
    let array = Array::create(vm, realm, length as u64, None).must();
    crate::runtime::intrinsics::reserve_species_array_elements(&array, length as u64);
    ValueResult(Value::from_object(array).0)
}

/// `array.includes(search_element, from_index)` of a simple packed array, or the empty value.
#[jit_abi]
extern "C" fn array_includes(_vm: &Vm, receiver: u64, search_element: u64, from_index: i32) -> ValueResult {
    ValueResult(search_array(receiver, search_element, from_index, true))
}

/// `array.indexOf(search_element, from_index)` of a simple packed array, or the empty value.
#[jit_abi]
extern "C" fn array_index_of(_vm: &Vm, receiver: u64, search_element: u64, from_index: i32) -> ValueResult {
    ValueResult(search_array(receiver, search_element, from_index, false))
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
extern "C" fn array_join(vm: &Vm, receiver: u64, separator: u64) -> ValueResult {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return ValueResult::DECLINED;
    }
    // NB: Calls that pass no separator pass the empty value, which stands for undefined here.
    let separator = Value::from_bits(separator);
    let separator = if separator.is_empty() {
        Value::UNDEFINED
    } else {
        separator
    };
    ValueResult(
        crate::runtime::array_prototype::try_join_array(vm, receiver.as_object(), separator)
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `array.unshift(item)`, or the empty value where the call needs the ordinary path.
#[jit_abi]
extern "C" fn array_unshift(_vm: &Vm, receiver: u64, item: u64) -> ValueResult {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return ValueResult::DECLINED;
    }
    ValueResult(
        crate::runtime::array_prototype::try_unshift_array(receiver.as_object(), [Value::from_bits(item)].into_iter())
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `BigInt(value)` of an integral number or a BigInt, which converts without running code or throwing, or the
/// empty value.
#[jit_abi]
extern "C" fn bigint_of_value(vm: &Vm, _receiver: u64, value: u64) -> ValueResult {
    let value = Value::from_bits(value);
    if value.is_bigint() {
        return ValueResult(value.0);
    }
    if !value.is_number() || !value.is_integral_number() {
        return ValueResult::DECLINED;
    }
    ValueResult(Value::from_bigint(number_to_bigint(vm, value).must()).0)
}

/// `BigInt.asIntN(bits, bigint)` of a BigInt and a non-negative number of bits, or the empty value.
#[jit_abi]
extern "C" fn bigint_as_int_n(vm: &Vm, _receiver: u64, bits: i32, bigint: u64) -> ValueResult {
    ValueResult(bigint_modulo(vm, bits, bigint, big_int_algorithms::as_int_n))
}

/// `BigInt.asUintN(bits, bigint)` of a BigInt and a non-negative number of bits, or the empty value.
#[jit_abi]
extern "C" fn bigint_as_uint_n(vm: &Vm, _receiver: u64, bits: i32, bigint: u64) -> ValueResult {
    ValueResult(bigint_modulo(vm, bits, bigint, big_int_algorithms::as_uint_n))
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
extern "C" fn array_slice(vm: &Vm, receiver: u64, start: i32, end: i32) -> ValueResult {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return ValueResult::DECLINED;
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    ValueResult(
        crate::runtime::array_prototype::try_slice_packed_array(vm, realm, receiver.as_object(), start, end)
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `array.shift()`, or the empty value where the call needs the ordinary path.
#[jit_abi]
extern "C" fn array_shift(_vm: &Vm, receiver: u64) -> ValueResult {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return ValueResult::DECLINED;
    }
    ValueResult(
        crate::runtime::array_prototype::try_shift_array(receiver.as_object())
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `array.reverse()`, or the empty value where the call needs the ordinary path.
#[jit_abi]
extern "C" fn array_reverse(_vm: &Vm, receiver: u64) -> ValueResult {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return ValueResult::DECLINED;
    }
    ValueResult(
        crate::runtime::array_prototype::try_reverse_array(receiver.as_object())
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// Number.prototype.toString on a primitive number. Leave unboxing, coercion and errors to the builtin.
#[jit_abi]
extern "C" fn number_to_string(vm: &Vm, receiver: u64, radix: i32) -> ValueResult {
    let number = Value::from_bits(receiver);
    if !number.is_number() || !(2..=36).contains(&radix) {
        return ValueResult::DECLINED;
    }
    ValueResult(NumberPrototype::to_string_with_radix(vm, number, radix as u32).0)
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
extern "C" fn number_to_fixed(vm: &Vm, receiver: u64, fraction_digits: u64) -> ValueResult {
    let Some(number) = number_prototype::number_value(Value::from_bits(receiver)) else {
        return ValueResult::DECLINED;
    };
    let Some(fraction_digits) = digit_count(fraction_digits) else {
        return ValueResult::DECLINED;
    };
    ValueResult(
        NumberPrototype::fixed_string(vm, number, fraction_digits.unwrap_or(0.0))
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `x.toPrecision(precision)` of a number or Number object, or the empty value (see `number_to_fixed()`).
#[jit_abi]
extern "C" fn number_to_precision(vm: &Vm, receiver: u64, precision: u64) -> ValueResult {
    let Some(number) = number_prototype::number_value(Value::from_bits(receiver)) else {
        return ValueResult::DECLINED;
    };
    let Some(precision) = digit_count(precision) else {
        return ValueResult::DECLINED;
    };
    ValueResult(
        NumberPrototype::precision_string(vm, number, precision)
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `x.toExponential(fraction_digits)` of a number or Number object, or the empty value (see `number_to_fixed()`).
#[jit_abi]
extern "C" fn number_to_exponential(vm: &Vm, receiver: u64, fraction_digits: u64) -> ValueResult {
    let Some(number) = number_prototype::number_value(Value::from_bits(receiver)) else {
        return ValueResult::DECLINED;
    };
    let Some(fraction_digits) = digit_count(fraction_digits) else {
        return ValueResult::DECLINED;
    };
    ValueResult(
        NumberPrototype::exponential_string(vm, number, fraction_digits)
            .unwrap_or(Value::EMPTY)
            .0,
    )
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
extern "C" fn map_get(_vm: &Vm, map_value: u64, key: u64) -> LookupResult {
    let Some(map) = map(map_value) else {
        return LookupResult::DECLINED;
    };
    LookupResult(
        map.map_get(canonicalize_keyed_collection_key(Value::from_bits(key)))
            .unwrap_or(Value::UNDEFINED)
            .0,
    )
}

/// `map.has(key)`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_has(_vm: &Vm, map_value: u64, key: u64) -> LookupResult {
    let Some(map) = map(map_value) else {
        return LookupResult::DECLINED;
    };
    LookupResult(Value::from_bool(map.map_has(canonicalize_keyed_collection_key(Value::from_bits(key)))).0)
}

/// `map.set(key, value)`, or the empty value for an incompatible receiver.
#[jit_abi]
extern "C" fn map_set(vm: &Vm, map_value: u64, key: u64, value: u64) -> ValueResult {
    let Some(map) = map(map_value) else {
        return ValueResult::DECLINED;
    };
    map.map_set(
        vm,
        canonicalize_keyed_collection_key(Value::from_bits(key)),
        Value::from_bits(value),
    );
    ValueResult(map_value)
}

/// `map.delete(key)`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_delete(vm: &Vm, map_value: u64, key: u64) -> ValueResult {
    let Some(map) = map(map_value) else {
        return ValueResult::DECLINED;
    };
    ValueResult(Value::from_bool(map.map_remove(vm, canonicalize_keyed_collection_key(Value::from_bits(key)))).0)
}

/// `set.has(value)`, or the empty value if the `this` value is no Set.
#[jit_abi]
extern "C" fn set_has(_vm: &Vm, set_value: u64, value: u64) -> LookupResult {
    let Some(set) = this_object::<Set>(set_value) else {
        return LookupResult::DECLINED;
    };
    LookupResult(Value::from_bool(set.set_has(canonicalize_keyed_collection_key(Value::from_bits(value)))).0)
}

/// `set.add(value)`, or the empty value if the `this` value is no Set.
#[jit_abi]
extern "C" fn set_add(vm: &Vm, set_value: u64, value: u64) -> ValueResult {
    let Some(set) = this_object::<Set>(set_value) else {
        return ValueResult::DECLINED;
    };
    set.set_add(vm, canonicalize_keyed_collection_key(Value::from_bits(value)));
    ValueResult(set_value)
}

/// `set.delete(value)`, or the empty value if the `this` value is no Set.
#[jit_abi]
extern "C" fn set_delete(vm: &Vm, set_value: u64, value: u64) -> ValueResult {
    let Some(set) = this_object::<Set>(set_value) else {
        return ValueResult::DECLINED;
    };
    ValueResult(Value::from_bool(set.set_remove(vm, canonicalize_keyed_collection_key(Value::from_bits(value)))).0)
}

/// `weak_map.get(key)`, or the empty value if the `this` value is no WeakMap.
#[jit_abi]
extern "C" fn weak_map_get(_vm: &Vm, weak_map_value: u64, key: u64) -> LookupResult {
    let Some(weak_map) = this_object::<WeakMap>(weak_map_value) else {
        return LookupResult::DECLINED;
    };
    let key = Value::from_bits(key);
    if !can_be_held_weakly(key) {
        return LookupResult(Value::UNDEFINED.0);
    }
    LookupResult(weak_map.weak_map_get(key.as_cell()).unwrap_or(Value::UNDEFINED).0)
}

/// `weak_map.has(key)`, or the empty value if the `this` value is no WeakMap.
#[jit_abi]
extern "C" fn weak_map_has(_vm: &Vm, weak_map_value: u64, key: u64) -> LookupResult {
    let Some(weak_map) = this_object::<WeakMap>(weak_map_value) else {
        return LookupResult::DECLINED;
    };
    let key = Value::from_bits(key);
    LookupResult(Value::from_bool(can_be_held_weakly(key) && weak_map.weak_map_has(key.as_cell())).0)
}

/// `weak_map.set(key, value)`, or the empty value if the `this` value is no WeakMap or the key cannot be held weakly,
/// which the builtin throws for.
#[jit_abi]
extern "C" fn weak_map_set(vm: &Vm, weak_map_value: u64, key: u64, value: u64) -> ValueResult {
    let Some(weak_map) = this_object::<WeakMap>(weak_map_value) else {
        return ValueResult::DECLINED;
    };
    let key = Value::from_bits(key);
    if !can_be_held_weakly(key) {
        return ValueResult::DECLINED;
    }
    preserve_identity_of_value_held_weakly(key);
    weak_map.weak_map_set(vm, key.as_cell(), Value::from_bits(value));
    ValueResult(weak_map_value)
}

/// `weak_set.has(value)`, or the empty value if the `this` value is no WeakSet.
#[jit_abi]
extern "C" fn weak_set_has(_vm: &Vm, weak_set_value: u64, value: u64) -> LookupResult {
    let Some(weak_set) = this_object::<WeakSet>(weak_set_value) else {
        return LookupResult::DECLINED;
    };
    let value = Value::from_bits(value);
    LookupResult(Value::from_bool(can_be_held_weakly(value) && weak_set.weak_set_has(value.as_cell())).0)
}

/// `weak_set.add(value)`, or the empty value if the `this` value is no WeakSet or the value cannot be held weakly, which
/// the builtin throws for.
#[jit_abi]
extern "C" fn weak_set_add(vm: &Vm, weak_set_value: u64, value: u64) -> ValueResult {
    let Some(weak_set) = this_object::<WeakSet>(weak_set_value) else {
        return ValueResult::DECLINED;
    };
    let value = Value::from_bits(value);
    if !can_be_held_weakly(value) {
        return ValueResult::DECLINED;
    }
    preserve_identity_of_value_held_weakly(value);
    weak_set.weak_set_add(vm, value.as_cell());
    ValueResult(weak_set_value)
}

/// `map.size`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_size(_vm: &Vm, map_value: u64) -> LookupResult {
    let Some(map) = map(map_value) else {
        return LookupResult::DECLINED;
    };
    LookupResult(Value::from_f64(map.map_size() as f64).0)
}

/// `set.size`, or the empty value if the `this` value is no Set.
#[jit_abi]
extern "C" fn set_size(_vm: &Vm, set_value: u64) -> LookupResult {
    let Some(set) = this_object::<Set>(set_value) else {
        return LookupResult::DECLINED;
    };
    LookupResult(Value::from_f64(set.set_size() as f64).0)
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
extern "C" fn map_entries(vm: &Vm, map_value: u64) -> ValueResult {
    ValueResult(map_iterator(vm, map_value, PropertyKind::KeyAndValue))
}

/// `map.keys()`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_keys(vm: &Vm, map_value: u64) -> ValueResult {
    ValueResult(map_iterator(vm, map_value, PropertyKind::Key))
}

/// `map.values()`, or the empty value if the `this` value is no Map.
#[jit_abi]
extern "C" fn map_values(vm: &Vm, map_value: u64) -> ValueResult {
    ValueResult(map_iterator(vm, map_value, PropertyKind::Value))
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
extern "C" fn set_values(vm: &Vm, set_value: u64) -> ValueResult {
    ValueResult(set_iterator(vm, set_value, PropertyKind::Value))
}

/// `set.entries()`, or the empty value if the `this` value is no Set.
#[jit_abi]
extern "C" fn set_entries(vm: &Vm, set_value: u64) -> ValueResult {
    ValueResult(set_iterator(vm, set_value, PropertyKind::KeyAndValue))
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
extern "C" fn array_entries(vm: &Vm, object: u64) -> ValueResult {
    ValueResult(array_iterator(vm, object, PropertyKind::KeyAndValue))
}

/// `array.keys()` of an object, or the empty value.
#[jit_abi]
extern "C" fn array_keys(vm: &Vm, object: u64) -> ValueResult {
    ValueResult(array_iterator(vm, object, PropertyKind::Key))
}

/// `array.values()` of an object, or the empty value.
#[jit_abi]
extern "C" fn array_values(vm: &Vm, object: u64) -> ValueResult {
    ValueResult(array_iterator(vm, object, PropertyKind::Value))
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
extern "C" fn typed_array_entries(vm: &Vm, typed_array: u64) -> ValueResult {
    ValueResult(typed_array_iterator(vm, typed_array, PropertyKind::KeyAndValue))
}

/// `typed_array.keys()`, or the empty value.
#[jit_abi]
extern "C" fn typed_array_keys(vm: &Vm, typed_array: u64) -> ValueResult {
    ValueResult(typed_array_iterator(vm, typed_array, PropertyKind::Key))
}

/// `typed_array.values()`, or the empty value.
#[jit_abi]
extern "C" fn typed_array_values(vm: &Vm, typed_array: u64) -> ValueResult {
    ValueResult(typed_array_iterator(vm, typed_array, PropertyKind::Value))
}

/// The iterator result object that the builtin `next` of Map, Set and String iterators makes of a step.
fn iterator_next_result(vm: &Vm, done: bool, value: Value) -> u64 {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    Value::from_object(create_iterator_result_object(vm, realm, value, done)).0
}

/// `map_iterator.next()`, or the empty value if the `this` value is no Map iterator.
#[jit_abi]
extern "C" fn map_iterator_next(vm: &Vm, iterator: u64) -> ValueResult {
    let Some(iterator) = this_object::<MapIterator>(iterator) else {
        return ValueResult::DECLINED;
    };
    let (mut done, mut value) = (false, Value::UNDEFINED);
    iterator.next(vm, &mut done, &mut value).must();
    ValueResult(iterator_next_result(vm, done, value))
}

/// `set_iterator.next()`, or the empty value if the `this` value is no Set iterator.
#[jit_abi]
extern "C" fn set_iterator_next(vm: &Vm, iterator: u64) -> ValueResult {
    let Some(iterator) = this_object::<SetIterator>(iterator) else {
        return ValueResult::DECLINED;
    };
    let (mut done, mut value) = (false, Value::UNDEFINED);
    iterator.next(vm, &mut done, &mut value).must();
    ValueResult(iterator_next_result(vm, done, value))
}

/// `string_iterator.next()`, or the empty value if the `this` value is no String iterator.
#[jit_abi]
extern "C" fn string_iterator_next(vm: &Vm, iterator: u64) -> ValueResult {
    let Some(iterator) = this_object::<StringIterator>(iterator) else {
        return ValueResult::DECLINED;
    };
    let (mut done, mut value) = (false, Value::UNDEFINED);
    iterator.next(vm, &mut done, &mut value).must();
    ValueResult(iterator_next_result(vm, done, value))
}

/// The value of the next step of a Map iterator, whose builtin next method the runtime does not call to take it (see
/// `iterator_step_impl()`), or the empty value if the `this` value is no Map iterator, having done nothing, or if the
/// iterator has no entry left, having made it done, which next() does too: the slow path then takes the step, or
/// finishes the iteration.
#[jit_abi]
extern "C" fn map_iterator_step(vm: &Vm, iterator: u64) -> ValueResult {
    ValueResult(
        this_object::<MapIterator>(iterator)
            .and_then(|iterator| iterator.step(vm))
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// The value of the next step of a Set iterator, like `map_iterator_step()`.
#[jit_abi]
extern "C" fn set_iterator_step(vm: &Vm, iterator: u64) -> ValueResult {
    ValueResult(
        this_object::<SetIterator>(iterator)
            .and_then(|iterator| iterator.step(vm))
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// The value of the next step of a String iterator, like `map_iterator_step()`.
#[jit_abi]
extern "C" fn string_iterator_step(vm: &Vm, iterator: u64) -> ValueResult {
    ValueResult(
        this_object::<StringIterator>(iterator)
            .and_then(|iterator| iterator.step(vm))
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// Whether another thread may change the length of `buffer`, a growable SharedArrayBuffer. The helpers of the getters
/// of its views decline: they are lookups, which compiled code may take out of a loop.
fn is_growable_shared_array_buffer(buffer: &ArrayBuffer) -> bool {
    buffer.is_shared_array_buffer() && !buffer.is_fixed_length()
}

/// `typed_array.byteLength`, or the empty value if the `this` value is no typed array or views a growable
/// SharedArrayBuffer.
#[jit_abi]
extern "C" fn typed_array_byte_length(_vm: &Vm, typed_array_value: u64) -> LookupResult {
    let Some(typed_array) = this_object::<TypedArrayBase>(typed_array_value)
        .filter(|typed_array| !is_growable_shared_array_buffer(&typed_array.viewed_array_buffer()))
    else {
        return LookupResult::DECLINED;
    };
    LookupResult(typed_array_byte_length_value(&typed_array).0)
}

/// `typed_array.byteOffset`, or the empty value if the `this` value is no typed array or views a growable
/// SharedArrayBuffer.
#[jit_abi]
extern "C" fn typed_array_byte_offset(_vm: &Vm, typed_array_value: u64) -> LookupResult {
    let Some(typed_array) = this_object::<TypedArrayBase>(typed_array_value)
        .filter(|typed_array| !is_growable_shared_array_buffer(&typed_array.viewed_array_buffer()))
    else {
        return LookupResult::DECLINED;
    };
    LookupResult(typed_array_byte_offset_value(&typed_array).0)
}

/// `data_view.buffer`, or the empty value if the `this` value is no DataView.
#[jit_abi]
extern "C" fn data_view_buffer(_vm: &Vm, data_view_value: u64) -> LookupResult {
    let Some(data_view) = this_object::<DataView>(data_view_value) else {
        return LookupResult::DECLINED;
    };
    LookupResult(Value::from_object(data_view.viewed_array_buffer()).0)
}

/// `data_view.byteLength`, or the empty value if the `this` value is no DataView or views a growable
/// SharedArrayBuffer.
#[jit_abi]
extern "C" fn data_view_byte_length(_vm: &Vm, data_view_value: u64) -> LookupResult {
    let Some(data_view) = this_object::<DataView>(data_view_value)
        .filter(|data_view| !is_growable_shared_array_buffer(&data_view.viewed_array_buffer()))
    else {
        return LookupResult::DECLINED;
    };
    LookupResult(data_view_byte_length_value(data_view).0)
}

/// `data_view.byteOffset`, or the empty value if the `this` value is no DataView or views a growable
/// SharedArrayBuffer.
#[jit_abi]
extern "C" fn data_view_byte_offset(_vm: &Vm, data_view_value: u64) -> LookupResult {
    let Some(data_view) = this_object::<DataView>(data_view_value)
        .filter(|data_view| !is_growable_shared_array_buffer(&data_view.viewed_array_buffer()))
    else {
        return LookupResult::DECLINED;
    };
    LookupResult(data_view_byte_offset_value(data_view).0)
}

/// `array_buffer.byteLength`, or the empty value if the `this` value is no ArrayBuffer or a shared one.
#[jit_abi]
extern "C" fn array_buffer_byte_length(_vm: &Vm, array_buffer_value: u64) -> LookupResult {
    LookupResult(
        this_object::<ArrayBuffer>(array_buffer_value)
            .and_then(|array_buffer| array_buffer_byte_length_value(&array_buffer))
            .unwrap_or(Value::EMPTY)
            .0,
    )
}

/// `new T(length)` of the typed array constructor T (the `this` value) as its construct() makes it, in the realm of T,
/// or the empty value if the `this` value is no typed array constructor, the length is negative or too long (checked
/// before the construct makes its error), or the buffer cannot be allocated.
#[jit_abi]
extern "C" fn new_typed_array(vm: &Vm, constructor_value: u64, length: i32) -> ValueResult {
    let Some(constructor) = this_object::<FunctionObject>(constructor_value) else {
        return ValueResult::DECLINED;
    };
    let (Some(kind), Some(realm), Ok(length)) = (
        typed_array_constructor_kind(&constructor),
        constructor.realm(),
        usize::try_from(length),
    ) else {
        return ValueResult::DECLINED;
    };
    if !typed_array_length_fits(length, kind.element_type().size()) {
        return ValueResult::DECLINED;
    }
    ValueResult(
        construct_typed_array_of_length(vm, realm, kind, length, constructor)
            .map_or(Value::EMPTY, Value::from_object)
            .0,
    )
}

/// `shared_array_buffer.byteLength`, or the empty value if the `this` value is no SharedArrayBuffer or a growable one,
/// whose length another thread may change.
#[jit_abi]
extern "C" fn shared_array_buffer_byte_length(_vm: &Vm, array_buffer_value: u64) -> LookupResult {
    LookupResult(
        this_object::<ArrayBuffer>(array_buffer_value)
            .filter(|array_buffer| array_buffer.is_shared_array_buffer() && array_buffer.is_fixed_length())
            .map_or(Value::EMPTY, |array_buffer| {
                shared_array_buffer_byte_length_value(&array_buffer)
            })
            .0,
    )
}

/// `typed_array.buffer`, or the empty value if the `this` value is no typed array.
#[jit_abi]
extern "C" fn typed_array_buffer(_vm: &Vm, typed_array_value: u64) -> LookupResult {
    LookupResult(
        this_object::<TypedArrayBase>(typed_array_value)
            .map_or(Value::EMPTY, |typed_array| {
                Value::from_object(typed_array.viewed_array_buffer())
            })
            .0,
    )
}

/// `value[Symbol.toStringTag]` of the getter of %TypedArray%.prototype.
#[jit_abi]
extern "C" fn typed_array_to_string_tag(vm: &Vm, value: u64) -> ValueResult {
    ValueResult(typed_array_to_string_tag_value(vm, Value::from_bits(value)).0)
}

/// `ArrayBuffer.isView(argument)`, for the empty value if the call passes no argument.
#[jit_abi]
extern "C" fn array_buffer_is_view(_vm: &Vm, _receiver: u64, argument: u64) -> BoolResult {
    BoolResult(u64::from(is_view(Value::from_bits(argument))))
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
extern "C" fn promise_then(vm: &Vm, promise: u64, on_fulfilled: u64, on_rejected: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let result = as_promise(Value::from_bits(promise)).and_then(|promise| {
        let on_fulfilled = argument_or_undefined(on_fulfilled);
        let on_rejected = argument_or_undefined(on_rejected);
        try_then(vm, realm, promise, on_fulfilled, on_rejected, FastPathCaller::JitHelper)
    });
    ValueResult(running_no_code(vm, result))
}

/// `promise.catch(on_rejected)`, or the empty value where the steps of the builtin would take another path (see
/// `try_catch()`).
#[jit_abi]
extern "C" fn promise_catch(vm: &Vm, promise: u64, on_rejected: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let result = as_promise(Value::from_bits(promise)).and_then(|promise| {
        let on_rejected = argument_or_undefined(on_rejected);
        try_catch(vm, realm, promise, on_rejected, FastPathCaller::JitHelper)
    });
    ValueResult(running_no_code(vm, result))
}

/// `promise.finally(on_finally)`, or the empty value where the steps of the builtin would take another path (see
/// `try_finally()`).
#[jit_abi]
extern "C" fn promise_finally(vm: &Vm, promise: u64, on_finally: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let result = as_promise(Value::from_bits(promise)).and_then(|promise| {
        let on_finally = argument_or_undefined(on_finally);
        try_finally(vm, realm, promise, on_finally, FastPathCaller::JitHelper)
    });
    ValueResult(running_no_code(vm, result))
}

/// `constructor.resolve(value)` of Promise.resolve, or the empty value where the steps of the builtin may run code (see
/// `try_promise_resolve()`).
#[jit_abi]
extern "C" fn promise_resolve(vm: &Vm, constructor: u64, value: u64) -> ValueResult {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let result = try_promise_resolve(
        vm,
        realm,
        Value::from_bits(constructor),
        argument_or_undefined(value),
        FastPathCaller::JitHelper,
    );
    ValueResult(running_no_code(vm, result.map(Value::from_object)))
}

/// `typed_array.set(source, target_offset)` for an int32 target offset, or the empty value if the `this` value is no
/// typed array, the offset is negative, or the steps would run code, clone a buffer or throw.
#[jit_abi]
extern "C" fn typed_array_set(vm: &Vm, typed_array_value: u64, source: u64, target_offset: i32) -> ValueResult {
    let (Some(typed_array), Ok(target_offset)) = (
        this_object::<TypedArrayBase>(typed_array_value),
        usize::try_from(target_offset),
    ) else {
        return ValueResult(declined(vm));
    };
    if !set_typed_array_without_running_code(vm, &typed_array, target_offset, Value::from_bits(source)) {
        return ValueResult(declined(vm));
    }
    ValueResult(Value::UNDEFINED.0)
}

/// `typed_array.fill(value, start, end)` for an int32 start and an int32 or undefined end (the empty value if the call
/// passes none), or the empty value if the `this` value is no typed array or is out of bounds, or the value is not of
/// the type of its elements or the end of another type, which take steps that may run code.
#[jit_abi]
extern "C" fn typed_array_fill(vm: &Vm, typed_array_value: u64, value: u64, start: i32, end: u64) -> ValueResult {
    let Some(typed_array) = this_object::<TypedArrayBase>(typed_array_value) else {
        return ValueResult(declined(vm));
    };
    let (value, end) = (Value::from_bits(value), Value::from_bits(end));
    // NB: ToBigInt of a BigInt, ToNumber of a Number and ToIntegerOrInfinity of an int32 are the values themselves.
    let converts_to_itself = if typed_array.content_type() == ContentType::BigInt {
        value.is_bigint()
    } else {
        value.is_number()
    };
    if !converts_to_itself || !(end.is_empty() || end.is_undefined() || end.is_int32()) {
        return ValueResult(declined(vm));
    }
    let Some(typed_array_record) = typed_array_record_if_valid(&typed_array, Order::SeqCst) else {
        return ValueResult(declined(vm));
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
        return ValueResult(declined(vm));
    }
    ValueResult(typed_array_value)
}

/// `typed_array.subarray(begin, end)` for an int32 begin and an int32 or undefined end (the empty value if the call
/// passes none), or the empty value if the `this` value is no typed array or is out of bounds, the end is of another
/// type, or the steps would run code to find the constructor of the new view (see `subarray_without_running_code()`).
#[jit_abi]
extern "C" fn typed_array_subarray(vm: &Vm, typed_array_value: u64, begin: i32, end: u64) -> ValueResult {
    let Some(typed_array) = this_object::<TypedArrayBase>(typed_array_value) else {
        return ValueResult(declined(vm));
    };
    let end = Value::from_bits(end);
    let end = if end.is_empty() || end.is_undefined() {
        None
    } else if end.is_int32() {
        Some(end.as_i32())
    } else {
        return ValueResult(declined(vm));
    };
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    ValueResult(running_no_code(
        vm,
        subarray_without_running_code(vm, realm, typed_array, begin, end).map(Value::from_object),
    ))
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
extern "C" fn new_array_buffer(vm: &Vm, constructor_value: u64, length: i32) -> ValueResult {
    ValueResult(new_array_buffer_of_length(vm, constructor_value, length, Shared::No))
}

/// `new SharedArrayBuffer(length)` (see `new_array_buffer_of_length()`).
#[jit_abi]
extern "C" fn new_shared_array_buffer(vm: &Vm, constructor_value: u64, length: i32) -> ValueResult {
    ValueResult(new_array_buffer_of_length(vm, constructor_value, length, Shared::Yes))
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
extern "C" fn data_view_get_float16(vm: &Vm, data_view_value: u64, index: i32, little_endian: i32) -> ValueResult {
    ValueResult(data_view_get(
        vm,
        data_view_value,
        index,
        little_endian,
        ElementType::Float16,
    ))
}

/// `data_view.getBigInt64(index, little_endian)` (see `data_view_get()`).
#[jit_abi]
extern "C" fn data_view_get_big_int64(vm: &Vm, data_view_value: u64, index: i32, little_endian: i32) -> ValueResult {
    ValueResult(data_view_get(
        vm,
        data_view_value,
        index,
        little_endian,
        ElementType::BigInt64,
    ))
}

/// `data_view.getBigUint64(index, little_endian)` (see `data_view_get()`).
#[jit_abi]
extern "C" fn data_view_get_big_uint64(vm: &Vm, data_view_value: u64, index: i32, little_endian: i32) -> ValueResult {
    ValueResult(data_view_get(
        vm,
        data_view_value,
        index,
        little_endian,
        ElementType::BigUint64,
    ))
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
extern "C" fn data_view_set_float16(
    vm: &Vm,
    data_view_value: u64,
    index: i32,
    value: u64,
    little_endian: i32,
) -> ValueResult {
    ValueResult(data_view_set(
        vm,
        data_view_value,
        index,
        value,
        little_endian,
        ElementType::Float16,
    ))
}

/// `data_view.setBigInt64(index, value, little_endian)` (see `data_view_set()`).
#[jit_abi]
extern "C" fn data_view_set_big_int64(
    vm: &Vm,
    data_view_value: u64,
    index: i32,
    value: u64,
    little_endian: i32,
) -> ValueResult {
    ValueResult(data_view_set(
        vm,
        data_view_value,
        index,
        value,
        little_endian,
        ElementType::BigInt64,
    ))
}

/// `data_view.setBigUint64(index, value, little_endian)` (see `data_view_set()`).
#[jit_abi]
extern "C" fn data_view_set_big_uint64(
    vm: &Vm,
    data_view_value: u64,
    index: i32,
    value: u64,
    little_endian: i32,
) -> ValueResult {
    ValueResult(data_view_set(
        vm,
        data_view_value,
        index,
        value,
        little_endian,
        ElementType::BigUint64,
    ))
}
