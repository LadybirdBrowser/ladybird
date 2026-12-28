/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::SYMBOL_SPECIES_GETTER;
use crate::runtime::array_buffer::{allocate_shared_array_buffer, get_array_buffer_max_byte_length_option};
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::{ErrorKind, RangeError};
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::native_function::{NativeFunction, define_constructor};
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{getter, length, prototype, static_property_table, string};

define_constructor!(SharedArrayBufferConstructor, SharedArrayBuffer, requires_new: "SharedArrayBuffer");

impl SharedArrayBufferConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 25.2.4.1 SharedArrayBuffer.prototype, https://tc39.es/ecma262/#sec-sharedarraybuffer.prototype
                prototype(|vm, realm| { Value::from_object(realm.intrinsics().shared_array_buffer_prototype(vm)) }),
                // 25.2.5.7 SharedArrayBuffer.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-sharedarraybuffer.prototype.toString
                getter("@@species", SYMBOL_SPECIES_GETTER),
                length(1),
                string("name", "SharedArrayBuffer"),
            ]),
        );
    }

    // 25.2.3.1 SharedArrayBuffer ( length [ , options ] ), https://tc39.es/ecma262/#sec-sharedarraybuffer-length
    fn construct(_: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        // NB: The call() of define_constructor! does this.

        let length = vm.argument(0);
        let options = vm.argument(1);

        // 2. Let byteLength be ? ToIndex(length).
        let byte_length = match length.to_index(vm) {
            Ok(byte_length) => byte_length,
            Err(error) => {
                if error.value().is_object() && error.value().as_object().is::<RangeError>() {
                    // Re-throw more specific RangeError
                    return vm.throw_completion(
                        ErrorKind::RangeError,
                        ErrorType::InvalidLength,
                        &[&"shared array buffer"],
                    );
                }
                return Err(error);
            }
        };

        // 3. Let requestedMaxByteLength be ? GetArrayBufferMaxByteLengthOption(options).
        let requested_max_byte_length = get_array_buffer_max_byte_length_option(vm, options)?;

        // 4. Return ? AllocateSharedArrayBuffer(NewTarget, byteLength, requestedMaxByteLength).
        Ok(allocate_shared_array_buffer(vm, new_target, byte_length as usize, requested_max_byte_length)?.upcast())
    }
}
