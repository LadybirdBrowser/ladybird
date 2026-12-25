/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Conversions between JS values and the Rust types of IDL values,
//! https://webidl.spec.whatwg.org/#es-type-mapping

use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::ops::Range;
use core::ptr::NonNull;
use std::borrow::Cow;
use std::collections::HashMap;

use ak::{Utf16FlyString, Utf16String, Utf16StringUnits, convert_valid_utf16_to_utf8, utf8_length_from_valid_utf16};
use libjs_rust::api::{
    Array, ArrayBuffer, ArrayBufferOrder, ArrayBufferShared, DataView, ErrorKind, ErrorType, FunctionObject, Gc,
    GcRefCell, IntegrityLevel, MarkedVec, Must, Object, PrimitiveString, Promise, PromiseCapability, PropertyKey,
    Realm, ThrowCompletionOr, Trace, TypedArrayBase, TypedArrayKind, Value, Vm, create_typed_array_on_buffer,
    get_iterator_from_method_impl, get_view_byte_length, host_class_of, host_data_of, is_host_instance_of,
    is_typed_array_out_of_bounds, is_view_out_of_bounds, iterated_array_like_element, iterator_step_value,
    make_data_view_with_buffer_witness_record, make_typed_array_with_buffer_witness_record,
    packed_array_iteration_is_unobservable, to_well_formed, typed_array_byte_length, wrappable_of,
};

use crate::ak_format::ak_formatted;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_event_target::web_bindings_window_of_window_proxy;
use crate::bindings::interface::{Interface, Ref, create_dictionary_object, wrap};
use crate::bindings::intrinsics::cpp_wrapper_class;
use crate::bindings::promise::WebIdlPromise;
use crate::bindings::realm_data::{WrapperWorld, wrapper_world_of};
use crate::bindings::services::web_bindings_window_proxy_in_world;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredPromise;
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::bindings::{CallContext, WebIdlResult};
use crate::html::window_proxy::{WINDOW_PROXY_CLASS, ensure_window_proxy_object, window_proxy_object_if_created};

/// A USVString, a string without lone surrogates. Its UTF-16 code units are always well-formed.
#[repr(transparent)]
#[derive(Clone, Eq, Hash, PartialEq, Trace)]
pub(crate) struct UsvString(Utf16String);

impl UsvString {
    pub(crate) fn from_ascii(string: &[u8]) -> Self {
        Self(Utf16String::from_ascii(string))
    }

    /// The string, which is ASCII, such as the serialization of a URL.
    pub(crate) fn from_ascii_string(string: Utf16String) -> Self {
        debug_assert!(matches!(string.as_units(), Utf16StringUnits::Ascii(_)));
        Self(string)
    }

    pub(crate) fn units(&self) -> Utf16StringUnits<'_> {
        self.0.as_units()
    }

    pub(crate) fn length_in_code_units(&self) -> usize {
        self.0.length_in_code_units()
    }

    pub(crate) fn utf8_length(&self) -> usize {
        match self.units() {
            Utf16StringUnits::Ascii(bytes) => bytes.len(),
            Utf16StringUnits::Latin1(bytes) => bytes.len() + bytes.iter().filter(|&&byte| byte >= 0x80).count(),
            Utf16StringUnits::Utf16(code_units) => utf8_length_from_valid_utf16(code_units),
        }
    }

    /// Writes the string's UTF-8 encoding to the start of `output`, which need not be initialized, and returns the
    /// number of bytes written.
    ///
    /// # Safety
    ///
    /// `output` must have room for the encoding: utf8_length() bytes, or three bytes per code unit. The encoding is
    /// written without checking that, as measuring it first would cost a pass over the string.
    pub(crate) unsafe fn encode_utf8(&self, output: &mut [MaybeUninit<u8>]) -> usize {
        match self.units() {
            Utf16StringUnits::Ascii(bytes) => {
                output[..bytes.len()].write_copy_of_slice(bytes);
                bytes.len()
            }
            Utf16StringUnits::Latin1(bytes) => {
                let mut length = 0;
                for &byte in bytes {
                    let mut buffer = [0; 2];
                    let encoded = char::from(byte).encode_utf8(&mut buffer).as_bytes();
                    output[length..length + encoded.len()].write_copy_of_slice(encoded);
                    length += encoded.len();
                }
                length
            }
            Utf16StringUnits::Utf16(code_units) => {
                debug_assert!(output.len() >= utf8_length_from_valid_utf16(code_units));
                // SAFETY: A USVString is well-formed, and the caller gives the output room for its encoding.
                unsafe { convert_valid_utf16_to_utf8(code_units, output) }
            }
        }
    }

    /// The string without its first code unit, if that is the ASCII character.
    pub(crate) fn strip_ascii_prefix(&self, prefix: u8) -> Option<Self> {
        match self.units() {
            Utf16StringUnits::Ascii(bytes) => bytes.strip_prefix(&[prefix]).map(Self::from_ascii),
            Utf16StringUnits::Latin1(bytes) => bytes.strip_prefix(&[prefix]).map(|rest| {
                Self(Utf16String::from_utf16(
                    &rest.iter().map(|&byte| u16::from(byte)).collect::<Vec<_>>(),
                ))
            }),
            Utf16StringUnits::Utf16(code_units) => code_units
                .strip_prefix(&[u16::from(prefix)])
                .map(|rest| Self(Utf16String::from_utf16(rest))),
        }
    }

    pub(crate) fn into_utf16_string(self) -> Utf16String {
        self.0
    }

    pub(crate) fn as_utf16_string(&self) -> &Utf16String {
        &self.0
    }

    /// https://infra.spec.whatwg.org/#javascript-string-convert
    pub(crate) fn from_utf16_string(string: &Utf16String) -> Self {
        Self(to_well_formed(string))
    }

    pub(crate) fn to_utf16(&self) -> std::borrow::Cow<'_, [u16]> {
        self.0.to_utf16()
    }

    pub(crate) fn from_utf8(string: &str) -> Self {
        Self(Utf16String::from_utf8(string))
    }

    pub(crate) fn to_utf8(&self) -> String {
        match self.units() {
            Utf16StringUnits::Ascii(bytes) => String::from_utf8(bytes.to_vec()),
            Utf16StringUnits::Latin1(bytes) => Ok(bytes.iter().map(|&byte| char::from(byte)).collect()),
            Utf16StringUnits::Utf16(code_units) => String::from_utf16(code_units).map_err(|_| unreachable!()),
        }
        .expect("a USVString is well-formed")
    }

    /// The string of the code units, with U+FFFD in place of every surrogate that is not part of a pair.
    pub(crate) fn from_utf16_replacing_lone_surrogates(code_units: &[u16]) -> Self {
        Self(to_well_formed(&Utf16String::from_utf16(code_units)))
    }
}

impl From<UsvString> for Utf16String {
    fn from(string: UsvString) -> Self {
        string.0
    }
}

/// https://webidl.spec.whatwg.org/#idl-ByteString
#[derive(Clone, Eq, Hash, PartialEq, Trace)]
pub(crate) struct ByteString {
    string: Utf16String,
}

impl ByteString {
    pub(crate) fn from_bytes(bytes: impl AsRef<[u8]>) -> Self {
        Self {
            string: Utf16String::from_latin1(bytes.as_ref()),
        }
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        match self.string.as_units() {
            Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => bytes,
            Utf16StringUnits::Utf16(_) => unreachable!("a ByteString has one byte per code unit"),
        }
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.as_bytes().to_vec()
    }
}

/// A JS value converted to a DOMString, https://webidl.spec.whatwg.org/#es-DOMString
pub(crate) fn to_dom_string(vm: &Vm, value: Value) -> ThrowCompletionOr<Utf16String> {
    value.to_utf16_string(vm)
}

/// A JS value converted to a DOMString with [LegacyNullToEmptyString], https://webidl.spec.whatwg.org/#es-DOMString
pub(crate) fn to_dom_string_treating_null_as_empty(vm: &Vm, value: Value) -> ThrowCompletionOr<Utf16String> {
    // 1. If V is null and the conversion is to an IDL type associated with the [LegacyNullToEmptyString] extended
    //    attribute, then return the DOMString value that represents the empty string.
    if value.is_null() {
        return Ok(Utf16String::default());
    }
    to_dom_string(vm, value)
}

/// A JS value converted to a USVString, https://webidl.spec.whatwg.org/#es-USVString
pub(crate) fn to_usv_string(vm: &Vm, value: Value) -> ThrowCompletionOr<UsvString> {
    // 1. Let string be the result of converting V to a DOMString.
    let string = to_dom_string(vm, value)?;

    // 2. Return an IDL USVString value that is the result of converting string to a sequence of scalar values.
    Ok(UsvString(to_well_formed(&string)))
}

// https://webidl.spec.whatwg.org/#js-to-ByteString
pub(crate) fn to_byte_string(vm: &Vm, value: Value) -> ThrowCompletionOr<ByteString> {
    // 1. Let x be ? ToString(V).
    let x = value.to_utf16_string(vm)?;

    // 2. If the value of any element of x is greater than 255, then throw a TypeError.
    let units = x.as_units();
    if let Utf16StringUnits::Utf16(code_units) = units
        && let Some((index, code_unit)) = code_units.iter().enumerate().find(|(_, code_unit)| **code_unit > 0xFF)
    {
        let message = format!(
            "Invalid byte 0x{code_unit:X} at index {index}, must be an integer no less than 0 and no greater than 0xFF"
        );
        return vm.throw_completion_with_utf16_message(ErrorKind::TypeError, Utf16String::from_utf8(&message));
    }

    // 3. Return an IDL ByteString value whose length is the length of x, and where the value of each element is the
    //    value of the corresponding element of x.
    let string = match units {
        Utf16StringUnits::Ascii(_) | Utf16StringUnits::Latin1(_) => x,
        Utf16StringUnits::Utf16(code_units) => Utf16String::from_utf16(code_units),
    };
    Ok(ByteString { string })
}

pub(crate) trait Enumeration: Sized {
    fn from_string(s: &Utf16String) -> Option<Self>;
}

pub(crate) fn enumeration_index(string: &Utf16String, enumeration_values: &[&str]) -> Option<usize> {
    enumeration_values
        .iter()
        .position(|enumeration_value| match string.as_units() {
            Utf16StringUnits::Ascii(units) => units == enumeration_value.as_bytes(),
            // NB: Every enumeration value is ASCII.
            Utf16StringUnits::Latin1(_) => false,
            Utf16StringUnits::Utf16(units) => units.iter().copied().eq(enumeration_value.bytes().map(u16::from)),
        })
}

/// A value of an enumeration, with AK's one-word representation of it when it is a short string, which is computed when
/// the program is compiled.
#[derive(Clone, Copy)]
pub(crate) struct EnumerationValue {
    value: &'static str,
    short_string_raw: Option<usize>,
}

impl EnumerationValue {
    pub(crate) const fn new(value: &'static str) -> Self {
        Self {
            value,
            short_string_raw: ak::utf16_short_string_raw(value),
        }
    }
}

/// A value of an enumeration converted to a JS value, https://webidl.spec.whatwg.org/#js-enumeration
#[inline]
pub(crate) fn enumeration_value_to_js(cx: &BrandedCallContext<'_>, enumeration_value: EnumerationValue) -> Value {
    if let Some(raw) = enumeration_value.short_string_raw {
        // NB: A short string is its own fly string, so the VM finds the string it made for it before without building
        //     the string again.
        // SAFETY: A short string owns no allocation or reference count.
        let string = unsafe { Utf16FlyString::from_raw_owned(raw) };
        return Value::from_string(PrimitiveString::create_from_fly_string(cx.vm(), &string));
    }
    Value::from_string(PrimitiveString::create_from_ascii(
        cx.vm(),
        enumeration_value.value.as_bytes(),
    ))
}

/// An object converted from a JS value, https://webidl.spec.whatwg.org/#js-object
pub(crate) fn to_object(vm: &Vm, value: Value) -> ThrowCompletionOr<Gc<Object>> {
    // 1. If V is not an Object, then throw a TypeError.
    if !value.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
    }

    // 2. Return the IDL object value that is a reference to the same object as V.
    Ok(value.as_object())
}

/// A JS value converted to a boolean, https://webidl.spec.whatwg.org/#js-boolean
#[expect(
    clippy::unnecessary_wraps,
    reason = "the generated bindings convert every type with an expression that can throw"
)]
pub(crate) fn to_boolean(value: Value) -> ThrowCompletionOr<bool> {
    // 1. Let x be the result of computing ToBoolean(V).
    // 2. Return the IDL boolean value that is the one that represents the same truth value as the JavaScript Boolean
    //    value x.
    Ok(value.to_boolean())
}

/// A JS value converted to a long, https://webidl.spec.whatwg.org/#js-long
pub(crate) fn to_long(vm: &Vm, value: Value) -> ThrowCompletionOr<i32> {
    // 1. Let x be ? ConvertToInt(V, 32, "signed").
    // 2. Return the IDL long value that represents the same numeric value as x.
    value.to_i32(vm)
}

/// A JS value converted to an octet, https://webidl.spec.whatwg.org/#js-octet
pub(crate) fn to_octet(vm: &Vm, value: Value) -> ThrowCompletionOr<u8> {
    // 1. Let x be ? ConvertToInt(V, 8, "unsigned").
    // 2. Return the IDL octet value that represents the same numeric value as x.
    value.to_u8(vm)
}

/// https://webidl.spec.whatwg.org/#js-short
pub(crate) fn to_short(vm: &Vm, value: Value) -> ThrowCompletionOr<i16> {
    // 1. Let x be ? ConvertToInt(V, 16, "signed").
    // 2. Return the IDL short value that represents the same numeric value as x.
    value.to_i16(vm)
}

/// A JS value converted to an unsigned short, https://webidl.spec.whatwg.org/#js-unsigned-short
pub(crate) fn to_unsigned_short(vm: &Vm, value: Value) -> ThrowCompletionOr<u16> {
    // 1. Let x be ? ConvertToInt(V, 16, "unsigned").
    // 2. Return the IDL unsigned short value that represents the same numeric value as x.
    value.to_u16(vm)
}

/// A JS value converted to an unsigned long, https://webidl.spec.whatwg.org/#js-unsigned-long
pub(crate) fn to_unsigned_long(vm: &Vm, value: Value) -> ThrowCompletionOr<u32> {
    // 1. Let x be ? ConvertToInt(V, 32, "unsigned").
    // 2. Return the IDL unsigned long value that represents the same numeric value as x.
    value.to_u32(vm)
}

/// A JS value converted to an integer of the IDL type with [EnforceRange], whose bounds those are: steps 4 to 6 of
/// https://webidl.spec.whatwg.org/#abstract-opdef-converttoint.
fn to_integer_enforcing_range(vm: &Vm, value: Value, lower_bound: f64, upper_bound: f64) -> ThrowCompletionOr<f64> {
    // 4. Let x be ? ToNumber(V).
    // 5. If x is −0, then set x to +0.
    let x = value.to_double(vm)? + 0.0;

    // 6. If the conversion is to an IDL type associated with the [EnforceRange] extended attribute, then:
    //     1. If x is NaN, +∞, or −∞, then throw a TypeError.
    if !x.is_finite() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NumberIsNaNOrInfinity, &[]);
    }

    //     2. Set x to IntegerPart(x).
    let x = x.trunc() + 0.0;

    //     3. If x < lowerBound or x > upperBound, then throw a TypeError.
    if x < lower_bound || x > upper_bound {
        let message = format!(
            "Number '{}' is outside of allowed range of {} to {}",
            ak_formatted(x),
            ak_formatted(lower_bound),
            ak_formatted(upper_bound)
        );
        return vm.throw_completion_with_utf16_message(ErrorKind::TypeError, Utf16String::from_utf8(&message));
    }

    //     4. Return x.
    Ok(x)
}

/// The largest integer that a JS number represents unambiguously, the upper bound of a 64-bit integer type with
/// [EnforceRange] or [Clamp].
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// A JS value converted to an octet with [EnforceRange], https://webidl.spec.whatwg.org/#js-octet
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is an integer within the bounds of the type"
)]
pub(crate) fn to_octet_enforcing_range(vm: &Vm, value: Value) -> ThrowCompletionOr<u8> {
    Ok(to_integer_enforcing_range(vm, value, 0.0, f64::from(u8::MAX))? as u8)
}

/// A JS value converted to an unsigned short with [EnforceRange], https://webidl.spec.whatwg.org/#js-unsigned-short
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is an integer within the bounds of the type"
)]
pub(crate) fn to_unsigned_short_enforcing_range(vm: &Vm, value: Value) -> ThrowCompletionOr<u16> {
    Ok(to_integer_enforcing_range(vm, value, 0.0, f64::from(u16::MAX))? as u16)
}

/// A JS value converted to a long with [EnforceRange], https://webidl.spec.whatwg.org/#js-long
#[allow(
    clippy::cast_possible_truncation,
    reason = "the value is an integer within the bounds of the type"
)]
pub(crate) fn to_long_enforcing_range(vm: &Vm, value: Value) -> ThrowCompletionOr<i32> {
    Ok(to_integer_enforcing_range(vm, value, f64::from(i32::MIN), f64::from(i32::MAX))? as i32)
}

/// A JS value converted to an unsigned long with [EnforceRange], https://webidl.spec.whatwg.org/#js-unsigned-long
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is an integer within the bounds of the type"
)]
pub(crate) fn to_unsigned_long_enforcing_range(vm: &Vm, value: Value) -> ThrowCompletionOr<u32> {
    Ok(to_integer_enforcing_range(vm, value, 0.0, f64::from(u32::MAX))? as u32)
}

/// A JS value converted to a long long with [EnforceRange], https://webidl.spec.whatwg.org/#js-long-long
#[allow(
    clippy::cast_possible_truncation,
    reason = "the value is an integer within the bounds of the type"
)]
pub(crate) fn to_long_long_enforcing_range(vm: &Vm, value: Value) -> ThrowCompletionOr<i64> {
    Ok(to_integer_enforcing_range(vm, value, -MAX_SAFE_INTEGER, MAX_SAFE_INTEGER)? as i64)
}

/// A JS value converted to an unsigned long long with [EnforceRange],
/// https://webidl.spec.whatwg.org/#js-unsigned-long-long
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is an integer within the bounds of the type"
)]
pub(crate) fn to_unsigned_long_long_enforcing_range(vm: &Vm, value: Value) -> ThrowCompletionOr<u64> {
    Ok(to_integer_enforcing_range(vm, value, 0.0, MAX_SAFE_INTEGER)? as u64)
}

/// A JS value converted to an integer of the IDL type with [Clamp], whose bounds those are: steps 4, 5, 7 and 8 of
/// https://webidl.spec.whatwg.org/#abstract-opdef-converttoint
fn to_integer_clamping(vm: &Vm, value: Value, lower_bound: f64, upper_bound: f64) -> ThrowCompletionOr<f64> {
    // 4. Let x be ? ToNumber(V).
    // 5. If x is −0, then set x to +0.
    let x = value.to_double(vm)? + 0.0;

    // 7. If x is not NaN and the conversion is to an IDL type associated with the [Clamp] extended attribute, then:
    if !x.is_nan() {
        //     1. Set x to min(max(x, lowerBound), upperBound).
        //     2. Round x to the nearest integer, choosing the even integer if it lies halfway between two, and
        //        choosing +0 rather than −0.
        //     3. Return x.
        return Ok(x.clamp(lower_bound, upper_bound).round_ties_even() + 0.0);
    }

    // 8. If x is NaN, +0, +∞, or −∞, then return +0.
    Ok(0.0)
}

/// A JS value converted to a long long with [Clamp], https://webidl.spec.whatwg.org/#js-long-long
#[allow(
    clippy::cast_possible_truncation,
    reason = "the value is an integer within the bounds of the type"
)]
pub(crate) fn to_long_long_clamping(vm: &Vm, value: Value) -> ThrowCompletionOr<i64> {
    Ok(to_integer_clamping(vm, value, -MAX_SAFE_INTEGER, MAX_SAFE_INTEGER)? as i64)
}

/// A JS value converted to an unsigned short with [Clamp], https://webidl.spec.whatwg.org/#js-unsigned-short
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is an integer within the bounds of the type"
)]
pub(crate) fn to_unsigned_short_clamping(vm: &Vm, value: Value) -> ThrowCompletionOr<u16> {
    Ok(to_integer_clamping(vm, value, 0.0, f64::from(u16::MAX))? as u16)
}

/// A JS value converted to an unsigned long with [Clamp], https://webidl.spec.whatwg.org/#js-unsigned-long
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is an integer within the bounds of the type"
)]
pub(crate) fn to_unsigned_long_clamping(vm: &Vm, value: Value) -> ThrowCompletionOr<u32> {
    Ok(to_integer_clamping(vm, value, 0.0, f64::from(u32::MAX))? as u32)
}

/// The integer that https://webidl.spec.whatwg.org/#abstract-opdef-converttoint has after step 10 for a bit length of
/// 64.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the remainder is an integer whose magnitude is below 2^64"
)]
fn to_integer_modulo_two_to_the_64(vm: &Vm, value: Value) -> ThrowCompletionOr<u64> {
    const TWO_TO_THE_64: f64 = 18_446_744_073_709_551_616.0;

    // 4. Let x be ? ToNumber(V).
    // 5. If x is −0, then set x to +0.
    let x = value.to_double(vm)?;

    // 8. If x is NaN, +0, +∞, or −∞, then return +0.
    if x.is_nan() || x == 0.0 || x.is_infinite() {
        return Ok(0);
    }

    // 9. Set x to IntegerPart(x).
    let x = x.trunc();

    // 10. Set x to x modulo 2^bitLength.
    // NB: The remainder of % is exact, an integer of the sign of x whose magnitude is below 2^64, which a u64 holds. But
    //     an f64 holds few integers near 2^64, so adding 2^64 to a negative remainder in one would round (and -1 would
    //     become 2^64). So the wrap around to a non-negative x is done in a u64 instead.
    let remainder = x % TWO_TO_THE_64;
    Ok(if remainder < 0.0 {
        0u64.wrapping_sub((-remainder) as u64)
    } else {
        remainder as u64
    })
}

/// A JS value converted to a long long, https://webidl.spec.whatwg.org/#js-long-long
pub(crate) fn to_long_long(vm: &Vm, value: Value) -> ThrowCompletionOr<i64> {
    // 1. Let x be ? ConvertToInt(V, 64, "signed").
    let x = to_integer_modulo_two_to_the_64(vm, value)?;

    // 11. If signedness is "signed" and x ≥ 2^(bitLength − 1), then return x − 2^(bitLength).
    // 2. Return the IDL long long value that represents the same numeric value as x.
    // NB: Reinterpreting the bits of x as an i64 does just that.
    #[allow(clippy::cast_possible_wrap, reason = "the wrap is step 11")]
    Ok(x as i64)
}

/// A JS value converted to an unsigned long long, https://webidl.spec.whatwg.org/#js-unsigned-long-long
pub(crate) fn to_unsigned_long_long(vm: &Vm, value: Value) -> ThrowCompletionOr<u64> {
    // 1. Let x be ? ConvertToInt(V, 64, "unsigned").
    // 2. Return the IDL unsigned long long value that represents the same numeric value as x.
    to_integer_modulo_two_to_the_64(vm, value)
}

/// A JS value converted to a float, https://webidl.spec.whatwg.org/#js-float
///
/// The identifier is the name of the parameter or member that the value is of, which the error names.
pub(crate) fn to_float(vm: &Vm, value: Value, identifier: &str) -> ThrowCompletionOr<f32> {
    // 1. Let x be ? ToNumber(V).
    let x = value.to_double(vm)?;

    // 2. If x is NaN, +∞, or −∞, then throw a TypeError.
    // 3. Let S be the set of finite IEEE 754 single-precision floating point values except −0, but with two special
    //    values added: 2^128 and −2^128.
    // 4. Let y be the number in S that is closest to x, selecting the number with an even significand if there are two
    //    equally close values. (The two special values 2^128 and −2^128 are considered to have even significands for
    //    this purpose.)
    // 5. If y is 2^128 or −2^128, then throw a TypeError.
    // 6. If y is +0 and x is negative, return −0.
    // 7. Return y.
    // NB: Rounding x to the nearest float gives an infinity where step 4 gives one of the two special values.
    #[allow(clippy::cast_possible_truncation, reason = "the spec rounds to the closest float")]
    let y = x as f32;
    if !y.is_finite() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::InvalidRestrictedFloatingPointParameter,
            &[&identifier],
        );
    }
    Ok(y)
}

/// A JS value converted to an unrestricted float, https://webidl.spec.whatwg.org/#js-unrestricted-float
pub(crate) fn to_unrestricted_float(vm: &Vm, value: Value) -> ThrowCompletionOr<f32> {
    // 1. Let x be ? ToNumber(V).
    let x = value.to_double(vm)?;

    // 2. If x is NaN, then return the IDL unrestricted float value that represents the IEEE 754 NaN value with the
    //    bit pattern 0x7fc00000.
    // 3. Let S be the set of finite IEEE 754 single-precision floating point values except −0, but with two special
    //    values added: 2^128 and −2^128.
    // 4. Let y be the number in S that is closest to x, selecting the number with an even significand if there are two
    //    equally close values. (The two special values 2^128 and −2^128 are considered to have even significands for
    //    this purpose.)
    // 5. If y is 2^128, return +∞.
    // 6. If y is −2^128, return −∞.
    // 7. If y is +0 and x is negative, return −0.
    // 8. Return y.
    // NB: Rounding x to the nearest float gives an infinity where step 4 gives one of the two special values.
    #[allow(clippy::cast_possible_truncation, reason = "the spec rounds to the closest float")]
    Ok(x as f32)
}

/// A JS value converted to a double, https://webidl.spec.whatwg.org/#js-double
///
/// The identifier is the name of the parameter or member that the value is of, which the error names.
pub(crate) fn to_double(vm: &Vm, value: Value, identifier: &str) -> ThrowCompletionOr<f64> {
    // 1. Let x be ? ToNumber(V).
    let x = value.to_double(vm)?;

    // 2. If x is NaN, +∞, or −∞, then throw a TypeError.
    if !x.is_finite() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::InvalidRestrictedFloatingPointParameter,
            &[&identifier],
        );
    }

    // 3. Return the IDL double value that represents the same numeric value as x.
    Ok(x)
}

/// A JS value converted to an unrestricted double, https://webidl.spec.whatwg.org/#js-unrestricted-double
pub(crate) fn to_unrestricted_double(vm: &Vm, value: Value) -> ThrowCompletionOr<f64> {
    // 1. Let x be ? ToNumber(V).
    // 2. If x is NaN, then return the IDL unrestricted double value that represents the IEEE 754 NaN value with the
    //    bit pattern 0x7ff8000000000000.
    // 3. Return the IDL unrestricted double value that represents the same numeric value as x.
    value.to_double(vm)
}

/// What the extended attributes of a buffer source type allow, https://webidl.spec.whatwg.org/#es-buffer-source-types
pub(crate) struct BufferSourceRules {
    pub(crate) allow_shared: bool,
    pub(crate) allow_resizable: bool,
}

/// The buffer source types included in a union and their conversion rules.
pub(crate) struct BufferSourceTypes<'a> {
    pub(crate) array_buffer_type: Option<&'a BufferSourceRules>,
    pub(crate) shared_array_buffer_type: Option<&'a BufferSourceRules>,
    pub(crate) array_buffer_view_type: Option<&'a BufferSourceRules>,
}

// https://webidl.spec.whatwg.org/#js-ArrayBuffer
pub(crate) fn to_array_buffer(vm: &Vm, value: Value, rules: &BufferSourceRules) -> ThrowCompletionOr<Gc<ArrayBuffer>> {
    // 1. If V is not an Object, or V does not have an [[ArrayBufferData]] internal slot, then throw a TypeError.
    let buffer = value
        .is_object()
        .then(|| value.as_object().downcast::<ArrayBuffer>())
        .flatten();
    let Some(buffer) = buffer else {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"ArrayBuffer"]);
    };
    // 2. If IsSharedArrayBuffer(V) is true, then throw a TypeError.
    if buffer.is_shared_array_buffer() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::SharedArrayBuffer, &[]);
    }
    // 3. If the conversion is not to an IDL type associated with the [AllowResizable] extended attribute, and IsFixedLengthArrayBuffer(V) is false, then throw a TypeError.
    if !rules.allow_resizable && !buffer.is_fixed_length() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::NotAnObjectOfType,
            &[&"fixed-length ArrayBuffer"],
        );
    }
    // 4. Return the IDL ArrayBuffer value that is a reference to the same object as V.
    Ok(buffer)
}

// https://webidl.spec.whatwg.org/#js-buffer-source-types
pub(crate) fn to_shared_array_buffer(
    vm: &Vm,
    value: Value,
    rules: &BufferSourceRules,
) -> ThrowCompletionOr<Gc<ArrayBuffer>> {
    // 1. If V is not an Object, or V does not have an [[ArrayBufferData]] internal slot, then throw a TypeError.
    let buffer = value
        .is_object()
        .then(|| value.as_object().downcast::<ArrayBuffer>())
        .flatten();
    let Some(buffer) = buffer else {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::NotAnObjectOfType,
            &[&"SharedArrayBuffer"],
        );
    };
    // 2. If IsSharedArrayBuffer(V) is false, then throw a TypeError.
    if !buffer.is_shared_array_buffer() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotASharedArrayBuffer, &[]);
    }
    // 3. If the conversion is not to an IDL type associated with the [AllowResizable] extended attribute, and
    //    IsFixedLengthArrayBuffer(V) is false, then throw a TypeError.
    if !rules.allow_resizable && !buffer.is_fixed_length() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::NotAnObjectOfType,
            &[&"fixed-length SharedArrayBuffer"],
        );
    }
    // 4. Return the IDL SharedArrayBuffer value that is a reference to the same object as V.
    Ok(buffer)
}

/// A JS value converted to an IDL typed array value of the kind, whose name is the type's name.
pub(crate) fn to_typed_array(
    vm: &Vm,
    value: Value,
    kind: TypedArrayKind,
    name: &str,
    rules: &BufferSourceRules,
) -> ThrowCompletionOr<Gc<TypedArrayBase>> {
    // 1. Let T be the IDL type V is being converted to.
    // 2. If V is not an Object, or V does not have a [[TypedArrayName]] internal slot with a value equal to T's name,
    //    then throw a TypeError.
    let typed_array = value
        .is_object()
        .then(|| value.as_object().downcast::<TypedArrayBase>())
        .flatten()
        .filter(|typed_array| typed_array.kind() == kind);
    let Some(typed_array) = typed_array else {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&name]);
    };
    check_buffer_of_buffer_source(vm, &typed_array.viewed_array_buffer(), name, rules)?;

    // 5. Return the IDL value of type T that is a reference to the same object as V.
    Ok(typed_array)
}

/// The steps that the conversions to the buffer source types share, which check the buffer of the value against the
/// extended attributes of the type whose name is given.
fn check_buffer_of_buffer_source(
    vm: &Vm,
    buffer: &ArrayBuffer,
    type_name: &str,
    rules: &BufferSourceRules,
) -> ThrowCompletionOr<()> {
    // If the conversion is not to an IDL type associated with the [AllowShared] extended attribute, and
    // IsSharedArrayBuffer(V.[[ViewedArrayBuffer]]) is true, then throw a TypeError.
    if !rules.allow_shared && buffer.is_shared_array_buffer() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::SharedArrayBuffer, &[]);
    }

    // If the conversion is not to an IDL type associated with the [AllowResizable] extended attribute, and
    // IsFixedLengthArrayBuffer(V.[[ViewedArrayBuffer]]) is false, then throw a TypeError.
    if !rules.allow_resizable && !buffer.is_fixed_length() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::NotAnObjectOfType,
            &[&format!("fixed-length {type_name}")],
        );
    }
    Ok(())
}

/// An IDL BufferSource value, https://webidl.spec.whatwg.org/#BufferSource
#[derive(Clone, Copy, Trace)]
pub(crate) enum BufferSource {
    ArrayBuffer(Gc<ArrayBuffer>),
    DataView(Gc<DataView>),
    TypedArray(Gc<TypedArrayBase>),
}

/// An IDL ArrayBufferView value, https://webidl.spec.whatwg.org/#ArrayBufferView
#[derive(Clone, Copy)]
pub(crate) enum ArrayBufferView {
    DataView(Gc<DataView>),
    TypedArray(Gc<TypedArrayBase>),
}

impl From<ArrayBufferView> for BufferSource {
    fn from(view: ArrayBufferView) -> Self {
        match view {
            ArrayBufferView::DataView(view) => Self::DataView(view),
            ArrayBufferView::TypedArray(typed_array) => Self::TypedArray(typed_array),
        }
    }
}

pub(crate) struct BufferSourceExtent {
    pub(crate) buffer: Gc<ArrayBuffer>,
    pub(crate) is_out_of_bounds: bool,
    pub(crate) byte_offset: usize,
    pub(crate) byte_length: usize,
    pub(crate) element_size: usize,
}

impl BufferSource {
    pub(crate) fn extent(&self) -> BufferSourceExtent {
        match self {
            Self::TypedArray(typed_array) => {
                let record = make_typed_array_with_buffer_witness_record(typed_array, ArrayBufferOrder::SeqCst);
                // AD-HOC: The WebIDL spec has not been updated for resizable ArrayBuffer objects. This check follows
                //         the behavior of step 7 of the TypedArray.prototype.buffer getter.
                let is_out_of_bounds = is_typed_array_out_of_bounds(&record);
                let byte_length = if is_out_of_bounds {
                    0
                } else {
                    typed_array_byte_length(&record) as usize
                };
                BufferSourceExtent {
                    buffer: typed_array.viewed_array_buffer(),
                    is_out_of_bounds,
                    byte_offset: typed_array.byte_offset(),
                    byte_length,
                    element_size: typed_array.element_size(),
                }
            }
            Self::DataView(view) => {
                let record = make_data_view_with_buffer_witness_record(*view, ArrayBufferOrder::SeqCst);
                // AD-HOC: The WebIDL spec has not been updated for resizable ArrayBuffer objects. This check follows
                //         the behavior of step 7 of the DataView.prototype.buffer getter.
                let is_out_of_bounds = is_view_out_of_bounds(&record);
                let byte_length = if is_out_of_bounds {
                    0
                } else {
                    get_view_byte_length(&record) as usize
                };
                BufferSourceExtent {
                    buffer: view.viewed_array_buffer(),
                    is_out_of_bounds,
                    byte_offset: view.byte_offset(),
                    byte_length,
                    element_size: 1,
                }
            }
            Self::ArrayBuffer(buffer) => BufferSourceExtent {
                buffer: *buffer,
                is_out_of_bounds: false,
                byte_offset: 0,
                byte_length: buffer.byte_length(),
                element_size: 1,
            },
        }
    }

    /// https://webidl.spec.whatwg.org/#dfn-get-buffer-source-copy, without copying the bytes unless their buffer is
    /// shared.
    ///
    /// # Safety
    ///
    /// The function must not run script or allocate a cell, either of which could detach, resize or free the buffer
    /// that the bytes are in.
    pub(crate) unsafe fn with_bytes<R>(&self, function: impl FnOnce(&[u8]) -> R) -> R {
        let extent = self.extent();
        // 7. If IsDetachedBuffer(jsArrayBuffer) is true, then return the empty byte sequence.
        let held_byte_length = if extent.buffer.is_detached() {
            0
        } else {
            extent.byte_length
        };
        let held_bytes = extent.byte_offset..extent.byte_offset + held_byte_length;
        // SAFETY: The caller keeps the function from running script and from allocating.
        unsafe { with_bytes_of_buffer(&extent.buffer, held_bytes, function) }
            .expect("a buffer has the bytes of its views that are in bounds")
    }
}

/// # Safety
///
/// The function must not run script or allocate a cell, either of which could detach, resize or free the buffer that
/// the bytes are in.
pub(crate) unsafe fn with_bytes_of_buffer<R>(
    buffer: &ArrayBuffer,
    bytes: Range<usize>,
    function: impl FnOnce(&[u8]) -> R,
) -> Option<R> {
    // SAFETY: The caller keeps the function from running script and from allocating.
    unsafe { borrowed_or_copied_bytes_of_buffer(buffer, bytes) }.map(|bytes| function(&bytes))
}

/// `None` when the buffer does not have the bytes.
pub(crate) fn copy_of_bytes_of_buffer(buffer: &ArrayBuffer, bytes: Range<usize>) -> Option<Vec<u8>> {
    // SAFETY: The bytes are borrowed only while they are copied, which neither runs script nor allocates a cell.
    unsafe { borrowed_or_copied_bytes_of_buffer(buffer, bytes) }.map(Cow::into_owned)
}

/// # Safety
///
/// Nothing may run script or allocate a cell while the bytes are borrowed, either of which could detach, resize or
/// free the buffer that they are in.
unsafe fn borrowed_or_copied_bytes_of_buffer(buffer: &ArrayBuffer, bytes: Range<usize>) -> Option<Cow<'_, [u8]>> {
    if bytes.is_empty() {
        return Some(Cow::Borrowed(&[]));
    }
    if buffer.is_detached() || bytes.end > buffer.byte_length() {
        return None;
    }

    // NB: Another thread can write the bytes of a shared buffer at any time, so they are copied.
    if buffer.is_shared_array_buffer() {
        return Some(Cow::Owned(buffer.copy_to_byte_buffer(bytes.start, bytes.len())));
    }
    let data = buffer.with_data_block(|data_block| data_block.data_at(bytes.start));
    assert!(!data.is_null());
    // SAFETY: The buffer is not detached and has the bytes, which nothing writes while they are borrowed, as the
    //         buffer is not shared and the caller keeps script from running.
    Some(Cow::Borrowed(unsafe { ak::slice_from_raw_parts(data, bytes.len()) }))
}

/// A promise converted from a JS value, https://webidl.spec.whatwg.org/#js-promise
pub(crate) fn to_promise(vm: &Vm, value: Value) -> ThrowCompletionOr<WebIdlPromise> {
    to_promise_in_realm(vm, vm.current_realm().expect("a conversion runs in a realm"), value)
}

/// The same with the %Promise% of the realm instead of that of the current realm.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the bindings convert every argument with a conversion that can throw"
)]
pub(crate) fn to_promise_in_realm(vm: &Vm, realm: Gc<Realm>, value: Value) -> ThrowCompletionOr<WebIdlPromise> {
    // INTEROP: Web IDL resolves a new promise with V. If V is already rejected, it takes two microtasks to
    //          propagate the rejection. The first calls V.then() and the second rejects the new promise.
    //          Navigation API ordering tests depend on observing the rejection without those two microtasks.
    //          Like Chrome, we reuse any promise directly. Firefox and Safari check V.constructor first,
    //          which can run script.
    //          See https://github.com/whatwg/webidl/issues/1656
    // NB: The capability has no resolving functions, since script, which owns the promise, settles it: the steps that
    //     receive a converted promise only react to it, and resolving functions created here would stop an async
    //     function from settling its own promise directly.
    if value.is_object()
        && let Some(promise) = value.as_object().downcast::<Promise>()
    {
        return Ok(PromiseCapability::create_for_promise_without_resolving_functions(
            vm, realm, promise,
        ));
    }

    // 1. Let promiseCapability be ? NewPromiseCapability(%Promise%).
    let promise = crate::bindings::promise::create_promise(vm, realm);

    // 2. Perform ? Call(promiseCapability.[[Resolve]], undefined, « V »).
    crate::bindings::promise::resolve_promise(vm, promise, value);

    // 3. Return promiseCapability.
    Ok(promise)
}

/// The value as a BufferSource, if it is an ArrayBuffer, a DataView or a typed array, without the checks of a
/// conversion to the type.
pub(crate) fn buffer_source_type_of(value: Value) -> Option<BufferSource> {
    if !value.is_object() {
        return None;
    }
    let object = value.as_object();
    object
        .downcast::<ArrayBuffer>()
        .map(BufferSource::ArrayBuffer)
        .or_else(|| object.downcast::<DataView>().map(BufferSource::DataView))
        .or_else(|| object.downcast::<TypedArrayBase>().map(BufferSource::TypedArray))
}

/// https://webidl.spec.whatwg.org/#arraybufferview-create, for a Uint8Array in the realm of the call context.
pub(crate) fn create_uint8_array(cx: &BrandedCallContext<'_>, bytes: &[u8]) -> WebIdlResult<Gc<Object>> {
    let buffer =
        ArrayBuffer::try_create_written_by(cx.vm(), cx.realm(), bytes.len(), ArrayBufferShared::No, |output| {
            for (byte, value) in output.iter_mut().zip(bytes) {
                byte.write(*value);
            }
            bytes.len()
        })?;
    Ok(create_typed_array_on_buffer(cx.vm(), cx.realm(), TypedArrayKind::Uint8Array, bytes.len(), buffer).upcast())
}

impl ArrayBufferView {
    /// # Safety
    ///
    /// The function must not run script or allocate a cell, either of which could detach, resize or free the buffer
    /// that the bytes are in.
    pub(crate) unsafe fn with_bytes<R>(&self, function: impl FnOnce(&[u8]) -> R) -> R {
        // SAFETY: The caller keeps the function from running script and from allocating.
        unsafe { BufferSource::from(*self).with_bytes(function) }
    }
}

/// A JS value converted to a BufferSource, with the steps of the conversion to a union type that apply to the buffer
/// source types, https://webidl.spec.whatwg.org/#js-union
pub(crate) fn to_buffer_source(vm: &Vm, value: Value, rules: &BufferSourceRules) -> ThrowCompletionOr<BufferSource> {
    let types = BufferSourceTypes {
        array_buffer_type: Some(rules),
        shared_array_buffer_type: rules.allow_shared.then_some(rules),
        array_buffer_view_type: Some(rules),
    };
    if value.is_object()
        && let Some(buffer_source) = buffer_source_if(vm, value.as_object(), types)?
    {
        return Ok(buffer_source);
    }

    // 20. Throw a TypeError.
    throw_no_union_types_matched(vm)
}

/// An object converted to a BufferSource if it is one, with the steps of the conversion to a union type that apply
/// to the buffer source types, https://webidl.spec.whatwg.org/#js-union
pub(crate) fn buffer_source_if(
    vm: &Vm,
    object: Gc<Object>,
    types: BufferSourceTypes<'_>,
) -> ThrowCompletionOr<Option<BufferSource>> {
    // 6. If V is an Object, V has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is false, then:
    //     1. If types includes ArrayBuffer, then return the result of converting V to ArrayBuffer.
    if let Some(buffer) = object.downcast::<ArrayBuffer>()
        && !buffer.is_shared_array_buffer()
        && let Some(rules) = types.array_buffer_type
    {
        check_buffer_of_buffer_source(vm, &buffer, "ArrayBuffer", rules)?;
        return Ok(Some(BufferSource::ArrayBuffer(buffer)));
    }

    // 7. If V is an Object, V, has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is true, then:
    //     1. If types includes SharedArrayBuffer, then return the result of converting V to SharedArrayBuffer.
    if let Some(buffer) = object.downcast::<ArrayBuffer>()
        && buffer.is_shared_array_buffer()
        && let Some(rules) = types.shared_array_buffer_type
    {
        let buffer = to_shared_array_buffer(vm, Value::from_object(object), rules)?;
        return Ok(Some(BufferSource::ArrayBuffer(buffer)));
    }

    // 8. If V is an Object and V has a [[DataView]] internal slot, then:
    //     1. If types includes DataView, then return the result of converting V to DataView.
    if let Some(view) = object.downcast::<DataView>()
        && let Some(rules) = types.array_buffer_view_type
    {
        check_buffer_of_buffer_source(vm, &view.viewed_array_buffer(), "DataView", rules)?;
        return Ok(Some(BufferSource::DataView(view)));
    }

    // 9. If V is an Object and V has a [[TypedArrayName]] internal slot, then:
    //     1. If types includes a typed array type whose name is the value of V's [[TypedArrayName]] internal slot,
    //        then return the result of converting V to that type.
    if let Some(typed_array) = object.downcast::<TypedArrayBase>()
        && let Some(rules) = types.array_buffer_view_type
    {
        check_buffer_of_buffer_source(vm, &typed_array.viewed_array_buffer(), typed_array.class_name(), rules)?;
        return Ok(Some(BufferSource::TypedArray(typed_array)));
    }

    Ok(None)
}

/// A JS value converted to an ArrayBufferView, with the steps of the conversion to a union type that apply to the
/// types of the views, https://webidl.spec.whatwg.org/#js-union
pub(crate) fn to_array_buffer_view(
    vm: &Vm,
    value: Value,
    rules: &BufferSourceRules,
) -> ThrowCompletionOr<ArrayBufferView> {
    if value.is_object() {
        let object = value.as_object();

        // 8. If V is an Object and V has a [[DataView]] internal slot, then:
        //     1. If types includes DataView, then return the result of converting V to DataView.
        if let Some(view) = object.downcast::<DataView>() {
            check_buffer_of_buffer_source(vm, &view.viewed_array_buffer(), "DataView", rules)?;
            return Ok(ArrayBufferView::DataView(view));
        }

        // 9. If V is an Object and V has a [[TypedArrayName]] internal slot, then:
        //     1. If types includes a typed array type whose name is the value of V's [[TypedArrayName]] internal slot,
        //        then return the result of converting V to that type.
        if let Some(typed_array) = object.downcast::<TypedArrayBase>() {
            check_buffer_of_buffer_source(vm, &typed_array.viewed_array_buffer(), typed_array.class_name(), rules)?;
            return Ok(ArrayBufferView::TypedArray(typed_array));
        }
    }

    // 20. Throw a TypeError.
    throw_no_union_types_matched(vm)
}

/// The last step of the conversion of a JS value to a union type, https://webidl.spec.whatwg.org/#js-union, with
/// the message of the C++ bindings.
pub(crate) fn throw_no_union_types_matched<T>(vm: &Vm) -> ThrowCompletionOr<T> {
    // 20. Throw a TypeError.
    vm.throw_completion_with_message(ErrorKind::TypeError, "No union types matched".to_string())
}

/// Where an IDL sequence keeps its elements: a Vec, which hides cells from the collector, so its elements hold none,
/// or a MarkedVec, which keeps them alive while the rest are converted and for as long as the sequence lives.
pub(crate) trait SequenceStorage<T> {
    fn append(&mut self, value: T);
}

impl<T> SequenceStorage<T> for Vec<T> {
    fn append(&mut self, value: T) {
        self.push(value);
    }
}

impl<T: Trace + Clone + 'static> SequenceStorage<T> for MarkedVec<'_, T> {
    fn append(&mut self, value: T) {
        self.push(value);
    }
}

/// A JS value converted to an IDL sequence in `sequence`, https://webidl.spec.whatwg.org/#js-sequence, with the
/// conversion of its elements.
pub(crate) fn sequence_from_js<T, S: SequenceStorage<T>>(
    vm: &Vm,
    value: Value,
    sequence: S,
    element_from_js: impl FnMut(Value) -> ThrowCompletionOr<T>,
) -> ThrowCompletionOr<S> {
    // 1. If V is not an Object, throw a TypeError.
    if !value.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
    }

    // 2. Let method be ? GetMethod(V, %Symbol.iterator%).
    // 3. If method is undefined, throw a TypeError.
    let Some(method) = iterator_method(vm, value)? else {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotIterable, &[&value]);
    };

    // 4. Return the result of creating a sequence from V and method.
    sequence_from_iterable(vm, value, method, sequence, element_from_js)
}

/// ? GetMethod(V, %Symbol.iterator%), which decides whether a JS value converts to a sequence type.
pub(crate) fn iterator_method(vm: &Vm, value: Value) -> ThrowCompletionOr<Option<Gc<FunctionObject>>> {
    value.get_method(vm, &PropertyKey::from(vm.well_known_symbols().iterator))
}

// https://webidl.spec.whatwg.org/#create-sequence-from-iterable
pub(crate) fn sequence_from_iterable<T, S: SequenceStorage<T>>(
    vm: &Vm,
    iterable: Value,
    method: Gc<FunctionObject>,
    mut sequence: S,
    mut element_from_js: impl FnMut(Value) -> ThrowCompletionOr<T>,
) -> ThrowCompletionOr<S> {
    // 1. Let iteratorRecord be ? GetIteratorFromMethod(iterable, method).
    // OPTIMIZATION: The built-in array iterator captures next once, but conversion can change the length and elements.
    if iterable.is_object()
        && let Some(array) = iterable.as_object().downcast::<Array>()
        && let Some(realm) = vm.current_realm()
        && packed_array_iteration_is_unobservable(vm, realm, &array, method)
    {
        let mut i = 0;
        while i < array.indexed_array_like_size() {
            let next = iterated_array_like_element(vm, &array, u64::from(i))?;
            sequence.append(element_from_js(next)?);
            i += 1;
        }
        return Ok(sequence);
    }

    let iterator_record = get_iterator_from_method_impl(vm, iterable, method)?;

    // 2. Initialize i to be 0.
    // 3. Repeat
    //     1. Let next be ? IteratorStepValue(iteratorRecord).
    //     2. If next is done, then return an IDL sequence value of type sequence<T> of length i, where the value of the
    //        element at index j is Sj.
    while let Some(next) = iterator_step_value(vm, &iterator_record)? {
        //     3. Initialize Si to the result of converting next to an IDL value of type T.
        //     4. Set i to i + 1.
        sequence.append(element_from_js(next)?);
    }
    Ok(sequence)
}

pub(crate) trait RecordKey: Clone + Eq + core::hash::Hash {
    fn can_match_another_key(&self) -> bool {
        false
    }
}

impl RecordKey for Utf16String {}
impl RecordKey for ByteString {}

impl RecordKey for UsvString {
    fn can_match_another_key(&self) -> bool {
        matches!(self.units(), Utf16StringUnits::Utf16(units) if units.contains(&0xfffd))
    }
}

pub(crate) trait RecordStorage<K, V>: SequenceStorage<(K, V)> {
    fn replace(&mut self, index: usize, entry: (K, V));
}

impl<K, V> RecordStorage<K, V> for Vec<(K, V)> {
    fn replace(&mut self, index: usize, entry: (K, V)) {
        self[index] = entry;
    }
}

impl<K: Trace + Clone + 'static, V: Trace + Clone + 'static> RecordStorage<K, V> for MarkedVec<'_, (K, V)> {
    fn replace(&mut self, index: usize, entry: (K, V)) {
        self.set(index, entry);
    }
}

// https://webidl.spec.whatwg.org/#js-record
pub(crate) fn record_from_js<K: RecordKey, V, R: RecordStorage<K, V>>(
    vm: &Vm,
    value: Value,
    storage: R,
    mut key_from_js: impl FnMut(Value) -> ThrowCompletionOr<K>,
    mut value_from_js: impl FnMut(Value) -> ThrowCompletionOr<V>,
) -> ThrowCompletionOr<R> {
    // 1. If O is not an Object, throw a TypeError.
    if !value.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
    }
    let object = value.as_object();

    // 2. Let result be a new empty instance of record<K, V>.
    let mut result = storage;
    let mut length = 0;
    let mut positions = None;

    // 3. Let keys be ? O.[[OwnPropertyKeys]]().
    let keys = object.internal_own_property_keys(vm)?;

    // 4. For each key of keys:
    for index in 0..keys.len() {
        let key = keys.get(index).expect("the index is in bounds");
        let property_key = PropertyKey::from_value(vm, key).must();

        // 1. Let desc be ? O.[[GetOwnProperty]](key).
        let descriptor = object.internal_get_own_property(vm, &property_key)?;

        // 2. If desc is not undefined and desc.[[Enumerable]] is true:
        if !descriptor.is_some_and(|descriptor| descriptor.enumerable == Some(true)) {
            continue;
        }

        // 1. Let typedKey be key converted to an IDL value of type K.
        let typed_key = key_from_js(key)?;

        // 2. Let value be ? Get(O, key).
        let value = object.get(vm, &property_key)?;

        // 3. Let typedValue be value converted to an IDL value of type V.
        let typed_value = value_from_js(value)?;

        // 4. Set result[typedKey] to typedValue.
        // Note: It’s possible that typedKey is already in result, if K is USVString and key contains unpaired
        //       surrogates.
        // OPTIMIZATION: Only index keys that can collide or come from a platform object's custom enumeration.
        if object.is_platform_object() || typed_key.can_match_another_key() {
            let positions = positions.get_or_insert_with(HashMap::new);
            let position = *positions.entry(typed_key.clone()).or_insert(length);
            if position < length {
                result.replace(position, (typed_key, typed_value));
                continue;
            }
        }
        result.append((typed_key, typed_value));
        length += 1;
    }

    // 5. Return result.
    Ok(result)
}

/// The types of the IDL definitions that a JS value converts to, with the conversions that the generated bindings
/// write for them.
pub(crate) trait FromJs: Sized {
    fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self>;
}

/// A dictionary without required members, which has a value that no JS value was converted to: the default value
/// `{}` of a parameter.
pub(crate) trait EmptyDictionary {
    fn empty() -> Self;
}

/// The object that the members of a dictionary are read from, step 1 of https://webidl.spec.whatwg.org/#js-dictionary.
/// It is None for undefined and null, which convert to a dictionary without reading a member.
pub(crate) fn dictionary_object(vm: &Vm, value: Value, dictionary_name: &str) -> ThrowCompletionOr<Option<Gc<Object>>> {
    // 1. If V is not Undefined, Null, or an Object, then throw a TypeError.
    if value.is_object() {
        return Ok(Some(value.as_object()));
    }
    if value.is_nullish() {
        return Ok(None);
    }
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&dictionary_name])
}

/// The value of a member of a dictionary, if the object it is read from has one that is not undefined, steps 4.1.2
/// and 4.1.3 of https://webidl.spec.whatwg.org/#js-dictionary
pub(crate) fn dictionary_member(
    vm: &Vm,
    object: Option<Gc<Object>>,
    key: &PropertyKey,
) -> ThrowCompletionOr<Option<Value>> {
    // 2. If V is Undefined or Null, then let jsMemberValue be undefined.
    let Some(object) = object else {
        return Ok(None);
    };

    // 3. Otherwise, let jsMemberValue be ? Get(V, key).
    // OPTIMIZATION: Dictionaries often arrive with the same shape and omit most optional
    // members. The VM can cache missing properties as well as own and inherited lookups.
    let value = object.get_with_keyed_cache(vm, key)?;
    Ok((!value.is_undefined()).then_some(value))
}

/// An IDL value converted to a JS value, https://webidl.spec.whatwg.org/#js-type-mapping
pub(crate) trait ToJs {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value>;
}

impl<T: ToJs> ToJs for Option<T> {
    // https://webidl.spec.whatwg.org/#nullable-to-js
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        // 1. If the IDL nullable type T? value is null, then the JavaScript value is null.
        let Some(value) = self else {
            return Ok(Value::NULL);
        };

        // 2. Otherwise, the JavaScript value is the result of converting the IDL nullable type value to the inner IDL type T.
        value.to_js(cx)
    }
}

impl<T: ToJs> ToJs for Vec<T> {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        sequence_to_js(cx, self, |element| element.to_js(cx))
    }
}

impl<T: ToJs + Trace + Clone + 'static> ToJs for MarkedVec<'_, T> {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        rooted_sequence_to_js(cx, self, |element| element.clone().to_js(cx))
    }
}

impl ToJs for () {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::UNDEFINED)
    }
}

impl ToJs for bool {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_bool(self))
    }
}

/// https://webidl.spec.whatwg.org/#js-any
impl ToJs for Value {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(self)
    }
}

/// An object converted to a JS value: https://webidl.spec.whatwg.org/#js-object, and what an implementation returns
/// for a promise type, https://webidl.spec.whatwg.org/#js-promise, which is the promise object.
impl ToJs for Gc<Object> {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(self))
    }
}

/// https://webidl.spec.whatwg.org/#js-promise
///
/// NB: A promise of another wrapper world than that of the call, as one that an object created in the realm of its own
///     world, is the promise of the realm of the call that mirrors it, which leaves what script of the promise's own
///     world observes of it alone, see crate::bindings::world::StoredPromise.
impl ToJs for WebIdlPromise {
    #[inline(always)]
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        let promise = self.promise();
        if promise.shape().realm() == cx.realm() {
            return Ok(Value::from_object(promise));
        }
        Ok(promise_of_another_realm_to_js(cx.call_context(), self))
    }
}

#[cold]
#[inline(never)]
fn promise_of_another_realm_to_js(cx: &CallContext, promise: WebIdlPromise) -> Value {
    Value::from_object(cx.with_brand(|cx| StoredPromise::from(promise).load(cx).raw()))
}

/// https://webidl.spec.whatwg.org/#js-octet
impl ToJs for u8 {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_i32(i32::from(self)))
    }
}

/// https://webidl.spec.whatwg.org/#js-short
impl ToJs for i16 {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_i32(i32::from(self)))
    }
}

/// https://webidl.spec.whatwg.org/#js-unsigned-short
impl ToJs for u16 {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_i32(i32::from(self)))
    }
}

/// https://webidl.spec.whatwg.org/#js-long
impl ToJs for i32 {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_i32(self))
    }
}

/// https://webidl.spec.whatwg.org/#js-unsigned-long
impl ToJs for u32 {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_f64(f64::from(self)))
    }
}

/// https://webidl.spec.whatwg.org/#js-long-long
impl ToJs for i64 {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        #[allow(clippy::cast_precision_loss, reason = "the spec converts to the closest double")]
        Ok(Value::from_f64(self as f64))
    }
}

/// https://webidl.spec.whatwg.org/#js-unsigned-long-long
impl ToJs for u64 {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        #[allow(clippy::cast_precision_loss, reason = "the spec converts to the closest double")]
        Ok(Value::from_f64(self as f64))
    }
}

/// https://webidl.spec.whatwg.org/#js-float
impl ToJs for f32 {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_f64(f64::from(self)))
    }
}

/// https://webidl.spec.whatwg.org/#js-unrestricted-double
impl ToJs for f64 {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_f64(self))
    }
}

/// A callback function converted to a JS value, https://webidl.spec.whatwg.org/#js-callback-function
impl ToJs for Gc<FunctionObject> {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(self))
    }
}

impl ToJs for Utf16String {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_string(PrimitiveString::try_create(cx.vm(), self)?))
    }
}

/// An interned string, converted through the VM's cache of JS strings for interned strings.
impl ToJs for Utf16FlyString {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_string(PrimitiveString::try_create_from_fly_string(
            cx.vm(),
            &self,
        )?))
    }
}

impl ToJs for UsvString {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        self.into_utf16_string().to_js(cx)
    }
}

// https://webidl.spec.whatwg.org/#ByteString-to-js
impl ToJs for ByteString {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        // The result of converting an IDL ByteString value to a JavaScript value is a String value whose length is the
        // length of the ByteString, and the value of each element of which is the value of the corresponding element
        // of the ByteString.
        self.string.to_js(cx)
    }
}

impl ToJs for Gc<TypedArrayBase> {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(self))
    }
}

impl ToJs for ArrayBufferView {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(match self {
            Self::DataView(view) => Value::from_object(view),
            Self::TypedArray(array) => Value::from_object(array),
        })
    }
}

impl ToJs for Gc<ArrayBuffer> {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(self))
    }
}

/// An object of an interface converted to a JS value, https://webidl.spec.whatwg.org/#js-interface
impl<T: Interface> ToJs for Ref<T> {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(wrap(cx, self)))
    }
}

/// (DOMString or sequence<DOMString>), which more than one interface's IDL names without a typedef.
#[derive(Clone)]
pub(crate) enum DOMStringOrDOMStringSequence {
    DOMString(Utf16String),
    Sequence(Vec<Utf16String>),
}

/// An object of an interface that LibWeb implements in C++, as its wrapper. Only the C++ code knows the object
/// behind the wrapper, so an implementation hands the wrapper to a service of LibWeb to have something done with it.
#[derive(Clone, Copy, Trace)]
pub(crate) struct CppInterface(Gc<Object>);

impl CppInterface {
    /// The object whose wrapper a service of LibWeb returned.
    ///
    /// # Safety
    ///
    /// `wrapper` must be a wrapper of an object of the interface that the IDL names where the value is used.
    pub(crate) unsafe fn from_wrapper(wrapper: Gc<Object>) -> Self {
        Self(wrapper)
    }

    pub(crate) fn wrapper(self) -> Gc<Object> {
        self.0
    }

    pub(crate) fn cell(self) -> CppCell {
        // SAFETY: The wrapper is live, and keeps the cell of the object that it wraps alive.
        unsafe { CppCell::from_raw(self.cell_ptr().as_ptr()) }
    }

    /// The cell of the object, which the wrapper keeps alive while it is live.
    pub(crate) fn cell_ptr(self) -> NonNull<c_void> {
        wrappable_of(&self.0).expect("a wrapper of an object of a C++ interface wraps one")
    }
}

/// Whether the object is a wrapper of an object that implements the interface, which LibWeb implements in C++ and
/// knows by the value of its Web::Bindings::InterfaceName.
pub(crate) fn implements_cpp_interface(object: Gc<Object>, interface_name: u16) -> bool {
    is_host_instance_of(&object, cpp_wrapper_class(interface_name))
}

/// An object of an interface that LibWeb implements in C++ converted from a JS value,
/// https://webidl.spec.whatwg.org/#js-interface
pub(crate) fn to_cpp_interface(
    vm: &Vm,
    value: Value,
    interface_name: u16,
    name: &str,
) -> ThrowCompletionOr<CppInterface> {
    // 1. If V implements I, then return the IDL interface type value that represents a reference to that platform
    //    object.
    if value.is_object() {
        let object = value.as_object();
        if implements_cpp_interface(object, interface_name) {
            return Ok(CppInterface(object));
        }
        // NB: Scripts see a Window as its WindowProxy, whose class implements no interface.
        if let Some(window) = window_of_window_proxy_object(vm, object)
            && implements_cpp_interface(window, interface_name)
        {
            return Ok(CppInterface(window));
        }
    }
    // 2. Throw a TypeError.
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&name])
}

/// A JS value converted to a union of interfaces that LibWeb implements in C++, which the values of their
/// Web::Bindings::InterfaceName name, https://webidl.spec.whatwg.org/#js-union
pub(crate) fn to_cpp_interface_in_union(
    vm: &Vm,
    value: Value,
    interface_names: &[u16],
) -> ThrowCompletionOr<CppInterface> {
    // 5. If V is a platform object, then:
    //     1. If types includes an interface type that V implements, then return the IDL value that is a reference to
    //        the object V.
    if value.is_object()
        && interface_names
            .iter()
            .any(|interface_name| implements_cpp_interface(value.as_object(), *interface_name))
    {
        return Ok(CppInterface(value.as_object()));
    }
    throw_no_union_types_matched(vm)
}

/// The WindowProxy whose exotic object this is, if any.
pub(crate) fn window_proxy_from_object(object: Gc<Object>) -> Option<CppInterface> {
    host_class_of(&object)
        .is_some_and(|host_class| core::ptr::eq(host_class, &raw const WINDOW_PROXY_CLASS))
        .then_some(CppInterface(object))
}

/// The wrapper of the Window behind the object, if the object is a WindowProxy. A Window that another process hosts has
/// no wrapper here.
fn window_of_window_proxy_object(vm: &Vm, object: Gc<Object>) -> Option<Gc<Object>> {
    let window_proxy = window_proxy_from_object(object)?;
    // SAFETY: The WindowProxy is live.
    let window = NonNull::new(unsafe { web_bindings_window_of_window_proxy(window_proxy_cell(window_proxy)) })?;
    let realm = vm.current_realm().expect("a conversion runs in a realm");
    // SAFETY: LibWeb returns a live Window, which is a Bindings::Wrappable, and the realm is one of LibWeb.
    Some(unsafe { wrap_wrappable_in_realm(vm, realm, window.cast()) })
}

/// A WindowProxy converted from a JS value, https://webidl.spec.whatwg.org/#js-interface
pub(crate) fn to_window_proxy(vm: &Vm, value: Value) -> ThrowCompletionOr<CppInterface> {
    // 1. If V implements I, then return the IDL interface type value that represents a reference to that platform
    //    object.
    if value.is_object()
        && let Some(window_proxy) = window_proxy_from_object(value.as_object())
    {
        return Ok(window_proxy);
    }
    // 2. Throw a TypeError.
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"WindowProxy"])
}

/// The WindowProxy that LibWeb returned, a pointer to a HTML::WindowProxy, as the object that scripts of the realm of
/// the call context see for it, if it is not null.
///
/// # Safety
///
/// `window_proxy` must be null or a live HTML::WindowProxy.
pub(crate) unsafe fn window_proxy_in_realm(
    cx: &BrandedCallContext<'_>,
    window_proxy: *mut core::ffi::c_void,
) -> Option<CppInterface> {
    // SAFETY: Guaranteed by the caller.
    unsafe { window_proxy_of_realm(window_proxy, cx.realm()) }
}

/// The WindowProxy that LibWeb returned, a pointer to a HTML::WindowProxy, as the object that scripts of the realm see
/// for it, if it is not null: that of the WindowProxy of its browsing context for the wrapper world of the realm, or
/// its own object if it has none, which this creates in the realm if no realm handed it to script before.
///
/// # Safety
///
/// `window_proxy` must be null or a live HTML::WindowProxy.
pub(crate) unsafe fn window_proxy_of_realm(
    window_proxy: *mut core::ffi::c_void,
    realm: Gc<Realm>,
) -> Option<CppInterface> {
    let vm = Vm::of_this_thread();
    let wrapper_world = wrapper_world_of(vm, realm);
    // SAFETY: Guaranteed by the caller, the world is live, and LibWeb returns null or a live WindowProxy.
    let window_proxy =
        NonNull::new(unsafe { web_bindings_window_proxy_in_world(window_proxy, wrapper_world.as_ptr()) })?;
    // SAFETY: As above.
    Some(CppInterface(unsafe {
        ensure_window_proxy_object(vm, window_proxy, realm)
    }))
}

/// The exotic object of the WindowProxy that LibWeb returned, a pointer to a HTML::WindowProxy, if it is not null.
///
/// # Safety
///
/// `window_proxy` must be null or a live HTML::WindowProxy that a realm handed to script.
pub(crate) unsafe fn window_proxy_object(window_proxy: *mut core::ffi::c_void) -> Option<CppInterface> {
    let window_proxy = NonNull::new(window_proxy)?;
    // SAFETY: Guaranteed by the caller.
    let object = unsafe { window_proxy_object_if_created(window_proxy) }.expect("a WindowProxy has an object");
    Some(CppInterface(object))
}

/// The HTML::WindowProxy whose exotic object the WindowProxy is.
pub(crate) fn window_proxy_cell(window_proxy: CppInterface) -> *mut core::ffi::c_void {
    host_data_of(&window_proxy.0)
        .expect("the object of a WindowProxy holds the WindowProxy")
        .as_ptr()
}

/// A WindowProxy converted to a JS value, as the object that scripts of the realm see for it.
pub(crate) fn window_proxy_to_js(cx: &BrandedCallContext<'_>, window_proxy: CppInterface) -> Value {
    // SAFETY: The WindowProxy is live.
    let window_proxy = unsafe { window_proxy_in_realm(cx, window_proxy_cell(window_proxy)) };
    Value::from_object(window_proxy.expect("a WindowProxy is not null").wrapper())
}

/// https://webidl.spec.whatwg.org/#js-interface
impl ToJs for CppInterface {
    fn to_js(self, _: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(self.0))
    }
}

// https://webidl.spec.whatwg.org/#sequence-to-js
pub(crate) fn sequence_to_js<T>(
    cx: &BrandedCallContext<'_>,
    sequence: impl IntoIterator<Item = T, IntoIter: ExactSizeIterator>,
    mut element_to_js: impl FnMut(T) -> ThrowCompletionOr<Value>,
) -> ThrowCompletionOr<Value> {
    // 1. Let n be the length of S.
    let sequence = sequence.into_iter();
    let n = sequence.len();

    // 2. Let A be a new Array object created as if by the expression [].
    // OPTIMIZATION: Keep converted values rooted and initialize the array with all its indexed properties at once.
    if n > u32::MAX as usize {
        return cx
            .vm()
            .throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"array"]);
    }
    let elements = MarkedVec::with_capacity(cx.vm(), n);

    // 3. Initialize i to be 0.
    // 4. While i < n:
    for v in sequence {
        //     1. Let V be the value in S at index i.
        //     2. Let E be the result of converting V to a JavaScript value.
        let e = element_to_js(v)?;

        //     3. Let P be the result of calling ! ToString(i).
        //     4. Perform ! CreateDataPropertyOrThrow(A, P, E).
        //     5. Set i to i + 1.
        elements.push(e);
    }

    // 5. Return A.
    Ok(Value::from_object(Array::create_from_list(
        cx.vm(),
        cx.realm(),
        &elements,
    )))
}

#[derive(Clone, Copy, Trace)]
pub(crate) struct FrozenArray(crate::bindings::world::StoredValue);

impl FrozenArray {
    pub(crate) fn from_values(cx: &BrandedCallContext<'_>, values: impl ToJs) -> WebIdlResult<Self> {
        let array = frozen_array_to_js(cx, values.to_js(cx))?;
        Ok(Self(array.into()))
    }

    pub(crate) fn from_frozen_object(array: Gc<Object>) -> Self {
        Self(Value::from_object(array).into())
    }
}

#[derive(Trace)]
struct WorldArray {
    #[gc(untraced)]
    world: WrapperWorld,
    array: FrozenArray,
}

// Retain each world's array strongly so keeping an element alive also preserves its identity.
#[derive(Default, Trace)]
pub(crate) struct WorldArrays(GcRefCell<Vec<WorldArray>>);

impl WorldArrays {
    pub(crate) fn get_or_create(
        &self,
        cx: &BrandedCallContext<'_>,
        create: impl FnOnce() -> WebIdlResult<FrozenArray>,
    ) -> WebIdlResult<FrozenArray> {
        let world = wrapper_world_of(cx.vm(), cx.realm());
        if let Some(entry) = self.0.borrow().iter().find(|entry| entry.world == world) {
            return Ok(entry.array);
        }
        let array = create()?;
        self.0.borrow_mut(cx.vm()).push(WorldArray { world, array });
        Ok(array)
    }

    pub(crate) fn clear(&self, vm: &Vm) {
        self.0.borrow_mut(vm).clear();
    }
}

impl ToJs for FrozenArray {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        self.0.to_js(cx)
    }
}

// https://webidl.spec.whatwg.org/#dfn-create-frozen-array
pub(crate) fn frozen_array_to_js(
    cx: &BrandedCallContext<'_>,
    array: ThrowCompletionOr<Value>,
) -> ThrowCompletionOr<Value> {
    // 1. Let array be the result of converting the sequence of values of type T to a JavaScript value.
    let array = array?;

    // 2. Perform ! SetIntegrityLevel(array, "frozen").
    array
        .as_object()
        .set_integrity_level(cx.vm(), IntegrityLevel::Frozen)
        .must();

    // 3. Return array.
    Ok(array)
}

/// sequence_to_js() for a sequence of cells, which stay rooted while converting an element allocates.
pub(crate) fn rooted_sequence_to_js<T: Trace + Clone + 'static>(
    cx: &BrandedCallContext<'_>,
    sequence: MarkedVec<'_, T>,
    element_to_js: impl FnMut(&T) -> ThrowCompletionOr<Value>,
) -> ThrowCompletionOr<Value> {
    sequence_to_js(cx, sequence.values().iter(), element_to_js)
}

/// The elements of a sequence of a dictionary in a MarkedVec, which keeps them alive while the dictionary is converted.
pub(crate) fn mark_sequence<'vm, T: Trace + Clone + 'static>(
    cx: &BrandedCallContext<'vm>,
    sequence: &[T],
) -> MarkedVec<'vm, T> {
    let marked = MarkedVec::with_capacity(cx.vm(), sequence.len());
    marked.extend_from_slice(sequence);
    marked
}

/// An IDL record converted to a JS value, https://webidl.spec.whatwg.org/#js-record, with the conversion of its
/// values. The entries of the record are in the order of the Vec.
pub(crate) fn record_to_js<K: Into<Utf16String>, V>(
    cx: &BrandedCallContext<'_>,
    record: Vec<(K, V)>,
    mut value_to_js: impl FnMut(V) -> ThrowCompletionOr<Value>,
) -> ThrowCompletionOr<Value> {
    // 1. Let result be OrdinaryObjectCreate(%Object.prototype%).
    let result = create_dictionary_object(cx);

    // 2. For each key → value of D:
    for (key, value) in record {
        // 1. Let jsKey be key converted to a JavaScript value.
        let key = PropertyKey::from_utf16_string(&key.into());

        // 2. Let jsValue be value converted to a JavaScript value.
        let value = value_to_js(value)?;

        // 3. Let created be ! CreateDataProperty(result, jsKey, jsValue).
        // 4. Assert: created is true.
        result.create_data_property(cx.vm(), &key, value, None, None)?;
    }

    // 3. Return result.
    Ok(Value::from_object(result))
}

/// https://webidl.spec.whatwg.org/#abstract-opdef-converttoint
/// The integer is the result in the bits of a u64, sign-extended for a signed type, which a caller narrows to the type.
fn convert_to_int(
    vm: &Vm,
    value: Value,
    bit_length: u32,
    signed: bool,
    enforce_range: bool,
    clamp: bool,
) -> ThrowCompletionOr<u64> {
    // 1. If bitLength is 64, then:
    //     1. Let upperBound be 2^53 − 1.
    //     2. If signedness is "unsigned", then let lowerBound be 0.
    //     3. Otherwise let lowerBound be −2^53 + 1.
    // 2. Otherwise, if signedness is "unsigned", then:
    //     1. Let lowerBound be 0.
    //     2. Let upperBound be 2^bitLength − 1.
    // 3. Otherwise:
    //     1. Let lowerBound be -2^(bitLength − 1).
    //     2. Let upperBound be 2^(bitLength − 1) − 1.
    let (lower_bound, upper_bound) = if bit_length == 64 {
        (if signed { -MAX_SAFE_INTEGER } else { 0.0 }, MAX_SAFE_INTEGER)
    } else if signed {
        let half = 2f64.powi(i32::try_from(bit_length - 1).expect("an IDL integer type has at most 64 bits"));
        (-half, half - 1.0)
    } else {
        (
            0.0,
            2f64.powi(i32::try_from(bit_length).expect("an IDL integer type has at most 64 bits")) - 1.0,
        )
    };

    // NB: The integer that the steps return, in the bits of a u64.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the integer is within the bounds of the type"
    )]
    let integer_bits = |x: f64| if x < 0.0 { (x as i64) as u64 } else { x as u64 };

    // 4. Let x be ? ToNumber(V).
    // 5. If x is −0, then set x to +0.
    // 6. If the conversion is to an IDL type associated with the [EnforceRange] extended attribute, then:
    if enforce_range {
        return Ok(integer_bits(to_integer_enforcing_range(
            vm,
            value,
            lower_bound,
            upper_bound,
        )?));
    }

    // 7. If x is not NaN and the conversion is to an IDL type associated with the [Clamp] extended attribute, then:
    if clamp {
        return Ok(integer_bits(to_integer_clamping(vm, value, lower_bound, upper_bound)?));
    }

    if bit_length == 64 {
        // 8. to 12. for a bit length of 64.
        let x = to_integer_modulo_two_to_the_64(vm, value)?;
        return Ok(x);
    }

    let x = value.to_double(vm)?;

    // 8. If x is NaN, +0, +∞, or −∞, then return +0.
    if x.is_nan() || x == 0.0 || x.is_infinite() {
        return Ok(0);
    }

    // 9. Set x to IntegerPart(x).
    let x = x.trunc();

    // 10. Set x to x modulo 2^bitLength.
    let two_to_the_bit_length = upper_bound - lower_bound + 1.0;
    let remainder = x % two_to_the_bit_length;
    let x = if remainder < 0.0 {
        remainder + two_to_the_bit_length
    } else {
        remainder
    };

    // 11. If signedness is "signed" and x ≥ 2^(bitLength − 1), then return x − 2^(bitLength).
    if signed && x > upper_bound {
        return Ok(integer_bits(x - two_to_the_bit_length));
    }

    // 12. Otherwise, return x.
    Ok(integer_bits(x))
}
