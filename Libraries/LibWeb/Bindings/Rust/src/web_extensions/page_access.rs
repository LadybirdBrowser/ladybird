/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;
use libjs_rust::api::{
    Array, Attribute, DEFAULT_ATTRIBUTES, EcmascriptFunctionObject, ErrorKind, Gc, MarkedVec, NativeFunction, Object,
    PropertyAttributes, PropertyKey, Realm, ThrowCompletionOr, Value, Vm, call, construct,
};

use libweb_rust::dom::node_class::NodeClassId;

use super::user_scripts::{Membrane, native_function};
use crate::bindings::Exception;
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::interface_prototype_object;
use crate::bindings::realm_data::{is_of_another_world, realm_data, wrapper_world_if_set_up};
use crate::bindings::world::same_platform_object_in_realm;
use crate::bindings::wrapper::NODE_INTERFACE_NAMES;
use crate::html::environments::run_in_realm;
use crate::html::structured_serialize::clone_with_local_objects;

impl Membrane {
    fn wrap(self, vm: &Vm, value: Value) -> Value {
        let Some(target) = self.target(value) else {
            return value;
        };
        self.view_of(vm, target)
    }

    pub(crate) fn view_of(self, vm: &Vm, target: Value) -> Value {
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

pub(crate) fn check_page_access(vm: &Vm, realm: Gc<Realm>) -> ThrowCompletionOr<()> {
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
    realm_data(vm, realm).page_membrane.set(Some(membrane));
    define(vm, realm.global_object(), "wrappedJSObject", Value::from_object(global));
    let node = interface_prototype_object(realm, NODE_INTERFACE_NAMES[NodeClassId::Node.index()]);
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
    let export = native_function(vm, realm, membrane, export_function, "exportFunction", 3);
    define(vm, realm.global_object(), "exportFunction", export);
}

fn page_realm(vm: &Vm, membrane: &Membrane, target: Value) -> ThrowCompletionOr<Gc<Realm>> {
    let source = membrane.api_script_realm;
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
    Ok(page)
}

fn export_function(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let function = vm.argument(0);
    if !function.is_function() {
        return vm.throw_completion_with_message(ErrorKind::Error, "First argument must be a function".to_owned());
    }
    let scope = vm.argument(1);
    if !scope.is_object() {
        return vm.throw_completion_with_message(
            ErrorKind::TypeError,
            "Expected an object as the target scope".to_owned(),
        );
    }
    let options = vm.argument(2);
    let mut define_as = Value::UNDEFINED;
    if options.is_object() {
        define_as = options.as_object().get(vm, &PropertyKey::from_utf8("defineAs"))?;
        // Both settings accept a WindowProxy. Its wrapper enforces the origin checks on each access.
        options
            .as_object()
            .get(vm, &PropertyKey::from_utf8("allowCrossOriginArguments"))?;
    }
    let name = if define_as.is_undefined() {
        function
            .as_object()
            .downcast::<EcmascriptFunctionObject>()
            .map_or_else(|| PropertyKey::from_utf8(""), |f| PropertyKey::from(f.name()))
    } else if define_as.is_string() {
        PropertyKey::from_value(vm, define_as)?
    } else {
        return vm.throw_completion_with_message(ErrorKind::Error, "defineAs must be a string".to_owned());
    };
    let Some(target) = membrane.target(membrane.unwrap(vm, scope)?) else {
        if !define_as.is_undefined() {
            scope.as_object().create_data_property_or_throw(vm, &name, function)?;
        }
        return Ok(function);
    };
    let page = page_realm(vm, membrane, target)?;
    let exported = membrane.page_function(vm, page, function.as_object(), Some(&name));
    if !define_as.is_undefined() {
        run_in_realm(vm, page, || {
            target.as_object().create_data_property_or_throw(vm, &name, exported)
        })
        .map_err(|error| Exception::from(error).throw_in_current_realm(vm))?;
    }
    Ok(membrane.view_of(vm, exported))
}

pub(super) fn invoke_export(
    vm: &Vm,
    membrane: Membrane,
    function: Gc<Object>,
    constructing: bool,
) -> ThrowCompletionOr<Value> {
    check_page_access(vm, membrane.api_script_realm)?;
    let arguments = MarkedVec::with_capacity(vm, vm.argument_count());
    for index in 0..vm.argument_count() {
        arguments.push(membrane.view_of(vm, vm.argument(index)));
    }
    let function = Value::from_object(function);
    let result = if constructing {
        membrane
            .run_in_api_script(vm, || construct(vm, function.as_function(), &arguments.values(), None))
            .map(Value::from_object)
    } else {
        let this = if vm.this_value().is_nullish() {
            Value::from_object(membrane.api_script_realm.global_environment().global_this_value())
        } else {
            membrane.view_of(vm, vm.this_value())
        };
        membrane.run_in_api_script(vm, || call(vm, function, this, &arguments.values()))
    };
    let result = result.map_err(|_| {
        Exception::Dom("InvalidStateError", Utf16String::from_utf8("An exception was thrown"))
            .throw_in_current_realm(vm)
    })?;
    if result.is_object()
        && let Some(wrapper) = same_platform_object_in_realm(vm, membrane.user_script_realm, result.as_object())
    {
        return Ok(Value::from_object(wrapper));
    }
    membrane.into_page(vm, result)
}

fn clone_into(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let source = membrane.api_script_realm;
    let scope = membrane.unwrap(vm, vm.argument(1))?;
    let Some(target) = membrane.target(scope) else {
        return vm.throw_completion_with_message(ErrorKind::TypeError, "Expected a page scope".to_owned());
    };
    let page = page_realm(vm, membrane, target)?;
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
            // A clone of a page object can hold the page's own functions, which must never run with arguments of the
            // content script's realm.
            if is_of_another_world(vm, source, value.as_object().shape().realm()) {
                return Ok(value);
            }
            return Ok(membrane.page_function(vm, page, value.as_object(), None));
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

pub(super) fn invoke_clone(
    vm: &Vm,
    membrane: Membrane,
    function: Gc<Object>,
    constructing: bool,
) -> ThrowCompletionOr<Value> {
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
    // Cloning runs page getters, which can spin the event loop long enough for the extension to unload.
    check_page_access(vm, source)?;
    let function = Value::from_object(function);
    let result = if constructing {
        membrane
            .run_in_api_script(vm, || construct(vm, function.as_function(), &args.values(), None))
            .map(Value::from_object)
    } else {
        membrane.run_in_api_script(vm, || call(vm, function, Value::UNDEFINED, &args.values()))
    };
    if let Ok(value) = result
        && let Ok(clone) = clone_with_local_objects(vm, source, page, value, reject)
    {
        return Ok(clone);
    }
    vm.throw_completion_with_message(ErrorKind::Error, "The content script callback failed".to_owned())
}
