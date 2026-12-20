/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libjs_rust::api::{
    Array, Attribute, DEFAULT_ATTRIBUTES, ErrorKind, Gc, MarkedVec, NativeFunction, Object, PropertyAttributes,
    PropertyKey, Realm, ThrowCompletionOr, Value, Vm, call,
};

use super::user_scripts::{Membrane, native_function};
use crate::bindings::Exception;
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::interface_prototype_object;
use crate::bindings::realm_data::{realm_data, wrapper_world_if_set_up};
use crate::bindings::world::same_platform_object_in_realm;
use crate::bindings::wrapper::web_bindings_node_interface_names;
use crate::html::structured_serialize::clone_with_local_objects;
use libweb_rust::dom::node_class::NodeClassId;

impl Membrane {
    fn target(self, value: Value) -> Option<Value> {
        if !value.is_object() {
            return None;
        }
        self.targets.weak_map_get(value.as_cell())
    }

    fn wrap(self, vm: &Vm, value: Value) -> Value {
        let Some(target) = self.target(value) else {
            return value;
        };
        self.view_of(vm, target)
    }

    pub(super) fn view_of(self, vm: &Vm, target: Value) -> Value {
        if !target.is_object() {
            return target;
        }
        if let Some(wrapper) = same_platform_object_in_realm(vm, self.api_script_realm, target.as_object()) {
            return Value::from_object(wrapper);
        }
        Value::from_object(self.native_view(vm, target.as_object()))
    }

    fn unwrap(self, vm: &Vm, value: Value) -> ThrowCompletionOr<Value> {
        if let Some(target) = self.target(value) {
            return self.page_value(vm, target);
        }
        if value.is_object()
            && let Some(wrapper) = same_platform_object_in_realm(vm, self.user_script_realm, value.as_object())
        {
            return self.page_value(vm, Value::from_object(wrapper));
        }
        Ok(value)
    }
}

pub(super) fn check_page_access(vm: &Vm, realm: Gc<Realm>) -> ThrowCompletionOr<()> {
    if !realm_data(vm, realm).page_access_active.get() {
        return vm.throw_completion_with_message(ErrorKind::TypeError, "can't access dead object".to_owned());
    }
    Ok(())
}

fn define(vm: &Vm, object: Gc<Object>, name: &str, value: Value) {
    object.define_direct_property(vm, &PropertyKey::from_utf8(name), value, DEFAULT_ATTRIBUTES);
}

pub(super) fn install(vm: &Vm, realm: Gc<Realm>) {
    if realm_data(vm, realm).page_access_active.replace(true) {
        return;
    }
    let window = window_from_global_object(realm.global_object()).expect("content scripts run in a Window");
    let page = window.realm();
    let opaque_handler = Object::create(vm, page, None);
    let get = NativeFunction::create(
        vm,
        page,
        |vm, _| {
            let key = vm.argument(1).to_utf16_string_without_side_effects();
            let key = String::from_utf16_lossy(&key.to_utf16());
            vm.throw_completion_with_message(
                ErrorKind::Error,
                format!("Permission denied to access property \"{key}\""),
            )
        },
        2,
        &PropertyKey::from_utf8("get"),
        Some(page),
        None,
        None,
    );
    define(vm, opaque_handler, "get", Value::from_object(get.upcast::<Object>()));
    let (membrane, global) = Membrane::new(vm, realm, page, Some(opaque_handler));
    define(vm, realm.global_object(), "wrappedJSObject", Value::from_object(global));
    let node = interface_prototype_object(realm, web_bindings_node_interface_names[NodeClassId::Node.index()]);
    let key = PropertyKey::from_utf8("wrappedJSObject");
    let getter = NativeFunction::create(
        vm,
        membrane,
        |vm, m| {
            check_page_access(vm, m.api_script_realm)?;
            m.unwrap(vm, vm.this_value())
        },
        0,
        &key,
        Some(realm),
        Some("get"),
        None,
    );
    node.define_direct_accessor(
        vm,
        &key,
        Some(getter.upcast()),
        None,
        PropertyAttributes::new(Attribute::CONFIGURABLE),
    );

    let wrapper = native_function(
        vm,
        realm,
        membrane,
        |vm, m| Ok(m.wrap(vm, vm.argument(0))),
        "XPCNativeWrapper",
        1,
    );
    let unwrap = native_function(vm, realm, membrane, |vm, m| m.unwrap(vm, vm.argument(0)), "unwrap", 1);
    define(vm, wrapper.as_object(), "unwrap", unwrap);
    define(vm, realm.global_object(), "XPCNativeWrapper", wrapper);
    let clone = native_function(vm, realm, membrane, clone_into, "cloneInto", 3);
    define(vm, realm.global_object(), "cloneInto", clone);
}

fn clone_into(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let source = membrane.api_script_realm;
    let scope = membrane.unwrap(vm, vm.argument(1))?;
    let Some(target) = membrane.target(scope) else {
        return vm.throw_completion_with_message(ErrorKind::TypeError, "Expected a page scope".to_owned());
    };
    let page = target.as_object().shape().realm();
    if page != membrane.user_script_realm
        && (page == vm.empty_realm()
            || !wrapper_world_if_set_up(vm, page).is_some_and(|world| world.is_main_world())
            || !settings_object_of_realm(vm, page)
                .origin()
                .is_same_origin(&settings_object_of_realm(vm, source).origin()))
    {
        return vm.throw_completion_with_message(ErrorKind::Error, "Expected a same-origin page scope".to_owned());
    }
    let options = vm.argument(2);
    let option = |name| -> ThrowCompletionOr<bool> {
        Ok(options.is_object() && options.as_object().get(vm, &PropertyKey::from_utf8(name))?.to_boolean())
    };
    let functions = option("cloneFunctions")?;
    let reflectors = option("wrapReflectors")?;
    let clone = clone_with_local_objects(vm, source, page, vm.argument(0), |value| {
        if value.is_function() {
            if !functions {
                return vm
                    .throw_completion_with_message(
                        ErrorKind::Error,
                        "Permission denied to pass a Function via structured clone".to_owned(),
                    )
                    .map_err(Exception::from);
            }
            return Ok(Value::from_object(membrane.exported_function(
                vm,
                page,
                value.as_object(),
            )));
        }
        if reflectors && let Some(wrapper) = same_platform_object_in_realm(vm, page, value.as_object()) {
            return Ok(Value::from_object(wrapper));
        }
        vm.throw_completion_with_message(
            ErrorKind::Error,
            "Encountered unsupported value type writing stack-scoped structured clone".to_owned(),
        )
        .map_err(Exception::from)
    })
    .map_err(|error| error.throw_in_current_realm(vm))?;
    membrane.page_value(vm, clone)
}

pub(super) fn invoke(vm: &Vm, membrane: Membrane, function: Gc<Object>) -> ThrowCompletionOr<Value> {
    let source = membrane.api_script_realm;
    check_page_access(vm, source)?;
    let page = vm.current_realm().expect("a native function runs in a realm");
    let arguments = MarkedVec::with_capacity(vm, vm.argument_count());
    for index in 0..vm.argument_count() {
        arguments.push(vm.argument(index));
    }
    // Clone all arguments together so two references to the same object stay identical.
    let array = Value::from_object(Array::create_from_list(vm, page, &arguments).upcast::<Object>());
    let reject = |_| Err(Exception::type_error("Expected cloneable data"));
    let cloned =
        clone_with_local_objects(vm, page, source, array, reject).map_err(|error| error.throw_in_current_realm(vm))?;
    let args = MarkedVec::with_capacity(vm, arguments.len());
    for index in 0..arguments.len() {
        args.push(cloned.as_object().get(vm, &PropertyKey::from_number(index as u64))?);
    }
    let result = call(vm, Value::from_object(function), Value::UNDEFINED, &args.values());
    if let Ok(value) = result
        && let Ok(clone) = clone_with_local_objects(vm, source, page, value, reject)
    {
        return Ok(clone);
    }
    vm.throw_completion_with_message(ErrorKind::Error, "The content script callback failed".to_owned())
}
