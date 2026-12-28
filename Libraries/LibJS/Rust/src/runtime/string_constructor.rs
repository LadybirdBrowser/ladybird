/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;
use libjs_abi::Builtin;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{
    checked_js_string_length_sum, get_prototype_from_constructor, length_of_array_like,
};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::native_function::{NativeFunction, define_native_function_class, raw_native};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::string_object::StringObject;
use crate::runtime::symbol_prototype::SymbolPrototype;
use crate::runtime::value::PreferredType;
use crate::utf16::{Utf16StringBuilder, Utf16View};

#[repr(C)]
#[derive(Trace)]
pub struct StringConstructor {
    base: NativeFunction,
}

define_native_function_class!(
    StringConstructor,
    initialize: StringConstructor::initialize,
    call: StringConstructor::call,
    construct: StringConstructor::construct
);

impl StringConstructor {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<StringConstructor> {
        realm.create_object(vm, |_| StringConstructor {
            base: NativeFunction::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                realm.function_prototype(),
                Some(NAMES.String.as_string().clone()),
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;

        // 22.1.2.3 String.prototype, https://tc39.es/ecma262/#sec-string.prototype
        object.define_direct_property(
            vm,
            &names.prototype,
            Value::from_object(realm.intrinsics().string_prototype(vm)),
            PropertyAttributes::new(0),
        );

        let attributes = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        object.define_native_function(
            vm,
            realm,
            &names.raw,
            raw_native!(StringConstructor::raw),
            1,
            attributes,
            None,
        );
        object.define_native_function(
            vm,
            realm,
            &names.fromCharCode,
            raw_native!(StringConstructor::from_char_code),
            1,
            attributes,
            Some(Builtin::StringFromCharCode),
        );
        object.define_native_function(
            vm,
            realm,
            &names.fromCodePoint,
            raw_native!(StringConstructor::from_code_point),
            1,
            attributes,
            Some(Builtin::StringFromCodePoint),
        );

        object.define_direct_property(
            vm,
            &names.length,
            Value::from_i32(1),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    // 22.1.1.1 String ( value ), https://tc39.es/ecma262/#sec-string-constructor-string-value
    fn call(_: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        let value = vm.argument(0);

        // 1. If value is not present, let s be the empty String.
        if vm.argument_count() == 0 {
            return Ok(Value::from_string(vm.empty_string()));
        }

        // 2. Else,
        // a. If NewTarget is undefined and value is a Symbol, return SymbolDescriptiveString(value).
        if value.is_symbol() {
            return SymbolPrototype::descriptive_string(vm, value.as_symbol());
        }

        // b. Let s be ? ToString(value).
        // 3. If NewTarget is undefined, return s.
        Ok(Value::from_string(value.to_primitive_string(vm)?))
    }

    // 22.1.1.1 String ( value ), https://tc39.es/ecma262/#sec-string-constructor-string-value
    fn construct(_: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        let realm = vm.current_realm().expect("a constructor runs in a realm");
        let value = vm.argument(0);

        // 1. If value is not present, let s be the empty String.
        let primitive_string = if vm.argument_count() == 0 {
            vm.empty_string()
        }
        // 2. Else,
        else {
            // b. Let s be ? ToString(value).
            value.to_primitive_string(vm)?
        };

        Self::create_string_object(vm, realm, primitive_string, new_target)
    }

    /// Step 4 of `new String(value)`, for the string `s` and NewTarget, in the realm of the constructor.
    pub(crate) fn create_string_object(
        vm: &Vm,
        realm: Gc<Realm>,
        primitive_string: Gc<PrimitiveString>,
        new_target: Gc<FunctionObject>,
    ) -> ThrowCompletionOr<Gc<Object>> {
        // 4. Return StringCreate(s, ? GetPrototypeFromConstructor(NewTarget, "%String.prototype%")).
        let prototype = get_prototype_from_constructor(vm, new_target, Intrinsics::string_prototype)?;
        Ok(StringObject::create(vm, realm, primitive_string, prototype).upcast())
    }

    // 22.1.2.1 String.fromCharCode ( ...codeUnits ), https://tc39.es/ecma262/#sec-string.fromcharcode
    fn from_char_code(vm: &Vm) -> ThrowCompletionOr<Value> {
        if vm.argument_count() == 1 {
            return from_char_code_impl(vm, vm.argument(0));
        }

        // 1. Let result be the empty String.
        let mut builder = Utf16StringBuilder::with_capacity(vm.argument_count());

        // 2. For each element next of codeUnits, do
        for i in 0..vm.argument_count() {
            // a. Let nextCU be the code unit whose numeric value is ℝ(? ToUint16(next)).
            let next_code_unit = vm.argument(i).to_u16(vm)?;

            // b. Set result to the string-concatenation of result and nextCU.
            builder.append_code_unit(next_code_unit);
        }

        // 3. Return result.
        Ok(Value::from_string(PrimitiveString::create(
            vm,
            builder.into_utf16_string(),
        )))
    }

    // 22.1.2.2 String.fromCodePoint ( ...codePoints ), https://tc39.es/ecma262/#sec-string.fromcodepoint
    fn from_code_point(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let result be the empty String.
        // NOTE: This will be an under-estimate if any code point is > 0xffff.
        let mut builder = Utf16StringBuilder::with_capacity(vm.argument_count());

        // 2. For each element next of codePoints, do
        for i in 0..vm.argument_count() {
            // a. Let nextCP be ? ToNumber(next).
            let next_code_point = vm.argument(i).to_number(vm)?;

            // b. If IsIntegralNumber(nextCP) is false, throw a RangeError exception.
            if !next_code_point.is_integral_number() {
                return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidCodePoint, &[&next_code_point]);
            }

            // c. If ℝ(nextCP) < 0 or ℝ(nextCP) > 0x10FFFF, throw a RangeError exception.
            let code_point = next_code_point.as_f64();
            if !(0.0..=f64::from(0x10FFFF)).contains(&code_point) {
                return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidCodePoint, &[&next_code_point]);
            }

            // d. Set result to the string-concatenation of result and UTF16EncodeCodePoint(ℝ(nextCP)).
            builder.append_code_point(code_point as u32);
        }

        // 3. Assert: If codePoints is empty, then result is the empty String.
        if vm.argument_count() == 0 {
            assert!(builder.is_empty());
        }

        // 4. Return result.
        Ok(Value::from_string(PrimitiveString::create(
            vm,
            builder.into_utf16_string(),
        )))
    }

    // 22.1.2.4 String.raw ( template, ...substitutions ), https://tc39.es/ecma262/#sec-string.raw
    fn raw(vm: &Vm) -> ThrowCompletionOr<Value> {
        let template = vm.argument(0);

        // 1. Let substitutionCount be the number of elements in substitutions.
        let substitution_count = vm.argument_count().saturating_sub(1);

        // 2. Let cooked be ? ToObject(template).
        let cooked = template.to_object(vm)?;

        // 3. Let literals be ? ToObject(? Get(cooked, "raw")).
        let literals = cooked.get(vm, &NAMES.raw)?.to_object(vm)?;

        // 4. Let literalCount be ? LengthOfArrayLike(literals).
        let literal_count = length_of_array_like(vm, &literals)?;

        // 5. If literalCount ≤ 0, return the empty String.
        if literal_count == 0 {
            return Ok(Value::from_string(vm.empty_string()));
        }

        // 6. Let R be the empty String.
        let mut builder = Utf16StringBuilder::new();

        let mut length = 0;
        let mut pending_undefined = 0;
        let mut append = |value: Value| -> ThrowCompletionOr<()> {
            let primitive = value.to_primitive(vm, PreferredType::String)?;
            // A sparse array-like object can contribute a whole string's worth of missing properties.
            if primitive.is_undefined() {
                length =
                    checked_js_string_length_sum(vm, length, "undefined".len(), ErrorType::StringSizeMustNotOverflow)?;
                pending_undefined += 1;
                return Ok(());
            }

            let part = primitive.to_primitive_string(vm)?;
            length = checked_js_string_length_sum(
                vm,
                length,
                part.length_in_utf16_code_units(),
                ErrorType::StringSizeMustNotOverflow,
            )?;
            if pending_undefined != 0 {
                builder.append_repeated(Utf16View::Ascii(b"undefined"), pending_undefined);
                pending_undefined = 0;
            }
            builder.append(part.utf16_string_view());
            Ok(())
        };

        // 7. Let nextIndex be 0.
        // 8. Repeat,
        for i in 0..literal_count {
            // a. Let nextLiteralVal be ? Get(literals, ! ToString(𝔽(nextIndex))).
            let next_literal_value = literals.get(vm, &PropertyKey::from_number(i))?;

            // b. Let nextLiteral be ? ToString(nextLiteralVal).
            // c. Set R to the string-concatenation of R and nextLiteral.
            append(next_literal_value)?;

            // d. If nextIndex + 1 = literalCount, return R.
            if i + 1 == literal_count {
                break;
            }

            // e. If nextIndex < substitutionCount, then
            if i < substitution_count as u64 {
                // i. Let nextSubVal be substitutions[nextIndex].
                let next_substitution_value = vm.argument(i as usize + 1);

                // ii. Let nextSub be ? ToString(nextSubVal).
                // iii. Set R to the string-concatenation of R and nextSub.
                append(next_substitution_value)?;
            }

            // f. Set nextIndex to nextIndex + 1.
        }
        if pending_undefined != 0 {
            builder.append_repeated(Utf16View::Ascii(b"undefined"), pending_undefined);
        }
        Ok(Value::from_string(PrimitiveString::create(
            vm,
            builder.into_utf16_string(),
        )))
    }
}

// 22.1.2.1 String.fromCharCode ( ...codeUnits ), https://tc39.es/ecma262/#sec-string.fromcharcode
fn from_char_code_impl(vm: &Vm, code_unit: Value) -> ThrowCompletionOr<Value> {
    let value = code_unit.to_u16(vm)?;
    Ok(Value::from_string(PrimitiveString::create_from_utf16_view(
        vm,
        Utf16View::Utf16(&[value]),
    )))
}
