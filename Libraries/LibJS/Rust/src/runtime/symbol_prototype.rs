/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::checked_js_string_length_sum;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::define_prototype;
use crate::runtime::property_attributes::Attribute;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{getter, intrinsic, method, static_property_table, string};
use crate::runtime::symbol::Symbol;
use crate::runtime::symbol_object::SymbolObject;
use crate::utf16::Utf16View;

/// %Symbol.prototype.toString%.
pub(crate) static TO_STRING_FUNCTION: RawNativeFunctionPointer = raw_native!(SymbolPrototype::to_string);

define_prototype!(SymbolPrototype);

impl SymbolPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("toString", TO_STRING_FUNCTION, 0),
                method("valueOf", raw_native!(SymbolPrototype::value_of), 0),
                getter("description", raw_native!(SymbolPrototype::description_getter)),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().symbol_constructor(vm))
                }),
                method("@@toPrimitive", raw_native!(SymbolPrototype::symbol_to_primitive), 1)
                    .with_attributes(Attribute::CONFIGURABLE),
                // 20.4.3.6 Symbol.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-symbol.prototype-@@tostringtag
                string("@@toStringTag", "Symbol"),
            ]),
        );
    }

    // 20.4.3.2 get Symbol.prototype.description, https://tc39.es/ecma262/#sec-symbol.prototype.description
    fn description_getter(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let s be the this value.
        // 2. Let sym be ? thisSymbolValue(s).
        let symbol = this_symbol_value(vm, vm.this_value())?;

        // 3. Return sym.[[Description]].
        let description = symbol.description().cloned();
        Ok(description.map_or(Value::UNDEFINED, |description| {
            Value::from_utf16_string(vm, description)
        }))
    }

    // 20.4.3.3 Symbol.prototype.toString ( ), https://tc39.es/ecma262/#sec-symbol.prototype.tostring
    fn to_string(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let sym be ? thisSymbolValue(this value).
        let symbol = this_symbol_value(vm, vm.this_value())?;

        // 2. Return SymbolDescriptiveString(sym).
        Self::descriptive_string(vm, symbol)
    }

    /// SymbolDescriptiveString(symbol), as a string value.
    pub(crate) fn descriptive_string(vm: &Vm, symbol: Gc<Symbol>) -> ThrowCompletionOr<Value> {
        if let Some(description) = symbol.description() {
            checked_js_string_length_sum(
                vm,
                Utf16View::of_string(description).length_in_code_units(),
                "Symbol()".len(),
                ErrorType::StringSizeMustNotOverflow,
            )?;
        }
        Ok(Value::from_utf16_string(vm, symbol.descriptive_string()))
    }

    // 20.4.3.4 Symbol.prototype.valueOf ( ), https://tc39.es/ecma262/#sec-symbol.prototype.valueof
    fn value_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Return ? thisSymbolValue(this value).
        Ok(Value::from_symbol(this_symbol_value(vm, vm.this_value())?))
    }

    // 20.4.3.5 Symbol.prototype [ @@toPrimitive ] ( hint ), https://tc39.es/ecma262/#sec-symbol.prototype-@@toprimitive
    fn symbol_to_primitive(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Return ? thisSymbolValue(this value).
        // NOTE: The argument is ignored.
        Ok(Value::from_symbol(this_symbol_value(vm, vm.this_value())?))
    }
}

// thisSymbolValue ( value ), https://tc39.es/ecma262/#thissymbolvalue
fn this_symbol_value(vm: &Vm, value: Value) -> ThrowCompletionOr<Gc<Symbol>> {
    // 1. If value is a Symbol, return value.
    if value.is_symbol() {
        return Ok(value.as_symbol());
    }

    // 2. If value is an Object and value has a [[SymbolData]] internal slot, then
    if value.is_object()
        && let Some(symbol) = value.as_object().downcast::<SymbolObject>()
    {
        // a. Let s be value.[[SymbolData]].
        // b. Assert: s is a Symbol.
        // c. Return s.
        return Ok(symbol.primitive_symbol());
    }

    // 3. Throw a TypeError exception.
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"Symbol"])
}
