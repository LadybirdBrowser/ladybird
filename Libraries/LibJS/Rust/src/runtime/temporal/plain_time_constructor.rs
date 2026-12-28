/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! %Temporal.PlainTime%.

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::function_object::FunctionObject;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::native_function::{NativeFunction, define_constructor, raw_native};
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{length, method, prototype, static_property_table, string};
use crate::runtime::temporal::abstract_operations::to_integer_with_truncation;
use crate::runtime::temporal::plain_time::{
    compare_time_record, create_temporal_time, create_time_record, is_valid_time, to_temporal_time,
};

// 4.1 The Temporal.PlainTime Constructor, https://tc39.es/proposal-temporal/#sec-temporal-plaintime-constructor
define_constructor!(PlainTimeConstructor, PlainTime, requires_new: "Temporal.PlainTime");

impl PlainTimeConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 4.2.1 Temporal.PlainTime.prototype, https://tc39.es/proposal-temporal/#sec-temporal.plaintime.prototype
                prototype(|vm, realm| { Value::from_object(realm.intrinsics().temporal_plain_time_prototype(vm)) }),
                method("from", raw_native!(PlainTimeConstructor::from), 1),
                method("compare", raw_native!(PlainTimeConstructor::compare), 2),
                length(0),
                string("name", "PlainTime"),
            ]),
        );
    }

    // 4.1.1 Temporal.PlainTime ( [ hour [ , minute [ , second [ , millisecond [ , microsecond [ , nanosecond ] ] ] ] ] ] ), https://tc39.es/proposal-temporal/#sec-temporal.plaintime
    fn construct(_: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        // NB: The call() of define_constructor! does this.

        let mut index = 0;
        let mut next_integer_argument = || -> ThrowCompletionOr<f64> {
            let value = vm.argument(index);
            index += 1;
            if !value.is_undefined() {
                return to_integer_with_truncation(vm, value, ErrorType::TemporalInvalidPlainTime, &[]);
            }
            Ok(0.0)
        };

        // 2. If hour is undefined, set hour to 0; else set hour to ? ToIntegerWithTruncation(hour).
        let hour = next_integer_argument()?;

        // 3. If minute is undefined, set minute to 0; else set minute to ? ToIntegerWithTruncation(minute).
        let minute = next_integer_argument()?;

        // 4. If second is undefined, set second to 0; else set second to ? ToIntegerWithTruncation(second).
        let second = next_integer_argument()?;

        // 5. If millisecond is undefined, set millisecond to 0; else set millisecond to ? ToIntegerWithTruncation(millisecond).
        let millisecond = next_integer_argument()?;

        // 6. If microsecond is undefined, set microsecond to 0; else set microsecond to ? ToIntegerWithTruncation(microsecond).
        let microsecond = next_integer_argument()?;

        // 7. If nanosecond is undefined, set nanosecond to 0; else set nanosecond to ? ToIntegerWithTruncation(nanosecond).
        let nanosecond = next_integer_argument()?;

        // 8. If IsValidTime(hour, minute, second, millisecond, microsecond, nanosecond) is false, throw a RangeError exception.
        if !is_valid_time(hour, minute, second, millisecond, microsecond, nanosecond) {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::TemporalInvalidPlainTime, &[]);
        }

        // 9. Let time be CreateTimeRecord(hour, minute, second, millisecond, microsecond, nanosecond).
        let time = create_time_record(hour, minute, second, millisecond, microsecond, nanosecond, 0.0);

        // 10. Return ? CreateTemporalTime(time, NewTarget).
        Ok(create_temporal_time(vm, time, Some(new_target))?.upcast())
    }

    // 4.2.2 Temporal.PlainTime.from ( item [ , options ] ), https://tc39.es/proposal-temporal/#sec-temporal.plaintime.from
    fn from(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 4. Return ? ToTemporalTime(item, overflow).
        Ok(Value::from_object(to_temporal_time(
            vm,
            vm.argument(0),
            vm.argument(1),
        )?))
    }

    // 4.2.3 Temporal.PlainTime.compare ( one, two ), https://tc39.es/proposal-temporal/#sec-temporal.plaintime.compare
    fn compare(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Set one to ? ToTemporalTime(one).
        let one = to_temporal_time(vm, vm.argument(0), Value::UNDEFINED)?;

        // 2. Set two to ? ToTemporalTime(two).
        let two = to_temporal_time(vm, vm.argument(1), Value::UNDEFINED)?;

        // 3. Return 𝔽(CompareTimeRecord(one.[[Time]], two.[[Time]])).
        Ok(Value::from_i32(i32::from(compare_time_record(
            &one.time(),
            &two.time(),
        ))))
    }
}
