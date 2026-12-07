/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects that the bindings create in a realm on first use, which Web::Bindings::Intrinsics finds here by name:
//! the namespace objects, the interface prototype objects and the interface objects of the interfaces implemented in
//! C++, with the named properties objects, the iterator prototypes and the legacy factory functions, and the functions
//! of the [LegacyUnforgeable] attributes, which every wrapper in the realm shares. The interface prototype objects are
//! also in a table by the value of their interface's Web::Bindings::InterfaceName, which each new wrapper reads, next
//! to the shape that new wrappers of the interface share.

use core::ffi::c_void;
use core::hash::BuildHasherDefault;
use core::ptr::NonNull;
use std::collections::HashMap;

use ak::{FastHasher, Utf16FlyString};
use libjs_rust::api::{
    Attribute, ErrorKind, ErrorType, Gc, GcRefCell, HostFunction, HostObject, HostObjectAllocator,
    JS_HOST_CLASS_FUNCTION, JS_HOST_CLASS_HAS_CONSTRUCTOR, JS_HOST_CLASS_OBJECT, JSCompletion, JSHostClass,
    JSHostFunctionHooks, JSObject, JSVM, Object, PrimitiveString, PropertyAttributes, PropertyKey, RawNativeFunction,
    RawNativeFunctionPointer, Realm, Shape, Trace, Value, Visitor, Vm, completion_from_abi, completion_into_abi,
    host_class_of, object_from_abi, vm_from_abi,
};

use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::interface::realm_argument;
use crate::bindings::realm_data::{RealmData, realm_data};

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
    /// The table of interfaces, by the value of Web::Bindings::InterfaceName, which is empty until the first interface
    /// is added to it.
    /// OPTIMIZATION: Each new wrapper needs the interface prototype object of its interface, which the table gives by
    ///               the value of InterfaceName, without making a fly string of the name and hashing it.
    interfaces: GcRefCell<Vec<InterfaceEntry>>,
}

/// What the table of interfaces of a realm keeps for an interface.
#[derive(Clone, Copy, Default, Trace)]
struct InterfaceEntry {
    /// The interface prototype object of the interface in the realm.
    prototype: Option<Gc<Object>>,
    /// The shape of each new wrapper of the interface in the realm, whose prototype is the interface prototype object,
    /// once a wrapper was created with it.
    wrapper_shape: Option<Gc<Shape>>,
    /// The allocator of each new wrapper of the interface in the realm, which is kept with the shape.
    /// OPTIMIZATION: A new wrapper finds its shape, its runtime class and its allocator with one look at the table.
    #[gc(untraced)]
    wrapper_allocator: Option<HostObjectAllocator>,
}

impl Intrinsics {
    /// The interface prototype object of the interface that the Web::Bindings::InterfaceName `interface_name` names, if
    /// it is in the table of interfaces.
    #[inline]
    pub(crate) fn interface_prototype(&self, interface_name: u16) -> Option<Gc<Object>> {
        self.interfaces
            .borrow()
            .get(usize::from(interface_name))
            .and_then(|entry| entry.prototype)
    }

    /// The shape and the allocator of each new wrapper of the interface that the Web::Bindings::InterfaceName
    /// `interface_name` names, if they are in the table of interfaces.
    #[inline]
    fn wrapper_shape_and_allocator(&self, interface_name: u16) -> Option<(Gc<Shape>, HostObjectAllocator)> {
        self.interfaces
            .borrow()
            .get(usize::from(interface_name))
            .and_then(|entry| Some((entry.wrapper_shape?, entry.wrapper_allocator?)))
    }

    fn set_interface_prototype(&self, vm: &Vm, interface_name: u16, prototype: Gc<Object>) {
        self.update_interface_entry(vm, interface_name, |entry| entry.prototype = Some(prototype));
    }

    fn set_wrapper_shape_and_allocator(
        &self,
        vm: &Vm,
        interface_name: u16,
        shape: Gc<Shape>,
        allocator: HostObjectAllocator,
    ) {
        self.update_interface_entry(vm, interface_name, |entry| {
            entry.wrapper_shape = Some(shape);
            entry.wrapper_allocator = Some(allocator);
        });
    }

    fn update_interface_entry(&self, vm: &Vm, interface_name: u16, update: impl FnOnce(&mut InterfaceEntry)) {
        assert!(interface_name != 0, "an interface has a Web::Bindings::InterfaceName");
        let index = usize::from(interface_name);
        let mut interfaces = self.interfaces.borrow_mut(vm);
        if interfaces.len() <= index {
            interfaces.resize(index + 1, InterfaceEntry::default());
        }
        update(&mut interfaces[index]);
    }
}

/// The interface prototype object of the interface in the realm, if the table of interfaces of the realm has it.
pub(crate) fn interface_prototype_in_table(realm: Gc<Realm>, interface_name: u16) -> Option<Gc<Object>> {
    realm
        .embedder_data::<RealmData>()
        .and_then(|data| data.intrinsics.interface_prototype(interface_name))
}

/// Adds the interface prototype object of the interface in the realm to the table of interfaces of the realm.
pub(crate) fn add_interface_prototype_to_table(realm: Gc<Realm>, interface_name: u16, prototype: Gc<Object>) {
    // SAFETY: The realm is a live cell.
    let vm = unsafe { vm_of_cell(realm.as_ptr().cast()) };
    realm_data(vm, realm)
        .intrinsics
        .set_interface_prototype(vm, interface_name, prototype);
}

/// A new wrapper of the interface that the Web::Bindings::InterfaceName `interface_name` names, of the host class
/// `table`, with `prototype`, the interface prototype object of the interface in the realm, as its prototype.
/// OPTIMIZATION: New wrappers of an interface in a realm share their shape, which the table of interfaces of the realm
///               keeps, so that a new wrapper does not go through the transition from the empty object shape of the
///               realm to the prototype. A class whose objects each get a shape of their own creates them as before.
///
/// # Safety
///
/// As for HostObject::create().
pub(crate) unsafe fn create_wrapper_with_kept_shape(
    vm: &Vm,
    realm: Gc<Realm>,
    interface_name: u16,
    table: &'static JSHostClass,
    prototype: Gc<Object>,
    wrappable: Option<NonNull<c_void>>,
    host_data: Option<NonNull<c_void>>,
) -> Gc<HostObject> {
    if let Some((shape, allocator)) = realm
        .embedder_data::<RealmData>()
        .and_then(|data| data.intrinsics.wrapper_shape_and_allocator(interface_name))
    {
        // SAFETY: Guaranteed by the caller, and the realm keeps the shape that the new wrappers of the interface share.
        return unsafe { create_wrapper_with_shape_and_allocator(vm, table, shape, allocator, wrappable, host_data) };
    }
    let Some(shape) = HostObject::shared_shape_for_new_object(vm, realm, table, Some(prototype)) else {
        // SAFETY: Guaranteed by the caller.
        return unsafe { HostObject::create(vm, realm, table, Some(prototype), wrappable, host_data) };
    };
    let allocator = HostObjectAllocator::of(vm, table);
    realm_data(vm, realm)
        .intrinsics
        .set_wrapper_shape_and_allocator(vm, interface_name, shape, allocator);
    // SAFETY: Guaranteed by the caller, and the new objects of the class with the prototype in the realm share the
    //         shape.
    unsafe { HostObject::create_with_shared_shape_and_allocator(vm, allocator, shape, wrappable, host_data) }
}

/// A new wrapper of the wrappable in the realm, of the host class `table`, with the shape and the allocator that the
/// table of interfaces of the realm keeps for the interface that the Web::Bindings::InterfaceName `interface_name`
/// names, or None if it keeps none yet.
///
/// # Safety
///
/// `realm` must be a live realm of the VM, `table` the host class of the wrappers of the interface, and `wrappable` a
/// live cell.
#[inline(always)]
pub(crate) unsafe fn create_wrapper_with_shape_kept_in_realm(
    vm: &Vm,
    realm: Gc<Realm>,
    interface_name: u16,
    table: &'static JSHostClass,
    wrappable: Option<NonNull<c_void>>,
) -> Option<Gc<HostObject>> {
    let (shape, allocator) = realm
        .embedder_data::<RealmData>()
        .and_then(|data| data.intrinsics.wrapper_shape_and_allocator(interface_name))?;
    // SAFETY: Guaranteed by the caller, and the realm keeps the shape and the allocator of the new wrappers of the
    //         interface.
    Some(unsafe { create_wrapper_with_shape_and_allocator(vm, table, shape, allocator, wrappable, None) })
}

/// A new wrapper of the host class `table` with `shape` and `allocator`, which the table of interfaces of a realm keeps
/// for the wrappers of an interface.
///
/// # Safety
///
/// As for HostObject::create_with_shared_shape(), and `allocator` must be one of the VM's heap.
#[inline(always)]
unsafe fn create_wrapper_with_shape_and_allocator(
    vm: &Vm,
    table: &'static JSHostClass,
    shape: Gc<Shape>,
    allocator: HostObjectAllocator,
    wrappable: Option<NonNull<c_void>>,
    host_data: Option<NonNull<c_void>>,
) -> Gc<HostObject> {
    // NB: The wrappers of an interface have one host class. A call with another one finds the allocator of its class.
    if core::ptr::eq(allocator.table(), table) {
        // SAFETY: Guaranteed by the caller, and the allocator is the one of the table.
        return unsafe {
            HostObject::create_with_shared_shape_and_allocator(vm, allocator, shape, wrappable, host_data)
        };
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { HostObject::create_with_shared_shape(vm, table, shape, wrappable, host_data) }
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
unsafe fn intrinsic(realm: *mut c_void, kind: IntrinsicKind, name: usize) -> *mut JSObject {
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

/// The object of the kind and name in the realm, which `create` creates and remembers in the realm the first time it is
/// asked for, for the generated C++ bindings of the interfaces implemented in C++ and of the namespaces.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, `name` the raw word of a live AK::Utf16FlyString, and `create` a function
/// that remembers the object of the kind and name in the realm that it is given.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_ensure_intrinsic(
    realm: *mut c_void,
    kind: IntrinsicKind,
    name: usize,
    create: unsafe extern "C" fn(realm: *mut c_void),
) -> *mut JSObject {
    // SAFETY: Guaranteed by the caller.
    let object = unsafe { intrinsic(realm, kind, name) };
    if !object.is_null() {
        return object;
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { create(realm) };
    // SAFETY: Guaranteed by the caller.
    let object = unsafe { intrinsic(realm, kind, name) };
    assert!(
        !object.is_null(),
        "the bindings create the object that they are asked for"
    );
    object
}

/// The accessor function of the type of the [LegacyUnforgeable] attribute of the interface in the realm, which every
/// wrapper in the realm shares, created with `behaviour` the first time it is asked for.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, `interface_name` and `attribute_name` the raw words of live
/// AK::Utf16FlyStrings, and `behaviour` the native function of the accessor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_ensure_unforgeable_function(
    realm: *mut c_void,
    interface_name: usize,
    attribute_name: usize,
    behaviour: RawNativeFunctionPointer,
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
    if let Some(function) = data.intrinsics.unforgeable_functions.borrow().get(&key) {
        return function.as_ptr().cast();
    }

    let (length, prefix) = match function_type {
        UnforgeableFunctionType::Getter => (0, "get"),
        UnforgeableFunctionType::Setter => (1, "set"),
    };
    let name = PropertyKey::from(key.1.clone());
    let function =
        RawNativeFunction::create(vm, behaviour, length, &name, Some(realm), Some(prefix), None).upcast::<Object>();
    data.intrinsics
        .unforgeable_functions
        .borrow_mut(vm)
        .insert(key, function);
    function.as_ptr().cast()
}

/// The generated C++ that ensures the interface prototype object of an interface in the realm, which takes the realm.
pub type EnsureInterfacePrototypeObject = unsafe extern "C" fn(realm: *mut c_void) -> *mut JSObject;

/// A new wrapper of the wrappable in the realm, of the host class of the wrappers of the interface that the
/// Web::Bindings::InterfaceName `interface_name` names, for the generated C++ bindings. Its prototype is the interface
/// prototype object of the interface, which the table of interfaces of the realm has, or which `ensure_prototype`
/// ensures, and goes in the table then. If `keeps_shape`, the wrapper gets the shape that new wrappers of the
/// interface share in the realm, which the table keeps from the first of them on.
/// OPTIMIZATION: A new wrapper does not go through the transition from the empty object shape of the realm to the
///               interface prototype object, which leads to the same shape for every wrapper of the interface.
/// NB: The objects of a host class with JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS each get a shape of their own, which
///     no realm keeps, so their wrappers do not keep a shape.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, `host_class` the host class of the wrappers of the interface, `wrappable` a
/// live cell, and `ensure_prototype` safe to call with the realm.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_create_wrapper_of_interface(
    realm: *mut c_void,
    interface_name: u16,
    host_class: &'static JSHostClass,
    wrappable: NonNull<c_void>,
    keeps_shape: bool,
    ensure_prototype: EnsureInterfacePrototypeObject,
) -> *mut JSObject {
    let realm_pointer = realm;
    let realm = NonNull::new(realm.cast::<Realm>()).expect("C++ passes a realm");
    // SAFETY: Guaranteed by the caller.
    let realm = unsafe { Gc::from_non_null(realm) };
    // SAFETY: The realm is a live cell.
    let vm = unsafe { vm_of_cell(realm.as_ptr().cast()) };
    if keeps_shape {
        // SAFETY: Guaranteed by the caller.
        if let Some(wrapper) =
            unsafe { create_wrapper_with_shape_kept_in_realm(vm, realm, interface_name, host_class, Some(wrappable)) }
        {
            return wrapper.as_ptr().cast();
        }
    }

    let prototype = match interface_prototype_in_table(realm, interface_name) {
        Some(prototype) => prototype,
        None => {
            // SAFETY: Guaranteed by the caller, and the generated C++ returns the live interface prototype object.
            let prototype = unsafe { object_from_abi(ensure_prototype(realm_pointer)) };
            add_interface_prototype_to_table(realm, interface_name, prototype);
            prototype
        }
    };
    // SAFETY: Guaranteed by the caller.
    let wrapper = unsafe {
        if keeps_shape {
            create_wrapper_with_kept_shape(vm, realm, interface_name, host_class, prototype, Some(wrappable), None)
        } else {
            HostObject::create(vm, realm, host_class, Some(prototype), Some(wrappable), None)
        }
    };
    wrapper.as_ptr().cast()
}

/// The generated C++ that defines the properties of an interface prototype object or an interface object, which takes
/// the realm and the object.
pub type InitializeInterfaceObject = unsafe extern "C" fn(realm: *mut c_void, object: *mut JSObject);

/// Creates the interface prototype object and the interface object of an interface implemented in C++ in the realm,
/// of the host classes `prototype_host_class` and `constructor_host_class`, which `initialize_prototype` and
/// `initialize_constructor` then define the properties of, and remembers them by the namespaced name of the
/// interface.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, `name` and `namespaced_name` the raw words of live AK::Utf16FlyStrings, the
/// host classes must live forever, the first of kind JS_HOST_CLASS_OBJECT and the second of JS_HOST_CLASS_FUNCTION,
/// and the functions must be safe to call with the realm and the objects.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_create_interface_prototype_object_and_interface_object(
    realm: *mut c_void,
    prototype_host_class: &'static JSHostClass,
    constructor_host_class: &'static JSHostClass,
    name: usize,
    namespaced_name: usize,
    initialize_prototype: InitializeInterfaceObject,
    initialize_constructor: InitializeInterfaceObject,
) {
    // SAFETY: Guaranteed by the caller.
    let (vm, realm_gc) = unsafe { realm_argument(realm) };
    // SAFETY: Guaranteed by the caller.
    let (name, namespaced_name) = unsafe {
        (
            Utf16FlyString::from_raw_borrowed(name),
            Utf16FlyString::from_raw_borrowed(namespaced_name),
        )
    };
    let intrinsics = &realm_data(vm, realm_gc).intrinsics;

    // SAFETY: The class is of kind JS_HOST_CLASS_OBJECT, and the object has neither a wrappable nor host data.
    let prototype =
        unsafe { HostObject::create(vm, realm_gc, prototype_host_class, None, None, None) }.upcast::<Object>();
    // SAFETY: Guaranteed by the caller.
    unsafe { initialize_prototype(realm, prototype.as_ptr().cast()) };
    intrinsics
        .objects
        .borrow_mut(vm)
        .insert((IntrinsicKind::Prototype, namespaced_name.clone()), prototype);

    // SAFETY: The class is of kind JS_HOST_CLASS_FUNCTION, and the function has no host data.
    let constructor =
        unsafe { HostFunction::create_without_own_properties(vm, realm_gc, constructor_host_class, name, None, None) }
            .upcast::<Object>();
    // SAFETY: Guaranteed by the caller.
    unsafe { initialize_constructor(realm, constructor.as_ptr().cast()) };
    intrinsics
        .objects
        .borrow_mut(vm)
        .insert((IntrinsicKind::Constructor, namespaced_name), constructor);

    prototype.define_direct_property(
        vm,
        &vm.names.constructor,
        Value::from_object(constructor),
        PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE),
    );
}

/// Creates the legacy factory function of the name in the realm, of the host class `constructor_host_class`, whose
/// "prototype" is `prototype`, the interface prototype object of its interface, and remembers it by its name:
/// https://webidl.spec.whatwg.org/#create-a-legacy-factory-function
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, `name` the raw word of a live AK::Utf16FlyString, the host class must live
/// forever and be of kind JS_HOST_CLASS_FUNCTION, and `prototype` must be a live object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_create_legacy_factory_function(
    realm: *mut c_void,
    constructor_host_class: &'static JSHostClass,
    name: usize,
    length: i32,
    prototype: *mut JSObject,
) {
    // SAFETY: Guaranteed by the caller.
    let (vm, realm) = unsafe { realm_argument(realm) };
    // SAFETY: Guaranteed by the caller.
    let (name, prototype) = unsafe { (Utf16FlyString::from_raw_borrowed(name), object_from_abi(prototype)) };

    // 4. Let F be CreateBuiltinFunction(steps, length, id, « », realm).
    // NB: CreateBuiltinFunction() gives F an [[InitialName]] of id, which Function.prototype.toString() has to include.
    // SAFETY: The class is of kind JS_HOST_CLASS_FUNCTION, and the function has no host data.
    let function = unsafe {
        HostFunction::create_without_own_properties(vm, realm, constructor_host_class, name.clone(), None, None)
    }
    .upcast::<Object>();
    let configurable = PropertyAttributes::new(Attribute::CONFIGURABLE);
    function.define_direct_property(vm, &vm.names.length, Value::from_i32(length), configurable);
    let name_value = Value::from_string(PrimitiveString::create_from_fly_string(vm, &name));
    function.define_direct_property(vm, &vm.names.name, name_value, configurable);
    function.define_direct_property(
        vm,
        &vm.names.prototype,
        Value::from_object(prototype),
        PropertyAttributes::new(0),
    );
    realm_data(vm, realm)
        .intrinsics
        .objects
        .borrow_mut(vm)
        .insert((IntrinsicKind::Constructor, name), function);
}

/// The start of Web::Bindings::InterfaceObjectMetadata, the user data of the host class of every interface object and
/// legacy factory function.
#[repr(C)]
struct InterfaceObjectMetadata {
    namespaced_name: *const u8,
    namespaced_name_length: usize,
    /// The [[Construct]] steps of the interface object, which complete with the new object as a value, or none if the
    /// interface has no constructor.
    construct: Option<unsafe extern "C" fn(constructor: *mut JSObject, new_target: *mut JSObject) -> JSCompletion>,
}

impl InterfaceObjectMetadata {
    /// # Safety
    ///
    /// `function` must be a live interface object or legacy factory function.
    unsafe fn of(function: *mut JSObject) -> &'static Self {
        // SAFETY: Guaranteed by the caller.
        let function = unsafe { object_from_abi(function) };
        let host_class = host_class_of(&function).expect("an interface object is a host function");
        // SAFETY: The user data of the host class of an interface object is its metadata, which lives forever.
        unsafe { &*host_class.user_data.cast::<Self>() }
    }

    fn namespaced_name(&self) -> &'static str {
        // SAFETY: The name is a string literal of the generated bindings, in ASCII.
        unsafe {
            core::str::from_utf8_unchecked(ak::slice_from_raw_parts(
                self.namespaced_name,
                self.namespaced_name_length,
            ))
        }
    }
}

// https://webidl.spec.whatwg.org/#create-an-interface-object
// 1. If NewTarget is undefined, then throw a TypeError.
unsafe extern "C" fn call_interface_object(function: *mut JSObject, vm: *mut JSVM) -> JSCompletion {
    // SAFETY: The runtime passes an interface object of LibWeb and the VM.
    let (vm, metadata) = unsafe { (vm_from_abi(vm), InterfaceObjectMetadata::of(function)) };
    completion_into_abi(vm.throw_completion::<Value>(
        ErrorKind::TypeError,
        ErrorType::ConstructorWithoutNew,
        &[&metadata.namespaced_name()],
    ))
}

unsafe extern "C" fn construct_interface_object(
    function: *mut JSObject,
    vm: *mut JSVM,
    new_target: *mut JSObject,
) -> JSCompletion {
    // SAFETY: The runtime passes an interface object of LibWeb and the VM.
    let (vm, metadata) = unsafe { (vm_from_abi(vm), InterfaceObjectMetadata::of(function)) };
    let Some(construct) = metadata.construct else {
        return completion_into_abi(vm.throw_completion::<Gc<Object>>(
            ErrorKind::TypeError,
            ErrorType::NotAConstructor,
            &[&metadata.namespaced_name()],
        ));
    };
    // SAFETY: The steps take the interface object and the new target of a construction.
    let completion = completion_from_abi(unsafe { construct(function, new_target) });
    completion_into_abi(completion.map(Value::as_object))
}

/// The [[Call]] and [[Construct]] behavior of every interface object and legacy factory function.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals, reason = "C++ names the hooks by this symbol")]
pub static web_bindings_interface_object_hooks: JSHostFunctionHooks = JSHostFunctionHooks {
    call: Some(call_interface_object),
    construct: Some(construct_interface_object),
    finalize: None,
};

/// The parent of the class of every interface prototype object. The classes share the parent's allocator, as each of
/// them has only one object per realm.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals, reason = "C++ names the class by this symbol")]
pub static web_bindings_interface_prototype_object_parent_host_class: JSHostClass = JSHostClass::new(
    JS_HOST_CLASS_OBJECT,
    "InterfacePrototypeObject",
    None,
    core::ptr::null(),
    0,
);

/// The parent of the class of every interface object and legacy factory function. The classes share the parent's
/// allocator, as each of them has only one object per realm.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals, reason = "C++ names the class by this symbol")]
pub static web_bindings_interface_constructor_parent_host_class: JSHostClass = JSHostClass::new(
    JS_HOST_CLASS_FUNCTION,
    "InterfaceConstructor",
    None,
    (&raw const web_bindings_interface_object_hooks).cast(),
    JS_HOST_CLASS_HAS_CONSTRUCTOR,
);
