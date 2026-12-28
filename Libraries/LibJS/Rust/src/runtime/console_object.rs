/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::console::Console;
use crate::gc::class::{GcCell, cast_ref, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::RecordedCell;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::console_object_prototype::ConsoleObjectPrototype;
use crate::runtime::native_function::{RawNativeFunctionPointer, raw_native};
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::property_attributes::Attribute;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{method, static_property_table, string};

#[repr(C)]
#[derive(libgc_api::Trace)]
pub struct ConsoleObject {
    base: Object,
    console: RecordedCell<Option<Gc<Console>>>,
}

define_object_class!(ConsoleObject, extends: [Object], methods: {
    initialize: ConsoleObject::initialize,
    ..ORDINARY_OBJECT_METHODS
});

/// console.assert, which JIT code skips where its condition is truthy: it does nothing then.
pub(crate) static ASSERT_FUNCTION: RawNativeFunctionPointer = raw_native!(ConsoleObject::assert_);

fn create_console_prototype(vm: &Vm, realm: Gc<Realm>) -> Gc<ConsoleObjectPrototype> {
    ConsoleObjectPrototype::create(vm, realm)
}

/// The console of the current realm's console object, which every console function uses, whatever its this value.
fn console_of_current_realm(vm: &Vm) -> Gc<Console> {
    let realm = vm.current_realm().expect("console functions run in a realm");
    realm.intrinsics().console_object(vm).console()
}

impl ConsoleObject {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<ConsoleObject> {
        let prototype = create_console_prototype(vm, realm);
        realm.create_object(vm, |_| ConsoleObject {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype.upcast()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            console: RecordedCell::new(None),
        })
    }

    pub fn console(&self) -> Gc<Console> {
        self.console.get().expect("the console object has a console")
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("assert", ASSERT_FUNCTION, 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("clear", raw_native!(ConsoleObject::clear), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("debug", raw_native!(ConsoleObject::debug), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("error", raw_native!(ConsoleObject::error), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("info", raw_native!(ConsoleObject::info), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("log", raw_native!(ConsoleObject::log), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("table", raw_native!(ConsoleObject::table), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("trace", raw_native!(ConsoleObject::trace), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("warn", raw_native!(ConsoleObject::warn), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("dir", raw_native!(ConsoleObject::dir), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("dirxml", raw_native!(ConsoleObject::dirxml), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("count", raw_native!(ConsoleObject::count), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("countReset", raw_native!(ConsoleObject::count_reset), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("group", raw_native!(ConsoleObject::group), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("groupCollapsed", raw_native!(ConsoleObject::group_collapsed), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("groupEnd", raw_native!(ConsoleObject::group_end), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("time", raw_native!(ConsoleObject::time), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("timeLog", raw_native!(ConsoleObject::time_log), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("timeEnd", raw_native!(ConsoleObject::time_end), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                // AD-HOC: The spec has no profile(), profileEnd() or timeStamp(), but scripts call them, and they throw if
                //         they're missing. They're for a profiler to act on, and do nothing without one.
                method("profile", raw_native!(ConsoleObject::do_nothing), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("profileEnd", raw_native!(ConsoleObject::do_nothing), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                method("timeStamp", raw_native!(ConsoleObject::do_nothing), 0)
                    .with_attributes(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                string("@@toStringTag", "console"),
            ]),
        );

        let this: &ConsoleObject = cast_ref(object);

        this.console.set(Some(Console::create(vm, realm)));
    }

    // 1.1.1. assert(condition, ...data), https://console.spec.whatwg.org/#assert
    fn assert_(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).assert_(vm)
    }

    // 1.1.2. clear(), https://console.spec.whatwg.org/#clear
    #[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
    fn clear(vm: &Vm) -> ThrowCompletionOr<Value> {
        Ok(console_of_current_realm(vm).clear())
    }

    // 1.1.3. debug(...data), https://console.spec.whatwg.org/#debug
    fn debug(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).debug(vm)
    }

    // 1.1.4. error(...data), https://console.spec.whatwg.org/#error
    fn error(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).error(vm)
    }

    // 1.1.5. info(...data), https://console.spec.whatwg.org/#info
    fn info(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).info(vm)
    }

    // 1.1.6. log(...data), https://console.spec.whatwg.org/#log
    fn log(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).log(vm)
    }

    // 1.1.7. table(tabularData, properties), https://console.spec.whatwg.org/#table
    fn table(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).table(vm)
    }

    // 1.1.8. trace(...data), https://console.spec.whatwg.org/#trace
    fn trace(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).trace(vm)
    }

    // 1.1.9. warn(...data), https://console.spec.whatwg.org/#warn
    fn warn(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).warn(vm)
    }

    // 1.1.10. dir(item, options), https://console.spec.whatwg.org/#warn
    fn dir(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).dir(vm)
    }

    // 1.1.11 dirxml(...data) https://console.spec.whatwg.org/#dirxml
    fn dirxml(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).dirxml(vm)
    }

    // 1.2.1. count(label), https://console.spec.whatwg.org/#count
    fn count(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).count(vm)
    }

    // 1.2.2. countReset(label), https://console.spec.whatwg.org/#countreset
    fn count_reset(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).count_reset(vm)
    }

    // 1.3.1. group(...data), https://console.spec.whatwg.org/#group
    fn group(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).group(vm)
    }

    // 1.3.2. groupCollapsed(...data), https://console.spec.whatwg.org/#groupcollapsed
    fn group_collapsed(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).group_collapsed(vm)
    }

    // 1.3.3. groupEnd(), https://console.spec.whatwg.org/#groupend
    #[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
    fn group_end(vm: &Vm) -> ThrowCompletionOr<Value> {
        Ok(console_of_current_realm(vm).group_end())
    }

    // 1.4.1. time(label), https://console.spec.whatwg.org/#time
    fn time(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).time(vm)
    }

    // 1.4.2. timeLog(label, ...data), https://console.spec.whatwg.org/#timelog
    fn time_log(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).time_log(vm)
    }

    // 1.4.3. timeEnd(label), https://console.spec.whatwg.org/#timeend
    fn time_end(vm: &Vm) -> ThrowCompletionOr<Value> {
        console_of_current_realm(vm).time_end(vm)
    }

    #[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
    fn do_nothing(_vm: &Vm) -> ThrowCompletionOr<Value> {
        Ok(Value::UNDEFINED)
    }
}
