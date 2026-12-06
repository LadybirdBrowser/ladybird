/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects that the bindings create in a realm on first use, which Web::Bindings::Intrinsics finds here by name:
//! the namespace objects, the interface prototype objects and the interface objects of the interfaces implemented in
//! C++, with the named properties objects, the iterator prototypes and the legacy factory functions, and the functions
//! of the [LegacyUnforgeable] attributes, which every wrapper in the realm shares.

use core::ffi::c_void;
use core::hash::BuildHasherDefault;
use std::collections::HashMap;

use ak::{FastHasher, Utf16FlyString};
use libjs_rust::api::{Gc, GcRefCell, JSObject, Object, Trace, Visitor, object_from_abi};

use crate::bindings::interface::realm_argument;
use crate::bindings::realm_data::realm_data;

type IntrinsicMap<K> = HashMap<K, Gc<Object>, BuildHasherDefault<FastHasher>>;

/// The kinds of the objects that Web::Bindings::Intrinsics keeps by name, as Web::Bindings::IntrinsicKind names them.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum IntrinsicKind {
    Namespace = 0,
    Prototype = 1,
    Constructor = 2,
}

/// The type of the accessor function of a [LegacyUnforgeable] attribute, as Web::Bindings::UnforgeableFunctionType
/// names them.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum UnforgeableFunctionType {
    Getter = 0,
    Setter = 1,
}

/// The objects that the bindings created in a realm, by their kind and name.
#[derive(Default, Trace)]
pub(crate) struct Intrinsics {
    objects: GcRefCell<IntrinsicMap<(IntrinsicKind, Utf16FlyString)>>,
    unforgeable_functions: GcRefCell<IntrinsicMap<(Utf16FlyString, Utf16FlyString, UnforgeableFunctionType)>>,
}

// SAFETY: A kind holds no cells.
unsafe impl Trace for IntrinsicKind {
    fn trace(&self, _: &mut Visitor) {}
}

// SAFETY: A type holds no cells.
unsafe impl Trace for UnforgeableFunctionType {
    fn trace(&self, _: &mut Visitor) {}
}

/// The object of the kind and name in the realm, or null if the bindings have yet to create it.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, and `name` the raw word of a live AK::Utf16FlyString.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_intrinsic(realm: *mut c_void, kind: IntrinsicKind, name: usize) -> *mut JSObject {
    // SAFETY: Guaranteed by the caller.
    let (vm, realm) = unsafe { realm_argument(realm) };
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { Utf16FlyString::from_raw_borrowed(name) };
    let data = realm_data(vm, realm);
    let objects = data.intrinsics.objects.borrow();
    objects
        .get(&(kind, name))
        .map_or(core::ptr::null_mut(), |object| object.as_ptr().cast())
}

/// Remembers the object as the one of the kind and name in the realm.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, `name` the raw word of a live AK::Utf16FlyString, and `object` a live
/// object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_set_intrinsic(
    realm: *mut c_void,
    kind: IntrinsicKind,
    name: usize,
    object: *mut JSObject,
) {
    // SAFETY: Guaranteed by the caller.
    let (vm, realm) = unsafe { realm_argument(realm) };
    // SAFETY: Guaranteed by the caller.
    let (name, object) = unsafe { (Utf16FlyString::from_raw_borrowed(name), object_from_abi(object)) };
    let data = realm_data(vm, realm);
    data.intrinsics.objects.borrow_mut(vm).insert((kind, name), object);
}

/// The accessor function of the type of the [LegacyUnforgeable] attribute of the interface in the realm, or null if
/// the bindings have yet to create it.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, and `interface_name` and `attribute_name` the raw words of live
/// AK::Utf16FlyStrings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_unforgeable_function(
    realm: *mut c_void,
    interface_name: usize,
    attribute_name: usize,
    function_type: UnforgeableFunctionType,
) -> *mut JSObject {
    // SAFETY: Guaranteed by the caller.
    let (vm, realm) = unsafe { realm_argument(realm) };
    // SAFETY: Guaranteed by the caller.
    let key = unsafe {
        (
            Utf16FlyString::from_raw_borrowed(interface_name),
            Utf16FlyString::from_raw_borrowed(attribute_name),
            function_type,
        )
    };
    let data = realm_data(vm, realm);
    let functions = data.intrinsics.unforgeable_functions.borrow();
    functions
        .get(&key)
        .map_or(core::ptr::null_mut(), |function| function.as_ptr().cast())
}

/// Remembers the function as the accessor function of the type of the [LegacyUnforgeable] attribute of the interface
/// in the realm.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, `interface_name` and `attribute_name` the raw words of live
/// AK::Utf16FlyStrings, and `function` a live function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_set_unforgeable_function(
    realm: *mut c_void,
    interface_name: usize,
    attribute_name: usize,
    function_type: UnforgeableFunctionType,
    function: *mut JSObject,
) {
    // SAFETY: Guaranteed by the caller.
    let (vm, realm) = unsafe { realm_argument(realm) };
    // SAFETY: Guaranteed by the caller.
    let (key, function) = unsafe {
        (
            (
                Utf16FlyString::from_raw_borrowed(interface_name),
                Utf16FlyString::from_raw_borrowed(attribute_name),
                function_type,
            ),
            object_from_abi(function),
        )
    };
    let data = realm_data(vm, realm);
    data.intrinsics
        .unforgeable_functions
        .borrow_mut(vm)
        .insert(key, function);
}
