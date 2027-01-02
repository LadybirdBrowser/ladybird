/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::NullableMember;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::native_function::{NativeClosure, NativeFunction, define_constructor, raw_native};
use crate::runtime::proxy_object::ProxyObject;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{length, method, static_property_table, string};
use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

// 10.5.14 ProxyCreate ( target, handler ), https://tc39.es/ecma262/#sec-proxycreate
fn proxy_create(vm: &Vm, target: Value, handler: Value) -> ThrowCompletionOr<Gc<ProxyObject>> {
    let realm = vm.current_realm().expect("there is a current realm");

    // 1. If target is not an Object, throw a TypeError exception.
    if !target.is_object() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::ProxyConstructorBadType,
            &[&"target", &target],
        );
    }

    // 2. If handler is not an Object, throw a TypeError exception.
    if !handler.is_object() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::ProxyConstructorBadType,
            &[&"handler", &handler],
        );
    }

    // 3. Let P be MakeBasicObject(« [[ProxyHandler]], [[ProxyTarget]] »).
    // 4. Set P's essential internal methods, except for [[Call]] and [[Construct]], to the definitions specified in 10.5.
    // 5.  IsCallable(target) is true, then
    //    a. Set P.[[Call]] as specified in 10.5.12.
    //    b. If IsConstructor(target) is true, then
    //        i. Set P.[[Construct]] as specified in 10.5.13.
    // 6. Set P.[[ProxyTarget]] to target.
    // 7. Set P.[[ProxyHandler]] to handler.
    // 8. Return P.
    Ok(ProxyObject::create(vm, realm, target.as_object(), handler.as_object()))
}

define_constructor!(ProxyConstructor, Proxy, requires_new: "Proxy");

impl ProxyConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("revocable", raw_native!(ProxyConstructor::revocable), 2),
                length(2),
                string("name", "Proxy"),
            ]),
        );
    }

    // 28.2.1.1 Proxy ( target, handler ), https://tc39.es/ecma262/#sec-proxy-target-handler
    fn construct(_: &NativeFunction, vm: &Vm, _new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        // NB: The call() of define_constructor! does this.

        let target = vm.argument(0);
        let handler = vm.argument(1);

        // 2. Return ? ProxyCreate(target, handler).
        Ok(proxy_create(vm, target, handler)?.upcast())
    }

    // 28.2.2.1 Proxy.revocable ( target, handler ), https://tc39.es/ecma262/#sec-proxy.revocable
    fn revocable(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");
        let target = vm.argument(0);
        let handler = vm.argument(1);

        // 1. Let p be ? ProxyCreate(target, handler).
        let proxy = proxy_create(vm, target, handler)?;

        // 2. Let revokerClosure be a new Abstract Closure with no parameters that captures nothing and performs the following steps when called:
        // 3. Let revoker be CreateBuiltinFunction(revokerClosure, 0, "", « [[RevocableProxy]] »).
        // 4. Set revoker.[[RevocableProxy]] to p.
        let revoker = NativeFunction::create_anonymous_closure(
            vm,
            Revoker {
                proxy: NullableMember::new(Some(proxy)),
            },
            0,
        );

        // 5. Let result be OrdinaryObjectCreate(%Object.prototype%).
        let result = Object::create(vm, realm, Some(realm.object_prototype()));

        // 6. Perform ! CreateDataPropertyOrThrow(result, "proxy", p).
        result
            .create_data_property_or_throw(vm, &NAMES.proxy, Value::from_object(proxy))
            .must();

        // 7. Perform ! CreateDataPropertyOrThrow(result, "revoke", revoker).
        result
            .create_data_property_or_throw(vm, &NAMES.revoke, Value::from_object(revoker))
            .must();

        // 8. Return result.
        Ok(Value::from_object(result))
    }
}

/// Proxy.revocable: revokerClosure
#[derive(Trace, Snapshot)]
pub(crate) struct Revoker {
    #[snapshot("[[RevocableProxy]]")]
    proxy: NullableMember<ProxyObject>,
}

impl NativeClosure for Revoker {
    fn call(&self, _: &Vm) -> ThrowCompletionOr<Value> {
        // a. Let F be the active function object.

        // b. Let p be F.[[RevocableProxy]].
        // c. If p is null, return undefined.
        // d. Set F.[[RevocableProxy]] to null.
        let Some(proxy) = self.proxy.take() else {
            return Ok(Value::UNDEFINED);
        };

        // e. Assert: p is a Proxy object.
        // f. Set p.[[ProxyTarget]] to null.
        // g. Set p.[[ProxyHandler]] to null.
        proxy.revoke();

        // h. Return undefined.
        Ok(Value::UNDEFINED)
    }
}
