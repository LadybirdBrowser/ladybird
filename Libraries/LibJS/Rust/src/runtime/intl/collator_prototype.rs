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
use crate::runtime::intl::collator::Collator;
use crate::runtime::intl::collator_compare_function::CollatorCompareFunction;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::define_prototype;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::prototype_object::typed_this_object;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{getter, intrinsic, method, static_property_table, string};

// 10.3 Properties of the Intl.Collator Prototype Object, https://tc39.es/ecma402/#sec-properties-of-the-intl-collator-prototype-object
define_prototype!(CollatorPrototype);

fn typed_this_collator(vm: &Vm) -> ThrowCompletionOr<Gc<Collator>> {
    typed_this_object::<Collator>(vm, "Collator")
}

impl CollatorPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 10.3.4 Intl.Collator.prototype [ %Symbol.toStringTag% ], https://tc39.es/ecma402/#sec-intl.collator.prototype-%symbol.tostringtag%
                string("@@toStringTag", "Intl.Collator"),
                method("resolvedOptions", raw_native!(CollatorPrototype::resolved_options), 0),
                getter("compare", raw_native!(CollatorPrototype::compare_getter)),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_collator_constructor(vm))
                }),
            ]),
        );
    }

    // 10.3.2 Intl.Collator.prototype.resolvedOptions ( ), https://tc39.es/ecma402/#sec-intl.collator.prototype.resolvedoptions
    fn resolved_options(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a built-in function runs in a realm");
        let names = &NAMES;

        // 1. Let collator be the this value.
        // 2. Perform ? RequireInternalSlot(collator, [[InitializedCollator]]).
        let collator = typed_this_collator(vm)?;

        // 3. Let options be OrdinaryObjectCreate(%Object.prototype%).
        let options = Object::create(vm, realm, Some(realm.object_prototype()));
        let create_data_property = |property: &PropertyKey, value: Value| {
            options.create_data_property_or_throw(vm, property, value).must();
        };

        // 4. For each row of Table 3, except the header row, in table order, do
        //     a. Let p be the Property value of the current row.
        //     b. Let v be the value of collator's internal slot whose name is the Internal Slot value of the current row.
        //     c. If the current row has an Extension Key value, then
        //         i. Let extensionKey be the Extension Key value of the current row.
        //         ii. If %Collator%.[[RelevantExtensionKeys]] does not contain extensionKey, then
        //             1. Let v be undefined.
        //     d. If v is not undefined, then
        //         i. Perform ! CreateDataPropertyOrThrow(options, p, v).
        let string = |string: &str| Value::from_utf8(vm, string);
        create_data_property(&names.locale, Value::from_utf16_string(vm, collator.locale()));
        create_data_property(&names.usage, string(collator.usage_string()));
        create_data_property(&names.sensitivity, string(collator.sensitivity_string()));
        create_data_property(
            &names.ignorePunctuation,
            Value::from_bool(collator.ignore_punctuation()),
        );
        create_data_property(&names.collation, Value::from_utf16_string(vm, collator.collation()));
        create_data_property(&names.numeric, Value::from_bool(collator.numeric()));
        create_data_property(&names.caseFirst, string(collator.case_first_string()));

        // 5. Return options.
        Ok(Value::from_object(options))
    }

    // 10.3.3 get Intl.Collator.prototype.compare, https://tc39.es/ecma402/#sec-intl.collator.prototype.compare
    fn compare_getter(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a built-in function runs in a realm");

        // 1. Let collator be the this value.
        // 2. Perform ? RequireInternalSlot(collator, [[InitializedCollator]]).
        let collator = typed_this_collator(vm)?;

        // 3. If collator.[[BoundCompare]] is undefined, then
        if collator.bound_compare().is_none() {
            // a. Let F be a new built-in function object as defined in 10.3.3.1.
            // b. Set F.[[Collator]] to collator.
            let function = CollatorCompareFunction::create(vm, realm, collator);

            // c. Set collator.[[BoundCompare]] to F.
            collator.set_bound_compare(Some(function));
        }

        // 4. Return collator.[[BoundCompare]].
        Ok(Value::from_object(
            collator
                .bound_compare()
                .expect("the bound compare function was just created"),
        ))
    }
}
