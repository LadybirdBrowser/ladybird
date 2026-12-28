/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::intl::intl::Intl;
use crate::runtime::intl::number_format::{
    NumberFormat, format_numeric_range, format_numeric_range_to_parts, format_numeric_to_parts,
    to_intl_mathematical_value,
};
use crate::runtime::intl::number_format_function::NumberFormatFunction;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::define_prototype;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::prototype_object::typed_this_object;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{getter, intrinsic, method, static_property_table, string};
use crate::runtime::value::ordinary_has_instance;

// 16.3 Properties of the Intl.NumberFormat Prototype Object, https://tc39.es/ecma402/#sec-properties-of-intl-numberformat-prototype-object
define_prototype!(NumberFormatPrototype);

fn typed_this_number_format(vm: &Vm) -> ThrowCompletionOr<Gc<NumberFormat>> {
    typed_this_object::<NumberFormat>(vm, "Intl.NumberFormat")
}

// 16.5.9 UnwrapNumberFormat ( nf ), https://tc39.es/ecma402/#sec-unwrapnumberformat
fn unwrap_number_format(vm: &Vm, value: Value) -> ThrowCompletionOr<Value> {
    // 1. If nf is not an Object, throw a TypeError exception.
    if !value.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
    }

    // 2. If nf does not have an [[InitializedNumberFormat]] internal slot and ? OrdinaryHasInstance(%Intl.NumberFormat%, nf) is true, then
    if value.as_object().downcast::<NumberFormat>().is_none() {
        let realm = vm.current_realm().expect("a built-in function runs in a realm");
        let constructor = Value::from_object(realm.intrinsics().intl_number_format_constructor(vm));
        if ordinary_has_instance(vm, value, constructor)?.to_boolean() {
            // a. Return ? Get(nf, %Intl%.[[FallbackSymbol]]).
            return value.as_object().get(vm, &Intl::fallback_symbol(vm, realm));
        }
    }

    // 3. Return nf.
    Ok(value)
}

/// The this value, unwrapped with UnwrapNumberFormat, which must have an [[InitializedNumberFormat]] internal slot.
fn unwrapped_this_number_format(vm: &Vm) -> ThrowCompletionOr<Gc<NumberFormat>> {
    let value = unwrap_number_format(vm, vm.this_value())?;
    if value.is_object()
        && let Some(number_format) = value.as_object().downcast::<NumberFormat>()
    {
        return Ok(number_format);
    }
    vm.throw_completion(
        ErrorKind::TypeError,
        ErrorType::NotAnObjectOfType,
        &[&"Intl.NumberFormat"],
    )
}

impl NumberFormatPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 16.3.7 Intl.NumberFormat.prototype [ %Symbol.toStringTag% ], https://tc39.es/ecma402/#sec-intl.numberformat.prototype-%symbol.tostringtag%
                string("@@toStringTag", "Intl.NumberFormat"),
                getter("format", raw_native!(NumberFormatPrototype::format)),
                method(
                    "resolvedOptions",
                    raw_native!(NumberFormatPrototype::resolved_options),
                    0
                ),
                method("formatRange", raw_native!(NumberFormatPrototype::format_range), 2),
                method(
                    "formatRangeToParts",
                    raw_native!(NumberFormatPrototype::format_range_to_parts),
                    2
                ),
                method("formatToParts", raw_native!(NumberFormatPrototype::format_to_parts), 1),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_number_format_constructor(vm))
                }),
            ]),
        );
    }

    // 16.3.2 Intl.NumberFormat.prototype.resolvedOptions ( ), https://tc39.es/ecma402/#sec-intl.numberformat.prototype.resolvedoptions
    fn resolved_options(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a built-in function runs in a realm");
        let names = &NAMES;

        // 1. Let nf be the this value.
        // 2. If the implementation supports the normative optional constructor mode of 4.3 Note 1, then
        //     a. Set nf to ? UnwrapNumberFormat(nf).
        // 3. Perform ? RequireInternalSlot(nf, [[InitializedNumberFormat]]).
        let number_format = unwrapped_this_number_format(vm)?;

        // 4. Let options be OrdinaryObjectCreate(%Object.prototype%).
        let options = Object::create(vm, realm, Some(realm.object_prototype()));

        // 5. For each row of Table 28, except the header row, in table order, do
        //     a. Let p be the Property value of the current row.
        //     b. Let v be the value of nf's internal slot whose name is the Internal Slot value of the current row.
        //     c. If v is not undefined, then
        //         i. Perform ! CreateDataPropertyOrThrow(options, p, v).
        let create_data_property = |property: &PropertyKey, value: Value| {
            options.create_data_property_or_throw(vm, property, value).must();
        };
        let string = |string: &str| Value::from_utf8(vm, string);

        create_data_property(&names.locale, Value::from_utf16_string(vm, number_format.locale()));
        create_data_property(
            &names.numberingSystem,
            Value::from_utf16_string(vm, number_format.numbering_system()),
        );
        create_data_property(&names.style, string(number_format.style_string()));
        if number_format.has_currency() {
            create_data_property(&names.currency, Value::from_utf16_string(vm, number_format.currency()));
        }
        if number_format.has_currency_display() {
            create_data_property(&names.currencyDisplay, string(number_format.currency_display_string()));
        }
        if number_format.has_currency_sign() {
            create_data_property(&names.currencySign, string(number_format.currency_sign_string()));
        }
        if number_format.has_unit() {
            create_data_property(&names.unit, Value::from_utf16_string(vm, number_format.unit()));
        }
        if number_format.has_unit_display() {
            create_data_property(&names.unitDisplay, string(number_format.unit_display_string()));
        }
        create_data_property(
            &names.minimumIntegerDigits,
            Value::from_i32(number_format.min_integer_digits()),
        );
        if number_format.has_min_fraction_digits() {
            create_data_property(
                &names.minimumFractionDigits,
                Value::from_i32(number_format.min_fraction_digits()),
            );
        }
        if number_format.has_max_fraction_digits() {
            create_data_property(
                &names.maximumFractionDigits,
                Value::from_i32(number_format.max_fraction_digits()),
            );
        }
        if number_format.has_min_significant_digits() {
            create_data_property(
                &names.minimumSignificantDigits,
                Value::from_i32(number_format.min_significant_digits()),
            );
        }
        if number_format.has_max_significant_digits() {
            create_data_property(
                &names.maximumSignificantDigits,
                Value::from_i32(number_format.max_significant_digits()),
            );
        }
        create_data_property(&names.useGrouping, number_format.use_grouping_to_value(vm));
        create_data_property(&names.notation, string(number_format.notation_string()));
        if number_format.has_compact_display() {
            create_data_property(&names.compactDisplay, string(number_format.compact_display_string()));
        }
        create_data_property(&names.signDisplay, string(number_format.sign_display_string()));
        create_data_property(
            &names.roundingIncrement,
            Value::from_i32(number_format.rounding_increment()),
        );
        create_data_property(&names.roundingMode, string(number_format.rounding_mode_string()));
        create_data_property(
            &names.roundingPriority,
            string(number_format.computed_rounding_priority_string()),
        );
        create_data_property(
            &names.trailingZeroDisplay,
            string(number_format.trailing_zero_display_string()),
        );

        // 6. Return options.
        Ok(Value::from_object(options))
    }

    // 16.3.3 get Intl.NumberFormat.prototype.format, https://tc39.es/ecma402/#sec-intl.numberformat.prototype.format
    fn format(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a built-in function runs in a realm");

        // 1. Let nf be the this value.
        // 2. If the implementation supports the normative optional constructor mode of 4.3 Note 1, then
        //     a. Set nf to ? UnwrapNumberFormat(nf).
        // 3. Perform ? RequireInternalSlot(nf, [[InitializedNumberFormat]]).
        let number_format = unwrapped_this_number_format(vm)?;

        // 4. If nf.[[BoundFormat]] is undefined, then
        if number_format.bound_format().is_none() {
            // a. Let F be a new built-in function object as defined in Number Format Functions (16.1.4).
            // b. Set F.[[NumberFormat]] to nf.
            let bound_format = NumberFormatFunction::create(vm, realm, number_format);

            // c. Set nf.[[BoundFormat]] to F.
            number_format.set_bound_format(Some(bound_format));
        }

        // 5. Return nf.[[BoundFormat]].
        Ok(Value::from_object(
            number_format
                .bound_format()
                .expect("the bound format function was just created"),
        ))
    }

    // 16.3.4 Intl.NumberFormat.prototype.formatRange ( start, end ), https://tc39.es/ecma402/#sec-intl.numberformat.prototype.formatrange
    fn format_range(vm: &Vm) -> ThrowCompletionOr<Value> {
        let start = vm.argument(0);
        let end = vm.argument(1);

        // 1. Let nf be the this value.
        // 2. Perform ? RequireInternalSlot(nf, [[InitializedNumberFormat]]).
        let number_format = typed_this_number_format(vm)?;

        // 3. If start is undefined or end is undefined, throw a TypeError exception.
        if start.is_undefined() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::IsUndefined, &[&"start"]);
        }
        if end.is_undefined() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::IsUndefined, &[&"end"]);
        }

        // 4. Let x be ? ToIntlMathematicalValue(start).
        let x = to_intl_mathematical_value(vm, start)?;

        // 5. Let y be ? ToIntlMathematicalValue(end).
        let y = to_intl_mathematical_value(vm, end)?;

        // 6. Return ? FormatNumericRange(nf, x, y).
        let formatted = format_numeric_range(vm, &number_format, &x, &y)?;
        Ok(Value::from_utf16_string(vm, formatted))
    }

    // 16.3.5 Intl.NumberFormat.prototype.formatRangeToParts ( start, end ), https://tc39.es/ecma402/#sec-intl.numberformat.prototype.formatrangetoparts
    fn format_range_to_parts(vm: &Vm) -> ThrowCompletionOr<Value> {
        let start = vm.argument(0);
        let end = vm.argument(1);

        // 1. Let nf be the this value.
        // 2. Perform ? RequireInternalSlot(nf, [[InitializedNumberFormat]]).
        let number_format = typed_this_number_format(vm)?;

        // 3. If start is undefined or end is undefined, throw a TypeError exception.
        if start.is_undefined() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::IsUndefined, &[&"start"]);
        }
        if end.is_undefined() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::IsUndefined, &[&"end"]);
        }

        // 4. Let x be ? ToIntlMathematicalValue(start).
        let x = to_intl_mathematical_value(vm, start)?;

        // 5. Let y be ? ToIntlMathematicalValue(end).
        let y = to_intl_mathematical_value(vm, end)?;

        // 6. Return ? FormatNumericRangeToParts(nf, x, y).
        Ok(Value::from_object(format_numeric_range_to_parts(
            vm,
            number_format,
            &x,
            &y,
        )?))
    }

    // 16.3.6 Intl.NumberFormat.prototype.formatToParts ( value ), https://tc39.es/ecma402/#sec-intl.numberformat.prototype.formattoparts
    fn format_to_parts(vm: &Vm) -> ThrowCompletionOr<Value> {
        let value = vm.argument(0);

        // 1. Let nf be the this value.
        // 2. Perform ? RequireInternalSlot(nf, [[InitializedNumberFormat]]).
        let number_format = typed_this_number_format(vm)?;

        // 3. Let x be ? ToIntlMathematicalValue(value).
        let mathematical_value = to_intl_mathematical_value(vm, value)?;

        // 4. Return ? FormatNumericToParts(nf, x).
        Ok(Value::from_object(format_numeric_to_parts(
            vm,
            number_format,
            &mathematical_value,
        )))
    }
}
