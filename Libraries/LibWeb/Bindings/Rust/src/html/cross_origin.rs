/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The cross-origin abstract operations of Window and Location objects,
//! https://html.spec.whatwg.org/multipage/nav-history-apis.html#cross-origin-objects, which the security check of the
//! bindings and the internal methods of Location and WindowProxy objects run. LibWeb's C++ code keeps the Window objects,
//! and the maps of the [[CrossOriginPropertyDescriptorMap]] internal slot, whose entries this module makes and reads.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    Gc, Object, PrimitiveString, PropertyDescriptor, PropertyKey, RawNativeFunction, Throw, ThrowCompletionOr,
    Utf16View, Value, Vm, call, host_data_of, set_host_data, utf16_formatted,
};

use crate::bindings::Exception;
use crate::bindings::conversions::window_proxy_from_object;
use crate::bindings::dom_event_target::WindowOrRemoteWindow;
use crate::bindings::environment_settings_object::{current_settings_object, relevant_settings_object};
#[cfg(web_idl_bindings)]
use crate::bindings::generated;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{SecurityCheckType, implementation_if_wrapper};
use crate::html::location::Location;
use crate::html::window_proxy::window_proxy_core;

unsafe extern "C" {
    /// A new, empty HTML::CrossOriginPropertyDescriptorMap.
    fn web_html_create_cross_origin_property_descriptor_map() -> NonNull<c_void>;

    /// The entry of the map whose key is crossOriginKey, made of the current realm, the relevant settings object (null
    /// for a Window hosted by another process) and the index of the property of the entry of CrossOriginProperties(O),
    /// as its two values, if it contains one.
    fn web_html_cross_origin_property_descriptor_map_get(
        map: *mut c_void,
        current_realm: *mut c_void,
        relevant_settings_object: *mut c_void,
        property: u8,
        first: &mut u64,
        second: &mut u64,
    ) -> bool;

    /// Creates an entry in the map with key crossOriginKey, made as for the above, and the two values.
    fn web_html_cross_origin_property_descriptor_map_set(
        map: *mut c_void,
        current_realm: *mut c_void,
        relevant_settings_object: *mut c_void,
        property: u8,
        first: u64,
        second: u64,
    );
}

/// The value of the [[CrossOriginPropertyDescriptorMap]] internal slot of O, a HTML::CrossOriginPropertyDescriptorMap,
/// with O's relevant settings object, which is part of the key of each entry.
///
/// A Location holds the map for all of its wrappers, and a Window object holds its own in its host data. For a Window
/// hosted by another process, O is the WindowProxy object, whose HTML::WindowProxy holds the map. The relevant settings
/// object of that Window lives in the process hosting it, and is the same for every entry, so it is null.
fn cross_origin_property_descriptor_map(platform_object: Gc<Object>) -> (*mut c_void, *mut c_void) {
    if let Some(window_proxy) = window_proxy_from_object(platform_object) {
        let window_proxy = window_proxy_core(&window_proxy);
        assert!(
            window_proxy.remote_window().is_some(),
            "only the WindowProxy of a Window hosted by another process is O"
        );
        let map = window_proxy
            .remote_cross_origin_property_descriptor_map()
            .unwrap_or_else(|| {
                // SAFETY: C++ returns a live map, which the WindowProxy keeps alive once it holds it.
                unsafe {
                    let map = web_html_create_cross_origin_property_descriptor_map();
                    window_proxy.set_remote_cross_origin_property_descriptor_map(Some(map));
                    map
                }
            });
        return (map.as_ptr(), core::ptr::null_mut());
    }
    let location = implementation_if_wrapper::<Location>(platform_object);
    let existing_map = match &location {
        Some(location) => location.cross_origin_property_descriptor_map.get(),
        None => host_data_of(&platform_object),
    };
    let map = existing_map.unwrap_or_else(|| {
        // SAFETY: C++ returns a live map, which the Location or the object keeps alive once it holds it.
        let map = unsafe { web_html_create_cross_origin_property_descriptor_map() };
        match &location {
            // SAFETY: The map is a live cell.
            Some(location) => unsafe { location.cross_origin_property_descriptor_map.set(Some(map)) },
            // SAFETY: The map is a live cell, and nothing else lives in the host data of a Window object.
            None => unsafe { set_host_data(&platform_object, Some(map)) },
        }
        map
    });
    // NB: The relevant settings object of O, as the key identifies it, is the settings object of its realm.
    (map.as_ptr(), relevant_settings_object(platform_object).as_ptr())
}

/// Whether O is a Location or a Window object, which is all that the cross-origin abstract operations need to know of
/// it besides its identity. For a Window hosted by another process, O is the WindowProxy object.
#[derive(Clone, Copy)]
pub(crate) enum CrossOriginObject {
    Location,
    Window,
}

/// An entry of CrossOriginProperties(O), whose [[NeedsGet]] and [[NeedsSet]] are either both present or both absent.
struct CrossOriginProperty {
    property: &'static str,
    needs_get: Option<bool>,
    needs_set: Option<bool>,
    /// The length of the function of the IDL operation of an entry without [[NeedsGet]] and [[NeedsSet]].
    method_length: i32,
}

impl CrossOriginProperty {
    const fn method(property: &'static str, length: i32) -> Self {
        Self {
            property,
            needs_get: None,
            needs_set: None,
            method_length: length,
        }
    }

    const fn attribute(property: &'static str, needs_get: bool, needs_set: bool) -> Self {
        Self {
            property,
            needs_get: Some(needs_get),
            needs_set: Some(needs_set),
            method_length: 0,
        }
    }
}

// 7.2.3.1 CrossOriginProperties ( O ), https://html.spec.whatwg.org/multipage/browsers.html#crossoriginproperties-(-o-)
// 1. Assert: O is a Location or Window object.
// 2. If O is a Location object, then return « { [[Property]]: "href", [[NeedsGet]]: false, [[NeedsSet]]: true },
//    { [[Property]]: "replace" } ».
const LOCATION_CROSS_ORIGIN_PROPERTIES: [CrossOriginProperty; 2] = [
    CrossOriginProperty::attribute("href", false, true),
    CrossOriginProperty::method("replace", 1),
];

// 3. Return « { [[Property]]: "window", [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]: "self",
//    [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]: "location", [[NeedsGet]]: true, [[NeedsSet]]: true },
//    { [[Property]]: "close" }, { [[Property]]: "closed", [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]:
//    "focus" }, { [[Property]]: "blur" }, { [[Property]]: "frames", [[NeedsGet]]: true, [[NeedsSet]]: false },
//    { [[Property]]: "length", [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]: "top", [[NeedsGet]]: true,
//    [[NeedsSet]]: false }, { [[Property]]: "opener", [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]:
//    "parent", [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]: "postMessage" } ».
const WINDOW_CROSS_ORIGIN_PROPERTIES: [CrossOriginProperty; 13] = [
    CrossOriginProperty::attribute("window", true, false),
    CrossOriginProperty::attribute("self", true, false),
    CrossOriginProperty::attribute("location", true, true),
    CrossOriginProperty::method("close", 0),
    CrossOriginProperty::attribute("closed", true, false),
    CrossOriginProperty::method("focus", 0),
    CrossOriginProperty::method("blur", 0),
    CrossOriginProperty::attribute("frames", true, false),
    CrossOriginProperty::attribute("length", true, false),
    CrossOriginProperty::attribute("top", true, false),
    CrossOriginProperty::attribute("opener", true, false),
    CrossOriginProperty::attribute("parent", true, false),
    CrossOriginProperty::method("postMessage", 1),
];

fn cross_origin_properties(object: CrossOriginObject) -> &'static [CrossOriginProperty] {
    match object {
        CrossOriginObject::Location => &LOCATION_CROSS_ORIGIN_PROPERTIES,
        CrossOriginObject::Window => &WINDOW_CROSS_ORIGIN_PROPERTIES,
    }
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#integration-with-idl
pub(crate) fn perform_a_security_check(
    vm: &Vm,
    platform_object: Value,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<()> {
    // 1. If platformObject is not a Window or Location object, then return.
    if !platform_object.is_object() {
        return Ok(());
    }

    // NB: Steps 2 and 3 can only throw if platformObject is not same origin-domain with the current settings object, so
    //     check that first to avoid computing CrossOriginProperties(platformObject) for same-origin access.
    let Some(object) = cross_origin_object(platform_object.as_object()) else {
        return Ok(());
    };
    perform_a_cross_origin_security_check(vm, cross_origin_properties(object), identifier, check_type)
}

/// The kind of object, if it is a Location or Window that is not same origin-domain with the current settings object.
fn cross_origin_object(object: Gc<Object>) -> Option<CrossOriginObject> {
    if let Some(location) = implementation_if_wrapper::<Location>(object) {
        return (!location.is_platform_object_same_origin()).then_some(CrossOriginObject::Location);
    }
    // NB: A WindowProxy is checked against its [[Window]].
    let window = WindowOrRemoteWindow::of_object(object)?;
    (!is_platform_object_same_origin(window)).then_some(CrossOriginObject::Window)
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#isplatformobjectsameorigin-(-o-)
#[inline(always)]
pub(crate) fn is_platform_object_same_origin(window: WindowOrRemoteWindow) -> bool {
    // 1. Return true if the current settings object's origin is same origin-domain with O's relevant settings object's
    //    origin, and false otherwise.
    match window {
        WindowOrRemoteWindow::Window(window) => {
            // SAFETY: The Window is live.
            let window = unsafe { CppWindow::from_raw(NonNull::from(window.cell()).as_ptr().cast()) };
            let current_settings_object = current_settings_object(Vm::of_this_thread());
            let relevant_settings_object = window.relevant_settings_object();
            // OPTIMIZATION: An origin is same origin-domain with itself.
            current_settings_object.as_ptr() == relevant_settings_object.as_ptr()
                || current_settings_object
                    .origin()
                    .is_same_origin_domain(&relevant_settings_object.origin())
        }
        // NB: O's relevant settings object lives in the process hosting the Window. A document same origin-domain with
        //     it is hosted there too, so no document of this process is.
        WindowOrRemoteWindow::RemoteWindow(_) => false,
    }
}

/// Steps 2 and 3 of performing a security check on a platform object that is not same origin-domain with the current
/// settings object, given CrossOriginProperties(platformObject).
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#integration-with-idl
fn perform_a_cross_origin_security_check(
    vm: &Vm,
    properties: &[CrossOriginProperty],
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<()> {
    // 2. For each e of CrossOriginProperties(platformObject):
    for entry in properties {
        // 1. If SameValue(e.[[Property]], identifier) is true:
        if entry.property != identifier {
            continue;
        }

        match check_type {
            // 1. If type is "method" and e has neither [[NeedsGetter]] nor [[NeedsSetter]], then return.
            SecurityCheckType::Method if entry.needs_get.is_none() && entry.needs_set.is_none() => return Ok(()),
            // 2. Otherwise, if type is "getter" and e.[[NeedsGetter]] is true, then return.
            SecurityCheckType::Getter if entry.needs_get == Some(true) => return Ok(()),
            // 3. Otherwise, if type is "setter" and e.[[NeedsSetter]] is true, then return.
            SecurityCheckType::Setter if entry.needs_set == Some(true) => return Ok(()),
            _ => {}
        }
    }

    // 3. If IsPlatformObjectSameOrigin(platformObject) is false, then throw a "SecurityError" DOMException.
    let message = Utf16String::from_utf8(&format!("Can't access property '{identifier}' on cross-origin object"));
    Err(Exception::Dom("SecurityError", message).throw_in_current_realm(vm))
}

/// The function, created in the current realm, that performs the same steps as the IDL operation, or the getter or
/// setter of the IDL attribute, of the property of an entry of CrossOriginProperties(O).
fn create_cross_origin_function(
    vm: &Vm,
    object: CrossOriginObject,
    entry: &CrossOriginProperty,
    kind: SecurityCheckType,
) -> Gc<RawNativeFunction> {
    // NB: The generated bindings implement the functions, which a build of the crate on its own leaves out.
    #[cfg(web_idl_bindings)]
    let behaviour = match object {
        CrossOriginObject::Location => generated::location::cross_origin_function(entry.property, kind),
        CrossOriginObject::Window => generated::window::cross_origin_function(entry.property, kind),
    };
    #[cfg(not(web_idl_bindings))]
    let behaviour = {
        fn unavailable<T>(_: CrossOriginObject) -> T {
            unreachable!("only the generated bindings implement the cross-origin functions")
        }
        unavailable(object)
    };
    let (length, prefix) = match kind {
        SecurityCheckType::Method => (entry.method_length, None),
        SecurityCheckType::Getter => (0, Some("get")),
        SecurityCheckType::Setter => (1, Some("set")),
    };
    RawNativeFunction::create(
        vm,
        behaviour,
        length,
        &PropertyKey::from_utf8(entry.property),
        None,
        prefix,
        None,
    )
}

/// A function or undefined, as the value of a descriptor in the [[CrossOriginPropertyDescriptorMap]].
fn optional_function_value(function: Option<Gc<RawNativeFunction>>) -> Value {
    function.map_or(Value::UNDEFINED, Value::from_object)
}

// 7.2.3.2 CrossOriginPropertyFallback ( P ), https://html.spec.whatwg.org/multipage/browsers.html#crossoriginpropertyfallback-(-p-)
pub(crate) fn cross_origin_property_fallback(
    vm: &Vm,
    property_key: &PropertyKey,
) -> ThrowCompletionOr<PropertyDescriptor> {
    // 1. If P is "then", @@toStringTag, @@hasInstance, or @@isConcatSpreadable, then return PropertyDescriptor {
    //    [[Value]]: undefined, [[Writable]]: false, [[Enumerable]]: false, [[Configurable]]: true }.
    let property_key_is_then =
        property_key.is_string() && Utf16View::of_fly_string(property_key.as_string()) == Utf16View::Ascii(b"then");
    let property_key_is_allowed_symbol = property_key.is_symbol() && {
        let symbol = property_key.as_symbol();
        let well_known_symbols = vm.well_known_symbols();
        symbol == well_known_symbols.to_string_tag
            || symbol == well_known_symbols.has_instance
            || symbol == well_known_symbols.is_concat_spreadable
    };
    if property_key_is_then || property_key_is_allowed_symbol {
        return Ok(PropertyDescriptor {
            value: Some(Value::UNDEFINED),
            writable: Some(false),
            enumerable: Some(false),
            configurable: Some(true),
            ..Default::default()
        });
    }

    // 2. Throw a "SecurityError" DOMException.
    Err(cross_origin_security_error(
        vm,
        "Can't access property '{}' on cross-origin object",
        property_key,
    ))
}

/// A "SecurityError" DOMException, thrown in the current realm, with the message about the property.
#[cold]
pub(crate) fn cross_origin_security_error(vm: &Vm, message: &str, property_key: &PropertyKey) -> Throw {
    Exception::Dom("SecurityError", utf16_formatted(message, &[property_key])).throw_in_current_realm(vm)
}

// 7.2.3.4 CrossOriginGetOwnPropertyHelper ( O, P ), https://html.spec.whatwg.org/multipage/nav-history-apis.html#crossorigingetownpropertyhelper-(-o,-p-)
pub(crate) fn cross_origin_get_own_property_helper(
    vm: &Vm,
    platform_object: Gc<Object>,
    object: CrossOriginObject,
    property_key: &PropertyKey,
) -> Option<PropertyDescriptor> {
    // 1. Let crossOriginKey be a tuple consisting of the current settings object, O's relevant settings object, and P.
    // NB: C++ makes the key from the index of the entry of CrossOriginProperties(O) whose property is P, as only such
    //     a P has an entry in the map.

    // NB: SameValue(e.[[Property]], P) can never be true at step 2.1 if P is not a string due to the different type, so
    //     we can return early.
    if !property_key.is_string() {
        return None;
    }
    let property_key_string = Utf16View::of_fly_string(property_key.as_string());

    // 2. For each e of CrossOriginProperties(O):
    for (index, entry) in cross_origin_properties(object).iter().enumerate() {
        if property_key_string != Utf16View::Ascii(entry.property.as_bytes()) {
            continue;
        }
        let index = index as u8;
        let (map, relevant_settings_object) = cross_origin_property_descriptor_map(platform_object);
        let current_realm = vm.current_realm().expect("there is a current realm").as_ptr().cast();

        // 1. If the value of the [[CrossOriginPropertyDescriptorMap]] internal slot of O contains an entry whose key
        //    equals crossOriginKey, then return that entry's value.
        let (mut first, mut second) = (0, 0);
        // SAFETY: The map, the realm and the settings object are null or live, and the two values are what the map
        //         holds.
        if unsafe {
            web_html_cross_origin_property_descriptor_map_get(
                map,
                current_realm,
                relevant_settings_object,
                index,
                &mut first,
                &mut second,
            )
        } {
            // SAFETY: The map holds the values of a descriptor that this function made, which it keeps alive.
            let (first, second) = unsafe { (Value::from_raw(first), Value::from_raw(second)) };
            return Some(cross_origin_descriptor(entry, first, second));
        }

        // 2. Let originalDesc be OrdinaryGetOwnProperty(O, P).
        // NB: originalDesc might have been replaced by page script, for example via [Replaceable], so the functions
        //     below run the steps of the IDL member directly instead of reading originalDesc.

        // 3. Let crossOriginDesc be undefined.
        let (first, second);

        // 4. If e.[[NeedsGet]] and e.[[NeedsSet]] are absent, then:
        if entry.needs_get.is_none() && entry.needs_set.is_none() {
            // 1. Let value be originalDesc.[[Value]].
            // 2. If IsCallable(value) is true, then set value to an anonymous built-in function, created in the
            //    current Realm Record, that performs the same steps as the IDL operation P on object O.
            let value = create_cross_origin_function(vm, object, entry, SecurityCheckType::Method);

            // 3. Set crossOriginDesc to PropertyDescriptor { [[Value]]: value, [[Enumerable]]: false, [[Writable]]:
            //    false, [[Configurable]]: true }.
            first = Value::from_object(value);
            second = Value::UNDEFINED;
        }
        // 5. Otherwise:
        else {
            // 1. Let crossOriginGet be undefined.
            // 2. If e.[[NeedsGet]] is true, then set crossOriginGet to an anonymous built-in function, created in the
            //    current Realm Record, that performs the same steps as the getter of the IDL attribute P on object O.
            let cross_origin_get = (entry.needs_get == Some(true))
                .then(|| create_cross_origin_function(vm, object, entry, SecurityCheckType::Getter));

            // 3. Let crossOriginSet be undefined.
            // 4. If e.[[NeedsSet]] is true, then set crossOriginSet to an anonymous built-in function, created in the
            //    current Realm Record, that performs the same steps as the setter of the IDL attribute P on object O.
            let cross_origin_set = (entry.needs_set == Some(true))
                .then(|| create_cross_origin_function(vm, object, entry, SecurityCheckType::Setter));

            // 5. Set crossOriginDesc to PropertyDescriptor { [[Get]]: crossOriginGet, [[Set]]: crossOriginSet,
            //    [[Enumerable]]: false, [[Configurable]]: true }.
            first = optional_function_value(cross_origin_get);
            second = optional_function_value(cross_origin_set);
        }

        // 6. Create an entry in the value of the [[CrossOriginPropertyDescriptorMap]] internal slot of O with key
        //    crossOriginKey and value crossOriginDesc.
        // SAFETY: The map, the realm and the settings object are null or live. Creating the functions ran no script, so
        //         the map is still that of O.
        unsafe {
            web_html_cross_origin_property_descriptor_map_set(
                map,
                current_realm,
                relevant_settings_object,
                index,
                first.to_raw(),
                second.to_raw(),
            );
        }

        // 7. Return crossOriginDesc.
        return Some(cross_origin_descriptor(entry, first, second));
    }

    // 3. Return undefined.
    None
}

/// The descriptor of an entry of CrossOriginProperties(O) whose values the [[CrossOriginPropertyDescriptorMap]] holds:
/// the [[Value]] of a method, or the [[Get]] and [[Set]] of an attribute.
fn cross_origin_descriptor(entry: &CrossOriginProperty, first: Value, second: Value) -> PropertyDescriptor {
    let optional_function = |value: Value| value.is_object().then(|| value.as_function());
    if entry.needs_get.is_none() && entry.needs_set.is_none() {
        return PropertyDescriptor {
            value: Some(first),
            writable: Some(false),
            enumerable: Some(false),
            configurable: Some(true),
            ..Default::default()
        };
    }
    PropertyDescriptor {
        get: Some(optional_function(first)),
        set: Some(optional_function(second)),
        enumerable: Some(false),
        configurable: Some(true),
        ..Default::default()
    }
}

// 7.2.3.5 CrossOriginGet ( O, P, Receiver ), https://html.spec.whatwg.org/multipage/browsers.html#crossoriginget-(-o,-p,-receiver-)
pub(crate) fn cross_origin_get(
    vm: &Vm,
    object: &Object,
    property_key: &PropertyKey,
    receiver: Value,
) -> ThrowCompletionOr<Value> {
    // 1. Let desc be ? O.[[GetOwnProperty]](P).
    // 2. Assert: desc is not undefined.
    let descriptor = object
        .internal_get_own_property(vm, property_key)?
        .expect("[[GetOwnProperty]] of a cross-origin object returns a descriptor or throws");

    // 3. If IsDataDescriptor(desc) is true, then return desc.[[Value]].
    if descriptor.is_data_descriptor() {
        return Ok(descriptor.value.expect("a data descriptor has a value"));
    }

    // 4. Assert: IsAccessorDescriptor(desc) is true.
    assert!(descriptor.is_accessor_descriptor());

    // 5. Let getter be desc.[[Get]].
    // 6. If getter is undefined, then throw a "SecurityError" DOMException.
    let Some(Some(getter)) = descriptor.get else {
        return Err(cross_origin_security_error(
            vm,
            "Can't get property '{}' on cross-origin object",
            property_key,
        ));
    };

    // 7. Return ? Call(getter, Receiver).
    call(vm, Value::from_object(getter), receiver, &[])
}

// 7.2.3.6 CrossOriginSet ( O, P, V, Receiver ), https://html.spec.whatwg.org/multipage/browsers.html#crossoriginset-(-o,-p,-v,-receiver-)
pub(crate) fn cross_origin_set(
    vm: &Vm,
    object: &Object,
    property_key: &PropertyKey,
    value: Value,
    receiver: Value,
) -> ThrowCompletionOr<bool> {
    // 1. Let desc be ? O.[[GetOwnProperty]](P).
    // 2. Assert: desc is not undefined.
    let descriptor = object
        .internal_get_own_property(vm, property_key)?
        .expect("[[GetOwnProperty]] of a cross-origin object returns a descriptor or throws");

    // 3. If desc.[[Set]] is present and its value is not undefined, then:
    if let Some(Some(setter)) = descriptor.set {
        // 1. Perform ? Call(desc.[[Set]], Receiver, « V »).
        call(vm, Value::from_object(setter), receiver, &[value])?;

        // 2. Return true.
        return Ok(true);
    }

    // 4. Throw a "SecurityError" DOMException.
    Err(cross_origin_security_error(
        vm,
        "Can't set property '{}' on cross-origin object",
        property_key,
    ))
}

// 7.2.3.7 CrossOriginOwnPropertyKeys ( O ), https://html.spec.whatwg.org/multipage/browsers.html#crossoriginownpropertykeys-(-o-)
pub(crate) fn cross_origin_own_property_keys(vm: &Vm, object: CrossOriginObject, mut append: impl FnMut(Value)) {
    // 1. Let keys be a new empty List.
    // 2. For each e of CrossOriginProperties(O), append e.[[Property]] to keys.
    for entry in cross_origin_properties(object) {
        append(Value::from_string(PrimitiveString::create_from_utf8(
            vm,
            entry.property,
        )));
    }

    // 3. Return the concatenation of keys and « "then", @@toStringTag, @@hasInstance, @@isConcatSpreadable ».
    append(Value::from_string(PrimitiveString::create_from_utf8(vm, "then")));
    let well_known_symbols = vm.well_known_symbols();
    append(Value::from_symbol(well_known_symbols.to_string_tag));
    append(Value::from_symbol(well_known_symbols.has_instance));
    append(Value::from_symbol(well_known_symbols.is_concat_spreadable));
}
