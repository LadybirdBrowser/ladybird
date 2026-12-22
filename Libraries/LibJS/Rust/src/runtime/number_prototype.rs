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
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::construct;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::intl::mathematical_value::MathematicalValue;
use crate::runtime::intl::number_format::{NumberFormat, format_numeric};
use crate::runtime::native_function::raw_native;
use crate::runtime::number_object::NumberObject;
use crate::runtime::number_prototype_algorithms;
use crate::runtime::object::{ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::realm::Realm;

/// %Number.prototype%, which is a Number object whose [[NumberData]] is +0𝔽.
#[repr(C)]
#[derive(Trace)]
pub struct NumberPrototype {
    base: NumberObject,
}

define_object_class!(NumberPrototype, extends: [NumberObject, Object], methods: {
    initialize: NumberPrototype::initialize,
    ..ORDINARY_OBJECT_METHODS
});

// thisNumberValue ( value ), https://tc39.es/ecma262/#thisnumbervalue
fn this_number_value(vm: &Vm, value: Value) -> ThrowCompletionOr<Value> {
    if let Some(number) = number_value(value) {
        return Ok(number);
    }

    // 3. Throw a TypeError exception.
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"Number"])
}

/// Steps 1 and 2 of thisNumberValue ( value ): the Number that it returns, or None where it throws.
pub(crate) fn number_value(value: Value) -> Option<Value> {
    // 1. If Type(value) is Number, return value.
    if value.is_number() {
        return Some(value);
    }

    // 2. If Type(value) is Object and value has a [[NumberData]] internal slot, then
    if value.is_object()
        && let Some(number) = value.as_object().downcast::<NumberObject>()
    {
        // a. Let n be value.[[NumberData]].
        // b. Assert: Type(n) is Number.
        // c. Return n.
        return Some(Value::from_f64(number.number()));
    }

    None
}

/// The native functions of Number.prototype builtins that JIT code knows.
pub(crate) static TO_EXPONENTIAL_FUNCTION: RawNativeFunctionPointer = raw_native!(NumberPrototype::to_exponential);
pub(crate) static TO_FIXED_FUNCTION: RawNativeFunctionPointer = raw_native!(NumberPrototype::to_fixed);
pub(crate) static TO_PRECISION_FUNCTION: RawNativeFunctionPointer = raw_native!(NumberPrototype::to_precision);

/// Number::toString(x) as a string value, which cannot throw for a Number.
fn number_to_string_value(vm: &Vm, number_value: Value) -> Value {
    Value::from_string(PrimitiveString::create(vm, number_value.to_utf16_string(vm).must()))
}

/// %Number.prototype.valueOf%, which the JIT knows.
pub(crate) static VALUE_OF_FUNCTION: RawNativeFunctionPointer = raw_native!(NumberPrototype::value_of);

impl NumberPrototype {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<NumberPrototype> {
        realm.create_prototype_object(vm, |_| NumberPrototype {
            base: NumberObject::new(vm, realm, Self::CLASS, 0.0, realm.object_prototype()),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;
        let attr = PropertyAttributes::new(Attribute::CONFIGURABLE | Attribute::WRITABLE);
        object.define_native_function(vm, realm, &names.toExponential, TO_EXPONENTIAL_FUNCTION, 1, attr, None);
        object.define_native_function(vm, realm, &names.toFixed, TO_FIXED_FUNCTION, 1, attr, None);
        object.define_native_function(
            vm,
            realm,
            &names.toLocaleString,
            raw_native!(NumberPrototype::to_locale_string),
            0,
            attr,
            None,
        );
        object.define_native_function(vm, realm, &names.toPrecision, TO_PRECISION_FUNCTION, 1, attr, None);
        object.define_native_function(
            vm,
            realm,
            &names.toString,
            raw_native!(NumberPrototype::to_string),
            1,
            attr,
            Some(Builtin::NumberPrototypeToString),
        );
        object.define_native_function(vm, realm, &names.valueOf, VALUE_OF_FUNCTION, 0, attr, None);
    }

    // 21.1.3.2 Number.prototype.toExponential ( fractionDigits ), https://tc39.es/ecma262/#sec-number.prototype.toexponential
    fn to_exponential(vm: &Vm) -> ThrowCompletionOr<Value> {
        let fraction_digits_value = vm.argument(0);

        // 1. Let x be ? thisNumberValue(this value).
        let number_value = this_number_value(vm, vm.this_value())?;

        // 2. Let f be ? ToIntegerOrInfinity(fractionDigits).
        let fraction_digits = fraction_digits_value.to_integer_or_infinity(vm)?;

        // 3. Assert: If fractionDigits is undefined, then f is 0.
        assert!(!fraction_digits_value.is_undefined() || fraction_digits == 0.0);

        let fraction_digits = (!fraction_digits_value.is_undefined()).then_some(fraction_digits);
        match Self::exponential_string(vm, number_value, fraction_digits) {
            Some(result) => Ok(result),
            None => vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidFractionDigits, &[]),
        }
    }

    /// Steps 4-15 of Number.prototype.toExponential, for a Number x and an f that is None where fractionDigits is
    /// undefined, or None where step 5 throws a RangeError.
    pub(crate) fn exponential_string(vm: &Vm, number_value: Value, fraction_digits: Option<f64>) -> Option<Value> {
        // 4. If x is not finite, return Number::toString(x).
        if !number_value.is_finite_number() {
            return Some(number_to_string_value(vm, number_value));
        }

        // 5. If f < 0 or f > 100, throw a RangeError exception.
        if fraction_digits.is_some_and(|fraction_digits| !(0.0..=100.0).contains(&fraction_digits)) {
            return None;
        }

        // 6-15. NB: number_prototype_algorithms::to_exponential() performs these steps.
        let fraction_digits = fraction_digits.map(|fraction_digits| fraction_digits as u32);
        let result = number_prototype_algorithms::to_exponential(number_value.as_f64(), fraction_digits);
        Some(Value::from_string(PrimitiveString::create_from_utf8(vm, &result)))
    }

    // 21.1.3.3 Number.prototype.toFixed ( fractionDigits ), https://tc39.es/ecma262/#sec-number.prototype.tofixed
    fn to_fixed(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let x be ? thisNumberValue(this value).
        let number_value = this_number_value(vm, vm.this_value())?;

        // 2. Let f be ? ToIntegerOrInfinity(fractionDigits).
        // 3. Assert: If fractionDigits is undefined, then f is 0.
        let fraction_digits = vm.argument(0).to_integer_or_infinity(vm)?;

        match Self::fixed_string(vm, number_value, fraction_digits) {
            Some(result) => Ok(result),
            None => vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidFractionDigits, &[]),
        }
    }

    /// Steps 4-12 of Number.prototype.toFixed, for a Number x, or None where steps 4 and 5 throw a RangeError.
    pub(crate) fn fixed_string(vm: &Vm, number_value: Value, fraction_digits: f64) -> Option<Value> {
        // 4. If f is not finite, throw a RangeError exception.
        // 5. If f < 0 or f > 100, throw a RangeError exception.
        if !(0.0..=100.0).contains(&fraction_digits) {
            return None;
        }

        // 6. If x is not finite, return Number::toString(x).
        if !number_value.is_finite_number() {
            return Some(number_to_string_value(vm, number_value));
        }

        // 7-12. NB: number_prototype_algorithms::to_fixed() performs these steps, except for step 10, where x ≥ 10^21
        //       and m is ! ToString(𝔽(x)).
        Some(
            match number_prototype_algorithms::to_fixed(number_value.as_f64(), fraction_digits as u32) {
                Some(result) => Value::from_string(PrimitiveString::create_from_utf8(vm, &result)),
                None => number_to_string_value(vm, number_value),
            },
        )
    }

    // 20.2.1 Number.prototype.toLocaleString ( [ locales [ , options ] ] ), https://tc39.es/ecma402/#sup-number.prototype.tolocalestring
    fn to_locale_string(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a built-in function runs in a realm");

        let locales = vm.argument(0);
        let options = vm.argument(1);

        // 1. Let x be ? thisNumberValue(this value).
        let number_value = this_number_value(vm, vm.this_value())?;

        // 2. Let numberFormat be ? Construct(%NumberFormat%, « locales, options »).
        let number_format = construct(
            vm,
            realm.intrinsics().intl_number_format_constructor(vm),
            &[locales, options],
            None,
        )?
        .downcast::<NumberFormat>()
        .expect("the Intl.NumberFormat constructor creates an Intl.NumberFormat");

        // 3. Return ? FormatNumeric(numberFormat, x).
        let formatted = format_numeric(&number_format, &MathematicalValue::from_value(number_value));
        Ok(Value::from_string(PrimitiveString::create(vm, formatted)))
    }

    // 21.1.3.5 Number.prototype.toPrecision ( precision ), https://tc39.es/ecma262/#sec-number.prototype.toprecision
    fn to_precision(vm: &Vm) -> ThrowCompletionOr<Value> {
        let precision_value = vm.argument(0);

        // 1. Let x be ? thisNumberValue(this value).
        let number_value = this_number_value(vm, vm.this_value())?;

        // 3. Let p be ? ToIntegerOrInfinity(precision).
        // NB: Step 2 returns before this step where precision is undefined.
        let precision = if precision_value.is_undefined() {
            None
        } else {
            Some(precision_value.to_integer_or_infinity(vm)?)
        };

        match Self::precision_string(vm, number_value, precision) {
            Some(result) => Ok(result),
            None => vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidPrecision, &[]),
        }
    }

    /// Steps 2 and 4-14 of Number.prototype.toPrecision, for a Number x and a p that is None where precision is
    /// undefined, or None where step 5 throws a RangeError.
    pub(crate) fn precision_string(vm: &Vm, number_value: Value, precision: Option<f64>) -> Option<Value> {
        // 2. If precision is undefined, return ! ToString(x).
        let Some(precision) = precision else {
            return Some(number_to_string_value(vm, number_value));
        };

        // 4. If x is not finite, return Number::toString(x).
        if !number_value.is_finite_number() {
            return Some(number_to_string_value(vm, number_value));
        }

        // 5. If p < 1 or p > 100, throw a RangeError exception.
        if !(1.0..=100.0).contains(&precision) {
            return None;
        }

        // 6-14. NB: number_prototype_algorithms::to_precision() performs these steps.
        let result = number_prototype_algorithms::to_precision(number_value.as_f64(), precision as u32);
        Some(Value::from_string(PrimitiveString::create_from_utf8(vm, &result)))
    }

    // 21.1.3.6 Number.prototype.toString ( [ radix ] ), https://tc39.es/ecma262/#sec-number.prototype.tostring
    fn to_string(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let x be ? thisNumberValue(this value).
        let number_value = this_number_value(vm, vm.this_value())?;

        // 2. If radix is undefined, let radixMV be 10.
        // 3. Else, let radixMV be ? ToIntegerOrInfinity(radix).
        let radix = vm.argument(0);
        let radix_mv = if radix.is_undefined() {
            10.0
        } else {
            radix.to_integer_or_infinity(vm)?
        };

        // 4. If radixMV < 2 or radixMV > 36, throw a RangeError exception.
        if !(2.0..=36.0).contains(&radix_mv) {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidRadix, &[]);
        }

        Ok(Self::to_string_with_radix(vm, number_value, radix_mv as u32))
    }

    /// The rest of Number.prototype.toString, once the receiver and radix have been checked.
    pub(crate) fn to_string_with_radix(vm: &Vm, number_value: Value, radix_mv: u32) -> Value {
        debug_assert!(number_value.is_number() && (2..=36).contains(&radix_mv));
        // OPTIMIZATION: The VM already has a string for every single digit, in any radix.
        if number_value.is_non_negative_int32() {
            let digit = number_value.as_i32() as u32;
            if digit < radix_mv {
                return Self::single_digit_string(vm, digit);
            }
        }

        // 5. If radixMV = 10, return ! ToString(x).
        if radix_mv == 10 {
            return number_to_string_value(vm, number_value);
        }

        // 6. Return the String representation of this Number value using the radix specified by radixMV. Letters a-z are used for digits with values 10 through 35. The precise algorithm is implementation-defined, however the algorithm should be a generalization of that specified in 6.1.6.1.20.
        let result = number_prototype_algorithms::to_string_with_radix(number_value.as_f64(), radix_mv);
        Value::from_string(PrimitiveString::create(vm, result))
    }

    pub(crate) fn single_digit_string(vm: &Vm, digit: u32) -> Value {
        let character = number_prototype_algorithms::DIGITS[digit as usize];
        Value::from_string(vm.single_ascii_character_string(character))
    }

    // 21.1.3.7 Number.prototype.valueOf ( ), https://tc39.es/ecma262/#sec-number.prototype.valueof
    fn value_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Return ? thisNumberValue(this value).
        this_number_value(vm, vm.this_value())
    }
}
