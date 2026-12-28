/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::checked_js_string_length_sum;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error_types::ErrorType;
use crate::runtime::intl::list_format::{ListFormat, format_list, format_list_to_parts, string_list_from_iterable};
use crate::runtime::native_function::raw_native;
use crate::runtime::object::define_prototype;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::prototype_object::typed_this_object;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{intrinsic, method, static_property_table, string};
use crate::utf16::Utf16View;

// 14.3 Properties of the Intl.ListFormat Prototype Object, https://tc39.es/ecma402/#sec-properties-of-intl-listformat-prototype-object
define_prototype!(ListFormatPrototype);

fn typed_this_list_format(vm: &Vm) -> ThrowCompletionOr<Gc<ListFormat>> {
    typed_this_object::<ListFormat>(vm, "Intl.ListFormat")
}

impl ListFormatPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 14.3.5 Intl.ListFormat.prototype [ %Symbol.toStringTag% ], https://tc39.es/ecma402/#sec-Intl.ListFormat.prototype-toStringTag
                string("@@toStringTag", "Intl.ListFormat"),
                method("resolvedOptions", raw_native!(ListFormatPrototype::resolved_options), 0),
                method("format", raw_native!(ListFormatPrototype::format), 1),
                method("formatToParts", raw_native!(ListFormatPrototype::format_to_parts), 1),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_list_format_constructor(vm))
                }),
            ]),
        );
    }

    // 14.3.2 Intl.ListFormat.prototype.resolvedOptions ( ), https://tc39.es/ecma402/#sec-Intl.ListFormat.prototype.resolvedoptions
    fn resolved_options(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a built-in function runs in a realm");
        let names = &NAMES;

        // 1. Let lf be the this value.
        // 2. Perform ? RequireInternalSlot(lf, [[InitializedListFormat]]).
        let list_format = typed_this_list_format(vm)?;

        // 3. Let options be OrdinaryObjectCreate(%Object.prototype%).
        let options = Object::create(vm, realm, Some(realm.object_prototype()));
        let create_data_property = |property: &PropertyKey, value: Value| {
            options.create_data_property_or_throw(vm, property, value).must();
        };

        // 4. For each row of Table 25, except the header row, in table order, do
        //     a. Let p be the Property value of the current row.
        //     b. Let v be the value of lf's internal slot whose name is the Internal Slot value of the current row.
        //     c. Assert: v is not undefined.
        //     d. Perform ! CreateDataPropertyOrThrow(options, p, v).
        create_data_property(&names.locale, Value::from_utf16_string(vm, list_format.locale()));
        create_data_property(&names.type_, Value::from_utf8(vm, list_format.type_string()));
        create_data_property(&names.style, Value::from_utf8(vm, list_format.style_string()));

        // 5. Return options.
        Ok(Value::from_object(options))
    }

    // 14.3.3 Intl.ListFormat.prototype.format ( list ), https://tc39.es/ecma402/#sec-Intl.ListFormat.prototype.format
    fn format(vm: &Vm) -> ThrowCompletionOr<Value> {
        let list = vm.argument(0);

        // 1. Let lf be the this value.
        // 2. Perform ? RequireInternalSlot(lf, [[InitializedListFormat]]).
        let list_format = typed_this_list_format(vm)?;

        // 3. Let stringList be ? StringListFromIterable(list).
        let string_list = string_list_from_iterable(vm, list)?;

        // 4. Return ! FormatList(lf, stringList).
        string_list.iter().try_fold(0, |length, item| {
            checked_js_string_length_sum(
                vm,
                length,
                Utf16View::of_string(item).length_in_code_units(),
                ErrorType::StringSizeMustNotOverflow,
            )
        })?;
        let formatted = format_list(&list_format, &string_list);
        checked_js_string_length_sum(
            vm,
            0,
            Utf16View::of_string(&formatted).length_in_code_units(),
            ErrorType::StringSizeMustNotOverflow,
        )?;
        Ok(Value::from_utf16_string(vm, formatted))
    }

    // 14.3.4 Intl.ListFormat.prototype.formatToParts ( list ), https://tc39.es/ecma402/#sec-Intl.ListFormat.prototype.formatToParts
    fn format_to_parts(vm: &Vm) -> ThrowCompletionOr<Value> {
        let list = vm.argument(0);

        // 1. Let lf be the this value.
        // 2. Perform ? RequireInternalSlot(lf, [[InitializedListFormat]]).
        let list_format = typed_this_list_format(vm)?;

        // 3. Let stringList be ? StringListFromIterable(list).
        let string_list = string_list_from_iterable(vm, list)?;

        // 4. Return ! FormatListToParts(lf, stringList).
        Ok(Value::from_object(format_list_to_parts(vm, &list_format, &string_list)))
    }
}
