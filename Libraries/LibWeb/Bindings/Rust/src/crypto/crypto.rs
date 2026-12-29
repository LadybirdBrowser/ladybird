/*
 * Copyright (c) 2021, Idan Horowitz <idan.horowitz@serenityos.org>
 * Copyright (c) 2022, stelar7 <dudedbz@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;
use libjs_rust::api::{
    ArrayBufferOrder, ErrorType, Throw, Trace, TypedArrayKind, Value, Vm, is_typed_array_out_of_bounds,
    make_typed_array_with_buffer_witness_record, typed_array_byte_length,
};
use libweb_rust::crypto::crypto::generate_random_uuid;

use crate::bindings::conversions::{ArrayBufferView, BufferSource};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::crypto::subtle_crypto::SubtleCrypto;
use crate::webidl::quota_exceeded_error;

#[derive(Trace)]
pub(crate) struct Crypto {
    subtle: Ref<SubtleCrypto>,
}

impl Wrappable for Crypto {}

#[allow(
    clippy::unnecessary_wraps,
    reason = "the generated bindings can propagate exceptions from every getter"
)]
impl Crypto {
    pub(crate) fn create(vm: &Vm) -> Ref<Self> {
        allocate(vm, |_| Crypto {
            subtle: allocate(vm, |_| SubtleCrypto),
        })
    }

    pub(crate) fn subtle(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SubtleCrypto>> {
        Ok(self.subtle)
    }

    // https://w3c.github.io/webcrypto/#dfn-Crypto-method-getRandomValues
    pub(crate) fn get_random_values(
        &self,
        cx: &BrandedCallContext<'_>,
        array: ArrayBufferView,
    ) -> WebIdlResult<ArrayBufferView> {
        let array_view = BufferSource::from(array);

        // 1. If array is not an Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, BigInt64Array, or BigUint64Array, then throw a TypeMismatchError and terminate the algorithm.
        let type_mismatch_error = || {
            Exception::dom(
                "TypeMismatchError",
                "array must be one of Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, BigInt64Array, or BigUint64Array",
            )
        };
        let ArrayBufferView::TypedArray(typed_array) = array else {
            return Err(type_mismatch_error());
        };

        use TypedArrayKind::{
            BigInt64Array, BigUint64Array, Int8Array, Int16Array, Int32Array, Uint8Array, Uint8ClampedArray,
            Uint16Array, Uint32Array,
        };
        if !matches!(
            typed_array.kind(),
            Int8Array
                | Uint8Array
                | Uint8ClampedArray
                | Int16Array
                | Uint16Array
                | Int32Array
                | Uint32Array
                | BigInt64Array
                | BigUint64Array
        ) {
            return Err(type_mismatch_error());
        }

        let typed_array_record = make_typed_array_with_buffer_witness_record(&typed_array, ArrayBufferOrder::SeqCst);

        // IMPLEMENTATION DEFINED: If the viewed array buffer is out-of-bounds, throw a InvalidStateError and terminate the algorithm.
        if is_typed_array_out_of_bounds(&typed_array_record) {
            return Err(Exception::Dom(
                "InvalidStateError",
                ErrorType::BufferOutOfBounds.message(&[&"TypedArray"]),
            ));
        }

        // 2. Let byteLength be the byte length of array.
        // 3. If byteLength is greater than 65536, throw a QuotaExceededError and terminate the algorithm.
        if typed_array_byte_length(&typed_array_record) > 65536 {
            let message = Utf16String::from_ascii(b"array's byteLength may not be greater than 65536");
            return Err(Throw::new(Value::from_object(quota_exceeded_error::create(cx.realm(), message))).into());
        }

        // 4. Let bytes be a byte sequence of length byteLength.
        let extent = array_view.extent();
        let mut random_bytes = vec![0; extent.byte_length];
        // 5. Fill bytes with cryptographically secure random bytes.
        libcrypto_rust::fill_with_random(&mut random_bytes).expect("OpenSSL produces random bytes");
        // 6. Write bytes into array.
        extent.buffer.overwrite(extent.byte_offset, &random_bytes);

        // 7. Return array.
        Ok(array)
    }

    // https://w3c.github.io/webcrypto/#dfn-Crypto-method-randomUUID
    pub(crate) fn random_uuid(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(generate_random_uuid())
    }
}
