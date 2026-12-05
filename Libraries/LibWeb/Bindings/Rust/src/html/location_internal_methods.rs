/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The internal methods of Location objects, https://html.spec.whatwg.org/multipage/nav-history-apis.html#location-internal-methods,
//! as the hooks of the host class of their wrappers, and the steps that set a new Location object up.

use core::ffi::c_void;

use libjs_rust::api::{
    Gc, JSCompletion, JSGetCacheMetadata, JSHostObjectHooks, JSObject, JSPropertyDescriptor, JSPropertyKey,
    JSSetCacheMetadata, JSValue, JSValueSink, Must, Object, PropertyDescriptor, PropertyKey, PropertyLookupPhase,
    ThrowCompletionOr, Value, Vm, append_to_sink_of_hook, completion_into_abi, get_cache_metadata_lent_to_hook,
    lookup_phase_lent_to_hook, object_from_abi, property_descriptor_for_hook, property_descriptor_lent_to_hook,
    property_key_lent_to_hook, set_cache_metadata_lent_to_hook, wrappable_of,
};

use crate::bindings::cpp_cell::vm_of_cell;
use crate::html::cross_origin::{
    CrossOriginObject, cross_origin_get, cross_origin_get_own_property_helper, cross_origin_own_property_keys,
    cross_origin_property_fallback, cross_origin_security_error, cross_origin_set,
};

unsafe extern "C" {
    /// IsPlatformObjectSameOrigin(O) for the Location object, given as its Bindings::Wrappable.
    fn web_html_location_is_same_origin(location: *mut c_void) -> bool;

    /// What the hooks of every other platform object do for these.
    fn web_bindings_preserve_identity_of_platform_object(wrapper: *mut JSObject);
    fn web_bindings_finalize_platform_object(wrapper: *mut JSObject);
    fn web_bindings_preserve_wrapper_after_adding_an_own_property(wrapper: *mut JSObject);
}

/// The hooks of the host class of the wrappers of Location objects, which the generated C++ bindings name.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals, reason = "C++ names the hooks by this symbol")]
pub static web_html_location_wrapper_hooks: JSHostObjectHooks = JSHostObjectHooks {
    get_prototype_of: Some(get_prototype_of),
    set_prototype_of: Some(set_prototype_of),
    is_extensible: Some(is_extensible),
    prevent_extensions: Some(prevent_extensions),
    get_own_property: Some(get_own_property),
    define_own_property: Some(define_own_property),
    has_property: None,
    get: Some(get),
    set: Some(set),
    delete_property: Some(delete_property),
    own_property_keys: Some(own_property_keys),
    is_cacheable_for_inherited_property: None,
    error_data: None,
    finalize: Some(web_bindings_finalize_platform_object),
    get_indexed_value: None,
    preserve_identity: Some(web_bindings_preserve_identity_of_platform_object),
};

/// The wrapper that a hook runs on, and the VM.
///
/// # Safety
///
/// `wrapper` must be the live wrapper of a Location object that the runtime lent the hook.
#[inline(always)]
unsafe fn wrapper_and_vm<'a>(wrapper: *mut JSObject) -> (Gc<Object>, &'a Vm) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        (
            object_from_abi(wrapper),
            vm_of_cell(wrapper.cast_const().cast::<c_void>()),
        )
    }
}

/// IsPlatformObjectSameOrigin(this).
#[inline(always)]
fn is_platform_object_same_origin(wrapper: Gc<Object>) -> bool {
    let location = wrappable_of(&wrapper).expect("a wrapper of a Location holds the Location");
    // SAFETY: The wrapper keeps the Location alive.
    unsafe { web_html_location_is_same_origin(location.as_ptr()) }
}

// 7.10.5.1 [[GetPrototypeOf]] ( ), https://html.spec.whatwg.org/multipage/history.html#location-getprototypeof
unsafe extern "C" fn get_prototype_of(wrapper: *mut JSObject) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class.
    let (wrapper, vm) = unsafe { wrapper_and_vm(wrapper) };

    // 1. If IsPlatformObjectSameOrigin(this) is true, then return ! OrdinaryGetPrototypeOf(this).
    if is_platform_object_same_origin(wrapper) {
        return completion_into_abi(Ok(wrapper.ordinary_get_prototype_of(vm).must()));
    }

    // 2. Return null.
    completion_into_abi::<Option<Gc<Object>>>(Ok(None))
}

// 7.10.5.2 [[SetPrototypeOf]] ( V ), https://html.spec.whatwg.org/multipage/history.html#location-setprototypeof
unsafe extern "C" fn set_prototype_of(wrapper: *mut JSObject, prototype: *mut JSObject) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class, and null or a live prototype.
    let (wrapper, vm) = unsafe { wrapper_and_vm(wrapper) };
    let prototype = (!prototype.is_null()).then(|| {
        // SAFETY: As above.
        unsafe { object_from_abi(prototype) }
    });

    // 1. Return ! SetImmutablePrototype(this, V).
    completion_into_abi(Ok(wrapper.set_immutable_prototype(vm, prototype).must()))
}

// 7.10.5.3 [[IsExtensible]] ( ), https://html.spec.whatwg.org/multipage/history.html#location-isextensible
unsafe extern "C" fn is_extensible(_: *mut JSObject) -> JSCompletion {
    // 1. Return true.
    completion_into_abi(Ok(true))
}

// 7.10.5.4 [[PreventExtensions]] ( ), https://html.spec.whatwg.org/multipage/history.html#location-preventextensions
unsafe extern "C" fn prevent_extensions(_: *mut JSObject) -> JSCompletion {
    // 1. Return false.
    completion_into_abi(Ok(false))
}

// 7.10.5.5 [[GetOwnProperty]] ( P ), https://html.spec.whatwg.org/multipage/history.html#location-getownproperty
unsafe extern "C" fn get_own_property(
    wrapper: *mut JSObject,
    property_key: JSPropertyKey,
    out: *mut JSPropertyDescriptor,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class and a key, and a descriptor to write to.
    let (wrapper, vm, property_key) = unsafe {
        let (wrapper, vm) = wrapper_and_vm(wrapper);
        (wrapper, vm, property_key_lent_to_hook(&property_key))
    };
    let descriptor = location_get_own_property(vm, wrapper, property_key);
    if let Ok(descriptor) = &descriptor {
        // SAFETY: The runtime passes a descriptor to write to.
        unsafe { out.write(property_descriptor_for_hook(descriptor.as_ref())) };
    }
    completion_into_abi(descriptor.map(|_| ()))
}

fn location_get_own_property(
    vm: &Vm,
    wrapper: Gc<Object>,
    property_key: &PropertyKey,
) -> ThrowCompletionOr<Option<PropertyDescriptor>> {
    // 1. If IsPlatformObjectSameOrigin(this) is true, then:
    if is_platform_object_same_origin(wrapper) {
        // 1. Let desc be OrdinaryGetOwnProperty(this, P).
        let descriptor = wrapper.ordinary_get_own_property(vm, property_key).must();

        // 2. If the value of the [[DefaultProperties]] internal slot of this contains P, then set desc.[[Configurable]]
        //    to true.
        // NB: We don't do this, matching other engines and WPT, which report these properties as non-configurable.
        //     As written, this step lets OrdinaryDelete remove a default property, after which desc is undefined.
        //     Spec issue: https://github.com/whatwg/html/issues/4157

        // 3. Return desc.
        return Ok(descriptor);
    }

    // 2. Let property be CrossOriginGetOwnPropertyHelper(this, P).
    let property = cross_origin_get_own_property_helper(vm, wrapper, CrossOriginObject::Location, property_key);

    // 3. If property is not undefined, then return property.
    if property.is_some() {
        return Ok(property);
    }

    // 4. Return ? CrossOriginPropertyFallback(P).
    cross_origin_property_fallback(vm, property_key).map(Some)
}

// 7.10.5.6 [[DefineOwnProperty]] ( P, Desc ), https://html.spec.whatwg.org/multipage/history.html#location-defineownproperty
unsafe extern "C" fn define_own_property(
    wrapper: *mut JSObject,
    property_key: JSPropertyKey,
    descriptor: *mut JSPropertyDescriptor,
    precomputed_get_own_property: *const JSPropertyDescriptor,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class, a key, a present descriptor that it may write
    //         back, and null or the result of a [[GetOwnProperty]] it already ran.
    let (wrapper_pointer, (wrapper, vm), property_key, mut property_descriptor, precomputed_get_own_property) = unsafe {
        (
            wrapper,
            wrapper_and_vm(wrapper),
            property_key_lent_to_hook(&property_key),
            property_descriptor_lent_to_hook(&*descriptor).expect("the runtime passes a present descriptor"),
            precomputed_get_own_property
                .as_ref()
                .map(|precomputed| property_descriptor_lent_to_hook(precomputed)),
        )
    };

    // 1. If IsPlatformObjectSameOrigin(this) is true, then:
    let result = if is_platform_object_same_origin(wrapper) {
        // 1. If the value of the [[DefaultProperties]] internal slot of this contains P, then return false.
        // NB: This step only exists to compensate for [[GetOwnProperty]] reporting [[DefaultProperties]] as
        //     configurable, which we don't do. The default properties are non-configurable, so
        //     OrdinaryDefineOwnProperty already rejects any change to them. Spec issue:
        //     https://github.com/whatwg/html/issues/4157

        // 2. Return ? OrdinaryDefineOwnProperty(this, P, Desc).
        ordinary_define_own_property_and_preserve_wrapper_if_needed(
            vm,
            wrapper_pointer,
            wrapper,
            property_key,
            &mut property_descriptor,
            precomputed_get_own_property,
        )
    } else {
        // 2. Throw a "SecurityError" DOMException.
        Err(cross_origin_security_error(
            vm,
            "Can't define property '{}' on cross-origin object",
            property_key,
        ))
    };
    // SAFETY: The runtime passes a descriptor that the hook may write back.
    unsafe { descriptor.write(property_descriptor_for_hook(Some(&property_descriptor))) };
    completion_into_abi(result)
}

/// OrdinaryDefineOwnProperty, after which a wrapper that gained an own property keeps its identity, as it does for
/// every other platform object.
fn ordinary_define_own_property_and_preserve_wrapper_if_needed(
    vm: &Vm,
    wrapper_pointer: *mut JSObject,
    wrapper: Gc<Object>,
    property_key: &PropertyKey,
    property_descriptor: &mut PropertyDescriptor,
    precomputed_get_own_property: Option<Option<PropertyDescriptor>>,
) -> ThrowCompletionOr<bool> {
    let own_property = match precomputed_get_own_property {
        Some(own_property) => own_property,
        None => wrapper.ordinary_get_own_property(vm, property_key)?,
    };
    let already_had_own_property = own_property.is_some();
    let result = wrapper.ordinary_define_own_property(vm, property_key, property_descriptor, Some(&own_property))?;
    if result && !already_had_own_property {
        // SAFETY: The wrapper is the live wrapper of a Location object.
        unsafe { web_bindings_preserve_wrapper_after_adding_an_own_property(wrapper_pointer) };
    }
    Ok(result)
}

// 7.10.5.7 [[Get]] ( P, Receiver ), https://html.spec.whatwg.org/multipage/history.html#location-get
unsafe extern "C" fn get(
    wrapper: *mut JSObject,
    property_key: JSPropertyKey,
    receiver: JSValue,
    cache_metadata: *mut JSGetCacheMetadata,
    phase: u8,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class, a key and a receiver, and its cache metadata.
    let ((wrapper, vm), property_key, receiver, cache_metadata) = unsafe {
        (
            wrapper_and_vm(wrapper),
            property_key_lent_to_hook(&property_key),
            Value::from_raw(receiver),
            get_cache_metadata_lent_to_hook(cache_metadata),
        )
    };
    let phase = lookup_phase_lent_to_hook(phase);

    // 1. If IsPlatformObjectSameOrigin(this) is true, then return ? OrdinaryGet(this, P, Receiver).
    if is_platform_object_same_origin(wrapper) {
        let may_cache_lookup = matches!(phase, PropertyLookupPhase::OwnProperty);
        let cache_metadata = if may_cache_lookup { cache_metadata } else { None };
        return completion_into_abi(wrapper.ordinary_get(vm, property_key, receiver, cache_metadata, phase));
    }

    // 2. Return ? CrossOriginGet(this, P, Receiver).
    completion_into_abi(cross_origin_get(vm, &wrapper, property_key, receiver))
}

// 7.10.5.8 [[Set]] ( P, V, Receiver ), https://html.spec.whatwg.org/multipage/history.html#location-set
unsafe extern "C" fn set(
    wrapper: *mut JSObject,
    property_key: JSPropertyKey,
    value: JSValue,
    receiver: JSValue,
    cache_metadata: *mut JSSetCacheMetadata,
    phase: u8,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class, a key, a value and a receiver, and its cache
    //         metadata.
    let ((wrapper, vm), property_key, value, receiver, cache_metadata) = unsafe {
        (
            wrapper_and_vm(wrapper),
            property_key_lent_to_hook(&property_key),
            Value::from_raw(value),
            Value::from_raw(receiver),
            set_cache_metadata_lent_to_hook(cache_metadata),
        )
    };
    let phase = lookup_phase_lent_to_hook(phase);

    // 1. If IsPlatformObjectSameOrigin(this) is true, then return ? OrdinarySet(this, P, V, Receiver).
    if is_platform_object_same_origin(wrapper) {
        let may_cache_lookup = matches!(phase, PropertyLookupPhase::OwnProperty);
        let cache_metadata = if may_cache_lookup { cache_metadata } else { None };
        return completion_into_abi(wrapper.ordinary_set(vm, property_key, value, receiver, cache_metadata, phase));
    }

    // 2. Return ? CrossOriginSet(this, P, V, Receiver).
    completion_into_abi(cross_origin_set(vm, &wrapper, property_key, value, receiver))
}

// 7.10.5.9 [[Delete]] ( P ), https://html.spec.whatwg.org/multipage/history.html#location-delete
unsafe extern "C" fn delete_property(wrapper: *mut JSObject, property_key: JSPropertyKey) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class and a key.
    let ((wrapper, vm), property_key) = unsafe { (wrapper_and_vm(wrapper), property_key_lent_to_hook(&property_key)) };

    // 1. If IsPlatformObjectSameOrigin(this) is true, then return ? OrdinaryDelete(this, P).
    if is_platform_object_same_origin(wrapper) {
        return completion_into_abi(wrapper.ordinary_delete(vm, property_key));
    }

    // 2. Throw a "SecurityError" DOMException.
    completion_into_abi::<bool>(Err(cross_origin_security_error(
        vm,
        "Can't delete property '{}' on cross-origin object",
        property_key,
    )))
}

// 7.10.5.10 [[OwnPropertyKeys]] ( ), https://html.spec.whatwg.org/multipage/history.html#location-ownpropertykeys
unsafe extern "C" fn own_property_keys(wrapper: *mut JSObject, keys: *mut JSValueSink) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live wrapper of its class.
    let (wrapper, vm) = unsafe { wrapper_and_vm(wrapper) };
    // SAFETY: The runtime passes the sink of the call.
    let append = |key: Value| unsafe { append_to_sink_of_hook(keys, key) };

    // 1. If IsPlatformObjectSameOrigin(this) is true, then return OrdinaryOwnPropertyKeys(this).
    if is_platform_object_same_origin(wrapper) {
        let own_keys = wrapper.ordinary_own_property_keys(vm).must();
        for index in 0..own_keys.len() {
            append(own_keys.get(index).expect("the index is in bounds"));
        }
        return completion_into_abi(Ok(()));
    }

    // 2. Return CrossOriginOwnPropertyKeys(this).
    cross_origin_own_property_keys(vm, CrossOriginObject::Location, append);
    completion_into_abi(Ok(()))
}

/// The steps that set up a new Location object, after its wrapper has its unforgeable attributes, for the generated
/// C++ bindings, which create the wrapper.
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-location-interface
///
/// # Safety
///
/// `wrapper` must be the live wrapper of a Location object that was just created.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_initialize_location_object(wrapper: *mut JSObject) {
    // SAFETY: Guaranteed by the caller.
    let (wrapper, vm) = unsafe { wrapper_and_vm(wrapper) };
    let realm = wrapper.shape().realm();

    // 2. Let valueOf be location's relevant realm.[[Intrinsics]].[[%Object.prototype.valueOf%]].
    let value_of_key = PropertyKey::from_utf8("valueOf");
    let value_of_function = realm
        .intrinsics()
        .object_prototype(vm)
        .get_without_side_effects(vm, &value_of_key);

    // 3. Perform ! location.[[DefineOwnProperty]]("valueOf", { [[Value]]: valueOf, [[Writable]]: false,
    //    [[Enumerable]]: false, [[Configurable]]: false }).
    let mut value_of_property_descriptor = PropertyDescriptor {
        value: Some(value_of_function),
        writable: Some(false),
        enumerable: Some(false),
        configurable: Some(false),
        ..Default::default()
    };

    // NB: The spec initializes Location non-lazily, so this creation-time define always observes a same-origin
    //     Location. Pass the known-absent current descriptor explicitly because our lazy initialization may otherwise
    //     make OrdinaryDefineOwnProperty ask Location's custom [[GetOwnProperty]], which can take the cross-origin path.
    let no_current_property = None;
    wrapper
        .ordinary_define_own_property(
            vm,
            &value_of_key,
            &mut value_of_property_descriptor,
            Some(&no_current_property),
        )
        .must();

    // 4. Perform ! location.[[DefineOwnProperty]](%Symbol.toPrimitive%, { [[Value]]: undefined, [[Writable]]: false,
    //    [[Enumerable]]: false, [[Configurable]]: false }).
    let mut to_primitive_property_descriptor = PropertyDescriptor {
        value: Some(Value::UNDEFINED),
        writable: Some(false),
        enumerable: Some(false),
        configurable: Some(false),
        ..Default::default()
    };
    wrapper
        .ordinary_define_own_property(
            vm,
            &PropertyKey::from(vm.well_known_symbols().to_primitive),
            &mut to_primitive_property_descriptor,
            Some(&no_current_property),
        )
        .must();

    // 5. Set the value of the [[DefaultProperties]] internal slot of location to location.[[OwnPropertyKeys]]().
    // NB: [[DefaultProperties]] is only consulted by [[GetOwnProperty]] and [[DefineOwnProperty]] steps that we don't
    //     implement, see https://github.com/whatwg/html/issues/4157.
}
