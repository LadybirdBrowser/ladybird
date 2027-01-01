/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::mem::MaybeUninit;

use ak::base64::{self, Alphabet, LastChunkHandling};
use ak::{Utf16String, Utf16StringUnits};

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{checked_js_string_length_product, get_options_object, max_js_string_length};
use crate::runtime::array_buffer::{ArrayBuffer, Shared};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::typed_array::{Kind, TypedArrayBase, Uint8Array};
use crate::utf16::Utf16View;

/// The Uint8Array constructor's functions.
pub struct Uint8ArrayConstructorHelpers;

/// The functions of %Uint8Array.prototype%.
pub struct Uint8ArrayPrototypeHelpers;

struct DecodeResult {
    read: usize,
    written: usize,
    error: Option<String>,
}

impl Uint8ArrayConstructorHelpers {
    // 23.3.1.1 Uint8Array.fromBase64 ( string [ , options ] ), https://tc39.es/ecma262/#sec-uint8array.frombase64
    pub(super) fn from_base64(vm: &Vm) -> ThrowCompletionOr<Value> {
        decode_base64(vm, None)
    }

    // 23.3.1.2 Uint8Array.fromHex ( string ), https://tc39.es/ecma262/#sec-uint8array.fromhex
    pub(super) fn from_hex(vm: &Vm) -> ThrowCompletionOr<Value> {
        decode_hex(vm, None)
    }
}

fn decode_base64(vm: &Vm, into: Option<Gc<TypedArrayBase>>) -> ThrowCompletionOr<Value> {
    let string = vm.argument(0);
    if !string.is_string() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAString, &[&string]);
    }

    // NB: Reading options can detach or resize the destination, so do it before checking its length.
    let (alphabet, last_chunk_handling) = base64_decode_options(vm, vm.argument(1))?;
    let string = string.as_string().utf16_string();
    let input = ak::Utf16View::from(string.as_units());
    decode_bytes(vm, into, base64::decoded_capacity(input), |output| {
        let result = base64::decode_into(input, output, alphabet, last_chunk_handling);
        DecodeResult {
            read: result.read,
            written: result.written,
            error: result.error.map(|error| error.to_string()),
        }
    })
}

fn decode_hex(vm: &Vm, into: Option<Gc<TypedArrayBase>>) -> ThrowCompletionOr<Value> {
    let string = vm.argument(0);
    if !string.is_string() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAString, &[&string]);
    }

    let string = string.as_string().utf16_string();
    let input = string.as_units();
    // NB: Don't allocate space for a result if we already know the length is invalid.
    let capacity = if input.len().is_multiple_of(2) {
        input.len() / 2
    } else {
        0
    };
    decode_bytes(vm, into, capacity, |output| from_hex(input, output))
}

fn base64_decode_options(vm: &Vm, options: Value) -> ThrowCompletionOr<(Alphabet, LastChunkHandling)> {
    // OPTIMIZATION: Avoid allocating an empty options object if none was provided.
    if options.is_undefined() {
        return Ok((Alphabet::Standard, LastChunkHandling::Loose));
    }
    // Let opts be ? GetOptionsObject(options).
    let options = get_options_object(vm, options)?;
    Ok((parse_alphabet(vm, &options)?, parse_last_chunk_handling(vm, &options)?))
}

fn parse_alphabet(vm: &Vm, options: &Object) -> ThrowCompletionOr<Alphabet> {
    // Let alphabet be ? Get(opts, "alphabet").
    let alphabet = options.get(vm, &NAMES.alphabet)?;

    // If alphabet is undefined, set alphabet to "base64".
    if alphabet.is_undefined() {
        return Ok(Alphabet::Standard);
    }

    // If alphabet is neither "base64" nor "base64url", throw a TypeError exception.
    if alphabet.is_string() {
        let string = alphabet.as_string().utf16_string();
        if Utf16View::of_string(&string) == "base64" {
            return Ok(Alphabet::Standard);
        }
        if Utf16View::of_string(&string) == "base64url" {
            return Ok(Alphabet::Url);
        }
    }

    vm.throw_completion(
        ErrorKind::TypeError,
        ErrorType::OptionIsNotValidValue,
        &[&alphabet, &"alphabet"],
    )
}

fn parse_last_chunk_handling(vm: &Vm, options: &Object) -> ThrowCompletionOr<LastChunkHandling> {
    // Let lastChunkHandling be ? Get(opts, "lastChunkHandling").
    let last_chunk_handling = options.get(vm, &NAMES.lastChunkHandling)?;

    // If lastChunkHandling is undefined, set lastChunkHandling to "loose".
    if last_chunk_handling.is_undefined() {
        return Ok(LastChunkHandling::Loose);
    }

    // If lastChunkHandling is not one of "loose", "strict", or "stop-before-partial", throw a TypeError exception.
    if last_chunk_handling.is_string() {
        let string = last_chunk_handling.as_string().utf16_string();
        let view = Utf16View::of_string(&string);
        if view == "loose" {
            return Ok(LastChunkHandling::Loose);
        }
        if view == "strict" {
            return Ok(LastChunkHandling::Strict);
        }
        if view == "stop-before-partial" {
            return Ok(LastChunkHandling::StopBeforePartial);
        }
    }

    vm.throw_completion(
        ErrorKind::TypeError,
        ErrorType::OptionIsNotValidValue,
        &[&last_chunk_handling, &"lastChunkHandling"],
    )
}

impl Uint8ArrayPrototypeHelpers {
    // 23.3.2.1 Uint8Array.prototype.setFromBase64 ( string [ , options ] ), https://tc39.es/ecma262/#sec-uint8array.prototype.setfrombase64
    pub(super) fn set_from_base64(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let into be the this value.
        // 2. Perform ? ValidateUint8Array(into).
        decode_base64(vm, Some(validate_uint8_array(vm)?))
    }

    // 23.3.2.2 Uint8Array.prototype.setFromHex ( string ), https://tc39.es/ecma262/#sec-uint8array.prototype.setfromhex
    pub(super) fn set_from_hex(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let into be the this value.
        // 2. Perform ? ValidateUint8Array(into).
        decode_hex(vm, Some(validate_uint8_array(vm)?))
    }

    // 23.3.2.3 Uint8Array.prototype.toBase64 ( [ options ] ), https://tc39.es/ecma262/#sec-uint8array.prototype.tobase64
    pub(super) fn to_base64(vm: &Vm) -> ThrowCompletionOr<Value> {
        let options_value = vm.argument(0);

        // 1. Let O be the this value.
        // 2. Perform ? ValidateUint8Array(O).
        let typed_array = validate_uint8_array(vm)?;

        // OPTIMIZATION: Avoid allocating an empty options object if none was provided.
        let mut alphabet = Alphabet::Standard;
        let mut omit_padding = false;
        if !options_value.is_undefined() {
            // 3. Let opts be ? GetOptionsObject(options).
            let options = get_options_object(vm, options_value)?;

            // 4. Let alphabet be ? Get(opts, "alphabet").
            // 5. If alphabet is undefined, set alphabet to "base64".
            // 6. If alphabet is neither "base64" nor "base64url", throw a TypeError exception.
            alphabet = parse_alphabet(vm, &options)?;

            // 7. Let omitPadding be ToBoolean(? Get(opts, "omitPadding")).
            omit_padding = options.get(vm, &NAMES.omitPadding)?.to_boolean();
        }

        // 8. Let toEncode be ? GetUint8ArrayBytes(O).
        let length = typed_array.validated_length(vm)?;

        // NB: Reject a result too long for a string before copying or encoding any bytes.
        if base64::encoded_length(length, omit_padding).is_none_or(|length| length > max_js_string_length()) {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::StringSizeMustNotOverflow, &[]);
        }

        // 9. If alphabet is "base64", then
        //     a. Let outAscii be the sequence of code points which results from encoding toEncode according to the base64
        //        encoding specified in section 4 of RFC 4648. Padding is included if and only if omitPadding is false.
        // 10. Else,
        //     a. Assert: alphabet is "base64url".
        //     b. Let outAscii be the sequence of code points which results from encoding toEncode according to the base64url
        //        encoding specified in section 5 of RFC 4648. Padding is included if and only if omitPadding is false.
        let out_ascii = encode_bytes(&typed_array, length, |bytes| {
            base64::encode(bytes, alphabet, omit_padding)
        });

        // 11. Return CodePointsToString(outAscii).
        Ok(Value::from_utf16_string(vm, out_ascii))
    }

    // 23.3.2.4 Uint8Array.prototype.toHex ( ), https://tc39.es/ecma262/#sec-uint8array.prototype.tohex
    pub(super) fn to_hex(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be the this value.
        // 2. Perform ? ValidateUint8Array(O).
        let typed_array = validate_uint8_array(vm)?;

        // 3. Let toEncode be ? GetUint8ArrayBytes(O).
        let length = typed_array.validated_length(vm)?;

        // NB: Every byte becomes 2 characters. Reject a result too long for a string before copying or encoding any bytes.
        let out_length = checked_js_string_length_product(vm, length, 2, ErrorType::StringSizeMustNotOverflow)?;

        // OPTIMIZATION: Write both digits of each byte directly into the result.
        let out = encode_bytes(&typed_array, length, |bytes| {
            Utf16String::from_ascii_with(out_length, |output| {
                let digit = |n: u8| n + if n < 10 { b'0' } else { b'a' - 10 };
                for (pair, &byte) in output.as_chunks_mut::<2>().0.iter_mut().zip(bytes) {
                    *pair = [digit(byte >> 4), digit(byte & 0xf)];
                }
            })
        });

        // 6. Return out.
        Ok(Value::from_utf16_string(vm, out))
    }
}

// 23.3.3.1 ValidateUint8Array ( ta ), https://tc39.es/ecma262/#sec-validateuint8array
fn validate_uint8_array(vm: &Vm) -> ThrowCompletionOr<Gc<TypedArrayBase>> {
    let this_object = vm.this_value().to_object(vm)?;

    // 1. Perform ? RequireInternalSlot(ta, [[TypedArrayName]]).
    if !this_object.is_typed_array() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"Uint8Array"]);
    }

    let typed_array = this_object
        .downcast::<TypedArrayBase>()
        .expect("an object with the typed array flag is a typed array");

    // 2. If ta.[[TypedArrayName]] is not "Uint8Array", throw a TypeError exception.
    if typed_array.kind() != Kind::Uint8Array {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"Uint8Array"]);
    }

    // 3. Return UNUSED.
    Ok(typed_array)
}

// 23.3.3.2 GetUint8ArrayBytes ( ta ), https://tc39.es/ecma262/#sec-getuint8arraybytes
fn encode_bytes(array: &TypedArrayBase, length: usize, encode: impl FnOnce(&[u8]) -> Utf16String) -> Utf16String {
    let buffer = array.viewed_array_buffer();
    let offset = array.byte_offset();
    if buffer.is_shared_array_buffer() || buffer.is_external() {
        return encode(&buffer.copy_to_byte_buffer(offset, length));
    }

    buffer.with_data_block(|block| {
        // SAFETY: The checked range stays live and cannot change while the encoder runs.
        encode(unsafe { &*block.unshared_bytes(offset, 1, length) })
    })
}

// 23.3.3.3 SetUint8ArrayBytes ( into, bytes ), https://tc39.es/ecma262/#sec-setuint8arraybytes
fn decode_bytes(
    vm: &Vm,
    into: Option<Gc<TypedArrayBase>>,
    capacity: usize,
    decode: impl FnOnce(&mut [MaybeUninit<u8>]) -> DecodeResult,
) -> ThrowCompletionOr<Value> {
    // OPTIMIZATION: Decode into the backing store of the new array and discard it on error.
    let Some(into) = into else {
        let realm = vm.current_realm().expect("a builtin runs in a realm");
        let buffer = ArrayBuffer::try_create_written_prefix(vm, realm, capacity, Shared::No, |output| {
            let result = decode(output);
            if let Some(error) = result.error {
                return vm.throw_completion_with_message(ErrorKind::SyntaxError, error);
            }
            Ok(result.written)
        })?;
        let array = Uint8Array::create_on_buffer(vm, realm, buffer.byte_length(), buffer);
        return Ok(Value::from_object(array));
    };

    // NB: An existing array must receive the valid prefix even on a syntax error.
    let length = into.validated_length(vm)?;
    let offset = into.byte_offset();
    let buffer = into.viewed_array_buffer();
    let result = if buffer.is_shared_array_buffer() || buffer.is_external() {
        let capacity = length.min(capacity);
        let mut bytes = Vec::with_capacity(capacity);
        let result = decode(&mut bytes.spare_capacity_mut()[..capacity]);
        // SAFETY: The decoder initialized the complete chunks before any error.
        buffer.overwrite(offset, unsafe {
            bytes.spare_capacity_mut()[..result.written].assume_init_ref()
        });
        result
    } else {
        buffer.with_data_block(|block| {
            let output = block.unshared_bytes(offset, 1, length) as *mut [MaybeUninit<u8>];
            // SAFETY: Decoding cannot run script and only writes initialized bytes.
            decode(unsafe { &mut *output })
        })
    };
    if let Some(error) = result.error {
        return vm.throw_completion_with_message(ErrorKind::SyntaxError, error);
    }
    Ok(set_from_result(vm, result.read, result.written))
}

fn set_from_result(vm: &Vm, read: usize, written: usize) -> Value {
    let realm = vm.current_realm().expect("a builtin runs in a realm");

    // 14. Let resultObject be OrdinaryObjectCreate(%Object.prototype%).
    let result_object = Object::create(vm, realm, Some(realm.object_prototype()));

    // 15. Perform ! CreateDataPropertyOrThrow(resultObject, "read", 𝔽(result.[[Read]])).
    result_object
        .create_data_property(vm, &NAMES.read, Value::from_f64(read as f64), None, None)
        .must();

    // 16. Perform ! CreateDataPropertyOrThrow(resultObject, "written", 𝔽(written)).
    result_object
        .create_data_property(vm, &NAMES.written, Value::from_f64(written as f64), None, None)
        .must();

    // 17. Return resultObject.
    Value::from_object(result_object)
}

// 23.3.3.8 FromHex ( string [ , maxLength ] ), https://tc39.es/ecma262/#sec-fromhex
fn from_hex(input: Utf16StringUnits<'_>, output: &mut [MaybeUninit<u8>]) -> DecodeResult {
    fn hex_digit(unit: u16) -> u8 {
        let byte = u8::try_from(unit).unwrap_or(0xff);
        match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => 0xff,
        }
    }

    fn hex_byte<T: Copy + Into<u16>>([high, low]: [T; 2]) -> (u8, bool) {
        let high = hex_digit(high.into());
        let low = hex_digit(low.into());
        (high << 4 | low, (high | low) < 16)
    }

    fn decode<T: Copy + Into<u16>>(input: &[T], output: &mut [MaybeUninit<u8>]) -> usize {
        let pairs = input.as_chunks::<2>().0;
        let mut written = 0;

        // OPTIMIZATION: Validate a chunk of pairs together so the compiler can
        //               vectorize both the conversion and the validity check.
        const CHUNK_SIZE: usize = 32;
        for (input, chunk) in pairs
            .as_chunks::<CHUNK_SIZE>()
            .0
            .iter()
            .zip(output.as_chunks_mut::<CHUNK_SIZE>().0)
        {
            let mut valid = true;
            let mut decoded = [0; CHUNK_SIZE];
            for (&pair, slot) in input.iter().zip(&mut decoded) {
                let (byte, is_hex) = hex_byte(pair);
                valid &= is_hex;
                *slot = byte;
            }
            if !valid {
                break;
            }
            chunk.write_copy_of_slice(&decoded);
            written += CHUNK_SIZE;
        }

        // NB: Decode the tail or the first invalid chunk one pair at a time
        //     so setFromHex also writes the valid prefix of that chunk.
        for (&pair, byte) in pairs[written..].iter().zip(&mut output[written..]) {
            let (value, valid) = hex_byte(pair);
            if !valid {
                break;
            }
            byte.write(value);
            written += 1;
        }
        written
    }

    // NB: Odd length is an error even when the destination is already full.
    if !input.len().is_multiple_of(2) {
        return DecodeResult {
            read: 0,
            written: 0,
            error: Some("Hex string must have an even length".to_string()),
        };
    }

    let count = output.len().min(input.len() / 2);
    let written = match input {
        Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => decode(bytes, output),
        Utf16StringUnits::Utf16(units) => decode(units, output),
    };
    DecodeResult {
        read: written * 2,
        written,
        error: (written < count).then(|| "Hex string must only contain hex characters".to_string()),
    }
}
