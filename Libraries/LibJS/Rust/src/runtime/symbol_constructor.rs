/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::native_function::{NativeFunction, define_constructor, raw_native};
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{intrinsic, length, method, prototype, static_property_table, string};
use crate::runtime::symbol::{Kind, Symbol};

define_constructor!(SymbolConstructor, Symbol);

impl SymbolConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 20.4.2.9 Symbol.prototype, https://tc39.es/ecma262/#sec-symbol.prototype
                prototype(|vm, realm| { Value::from_object(realm.intrinsics().symbol_prototype(vm)) }),
                method("for", raw_native!(SymbolConstructor::for_), 1),
                method("keyFor", raw_native!(SymbolConstructor::key_for), 1),
                intrinsic("asyncDispose", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().async_dispose)
                })
                .with_attributes(0),
                intrinsic("asyncIterator", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().async_iterator)
                })
                .with_attributes(0),
                intrinsic("dispose", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().dispose)
                })
                .with_attributes(0),
                intrinsic("hasInstance", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().has_instance)
                })
                .with_attributes(0),
                intrinsic("isConcatSpreadable", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().is_concat_spreadable)
                })
                .with_attributes(0),
                intrinsic("iterator", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().iterator)
                })
                .with_attributes(0),
                intrinsic("match", |vm, _| { Value::from_symbol(vm.well_known_symbols().match_) }).with_attributes(0),
                intrinsic("matchAll", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().match_all)
                })
                .with_attributes(0),
                intrinsic("replace", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().replace)
                })
                .with_attributes(0),
                intrinsic("replaceAll", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().replace_all)
                })
                .with_attributes(0),
                intrinsic("search", |vm, _| { Value::from_symbol(vm.well_known_symbols().search) }).with_attributes(0),
                intrinsic("species", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().species)
                })
                .with_attributes(0),
                intrinsic("split", |vm, _| { Value::from_symbol(vm.well_known_symbols().split) }).with_attributes(0),
                intrinsic("toPrimitive", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().to_primitive)
                })
                .with_attributes(0),
                intrinsic("toStringTag", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().to_string_tag)
                })
                .with_attributes(0),
                intrinsic("unscopables", |vm, _| {
                    Value::from_symbol(vm.well_known_symbols().unscopables)
                })
                .with_attributes(0),
                length(0),
                string("name", "Symbol"),
            ]),
        );
    }

    // 20.4.1.1 Symbol ( [ description ] ), https://tc39.es/ecma262/#sec-symbol-description
    fn call(_: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        let description = vm.argument(0);

        // 2. If description is undefined, let descString be undefined.
        // 3. Else, let descString be ? ToString(description).
        let description_string = if description.is_undefined() {
            None
        } else {
            Some(description.to_utf16_string(vm)?)
        };

        // 4. Return a new Symbol whose [[Description]] is descString.
        Ok(Self::create_symbol(vm, description_string))
    }

    /// A new Symbol whose [[Description]] is `description`.
    pub(crate) fn create_symbol(vm: &Vm, description: Option<Utf16String>) -> Value {
        Value::from_symbol(Symbol::create(vm, description, Kind::Unique))
    }

    // 20.4.1.1 Symbol ( [ description ] ), https://tc39.es/ecma262/#sec-symbol-description
    fn construct(_: &NativeFunction, vm: &Vm, _: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. If NewTarget is not undefined, throw a TypeError exception.
        vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&"Symbol"])
    }

    // 20.4.2.2 Symbol.for ( key ), https://tc39.es/ecma262/#sec-symbol.for
    fn for_(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let stringKey be ? ToString(key).
        let string_key = vm.argument(0).to_primitive_string(vm)?.fly_string(vm);

        // 2. For each element e of the GlobalSymbolRegistry List, do
        let global_symbol_registry = vm.global_symbol_registry();
        let result = global_symbol_registry.get(&string_key);
        if let Some(symbol) = result {
            // a. If SameValue(e.[[Key]], stringKey) is true, return e.[[Symbol]].
            return Ok(Value::from_symbol(symbol));
        }

        // 3. Assert: GlobalSymbolRegistry does not currently contain an entry for stringKey.

        // 4. Let newSymbol be a new unique Symbol value whose [[Description]] value is stringKey.
        let new_symbol = Symbol::create(vm, Some(Utf16String::from(&string_key)), Kind::Global);

        // 5. Append the Record { [[Key]]: stringKey, [[Symbol]]: newSymbol } to the GlobalSymbolRegistry List.
        global_symbol_registry.set(vm, string_key, new_symbol);

        // 6. Return newSymbol.
        Ok(Value::from_symbol(new_symbol))
    }

    // 20.4.2.6 Symbol.keyFor ( sym ), https://tc39.es/ecma262/#sec-symbol.keyfor
    fn key_for(vm: &Vm) -> ThrowCompletionOr<Value> {
        let argument = vm.argument(0);

        // 1. If sym is not a Symbol, throw a TypeError exception.
        if !argument.is_symbol() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotASymbol, &[&argument]);
        }

        // 2. Return KeyForSymbol(sym).
        Ok(argument
            .as_symbol()
            .key()
            .map_or(Value::UNDEFINED, |key| Value::from_utf16_string(vm, key)))
    }
}
