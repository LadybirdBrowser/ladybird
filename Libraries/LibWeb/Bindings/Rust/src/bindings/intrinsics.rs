/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects that the bindings create in a realm on first use, which they keep by the value of the
//! Web::Bindings::InterfaceName of their interface or namespace: the namespace objects, the interface prototype objects
//! and the interface objects, with the named properties objects, the iterator prototypes and the legacy factory
//! functions, and the functions of the [LegacyUnforgeable] attributes, which every wrapper in the realm shares. The
//! bindings generator writes what each of them is, as static tables of definitions that this module walks. The
//! interface prototype objects are also in a table by the value of their interface's Web::Bindings::InterfaceName,
//! which each new wrapper reads, next to the shape that new wrappers of the interface share.

use core::ffi::c_void;
use core::hash::BuildHasherDefault;
use core::ops::ControlFlow;
use core::ptr::NonNull;
use std::collections::HashMap;

use ak::{FastHasher, Utf16FlyString};
use libjs_rust::api::NAMES;
use libjs_rust::api::{
    Attribute, DirectGetter, DirectGetterFunction, ErrorKind, ErrorType, FunctionObject, Gc, GcRefCell, HostFunction,
    HostObject, HostObjectAllocator, JS_HOST_CLASS_FUNCTION, JS_HOST_CLASS_HAS_CONSTRUCTOR,
    JS_HOST_CLASS_IMMUTABLE_PROTOTYPE, JS_HOST_CLASS_IS_GLOBAL_OBJECT, JS_HOST_CLASS_OBJECT, JSCompletion, JSHostClass,
    JSHostFunctionHooks, JSObject, JSVM, NativeIntrinsicAccessor, Object, PrimitiveString, PropertyAttributes,
    PropertyKey, RawNativeFunction, RawNativeFunctionPointer, RawNativeFunctionResult, Realm, Shape, Trace, Value,
    Visitor, Vm, completion_into_abi, host_class_of, object_from_abi, vm_from_abi,
};

use crate::bindings::cpp_cell::vm_of_cell;
#[cfg(web_idl_bindings)]
use crate::bindings::global_object::interface_name_of_global_object;
use crate::bindings::interface::{
    NavigatorCompatibilityMode, interface_prototype_object, navigator_compatibility_mode,
    realm_exposes_experimental_member, realm_is_secure_context,
};
use crate::bindings::realm_data::{RealmData, realm_data, wrapper_world_of};
use crate::bindings::world_boundary::verify_value_is_of_world_of_realm;

type IntrinsicMap<K> = HashMap<K, Gc<Object>, BuildHasherDefault<FastHasher>>;

/// The kinds of the objects that the bindings create in a realm on first use, which they keep by the kind and the value
/// of Web::Bindings::InterfaceName of their interface or namespace.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum IntrinsicKind {
    Namespace,
    Prototype,
    Constructor,
    NamedPropertiesObject,
    IteratorPrototype,
    LegacyFactoryFunction,
}

/// The type of the accessor function of a [LegacyUnforgeable] attribute.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum UnforgeableFunctionType {
    Getter,
    Setter,
}

/// The key of an object that the bindings created in a realm: its kind and the value of Web::Bindings::InterfaceName
/// of its interface or namespace.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct IntrinsicKey(IntrinsicKind, u16);

/// The key of the accessor function of a [LegacyUnforgeable] attribute: the value of Web::Bindings::InterfaceName of
/// its interface, the identifier of the attribute, and the type of the function.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct UnforgeableFunctionKey(u16, &'static str, UnforgeableFunctionType);

/// The objects that the bindings created in a realm, by their kind and interface.
#[derive(Default, Trace)]
pub(crate) struct Intrinsics {
    objects: GcRefCell<IntrinsicMap<IntrinsicKey>>,
    unforgeable_functions: GcRefCell<IntrinsicMap<UnforgeableFunctionKey>>,
    /// The unforgeable members of the wrappers of an interface, by the value of Web::Bindings::InterfaceName, once a
    /// wrapper was created that has any.
    unforgeable_members: GcRefCell<HashMap<u16, UnforgeableMembers, BuildHasherDefault<FastHasher>>>,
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

/// The unforgeable members that each new wrapper of an interface in a realm has, which are its only own properties. They
/// are not configurable, so nothing changes their accessors, and the wrappers share them.
#[derive(Trace)]
struct UnforgeableMembers {
    /// The shape of a wrapper with the members.
    shape: Gc<Shape>,
    /// The values of the members, in the order of the shape.
    values: Vec<Value>,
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

/// A new wrapper of the wrappable in the realm, with the shape and the allocator that the table of interfaces of the
/// realm keeps for the interface that the Web::Bindings::InterfaceName `interface_name` names, and so of the host
/// class of the allocator, or None if it keeps none yet.
///
/// # Safety
///
/// `realm` must be a live realm of the VM, the interface one whose wrappers the realm creates with nothing beyond the
/// shape it keeps for them, and `wrappable` the start of the cell of a live Bindings::Wrappable of the interface.
#[inline(always)]
pub(crate) unsafe fn create_wrapper_of_cpp_interface_with_shape_kept_in_realm(
    vm: &Vm,
    realm: Gc<Realm>,
    interface_name: u16,
    wrappable: NonNull<c_void>,
) -> Option<Gc<HostObject>> {
    let (shape, allocator) = realm
        .embedder_data::<RealmData>()
        .and_then(|data| data.intrinsics.wrapper_shape_and_allocator(interface_name))?;
    // SAFETY: Guaranteed by the caller, and the realm keeps the shape and the allocator of the new wrappers of the
    //         interface, which are of the host class of the allocator.
    Some(unsafe { HostObject::create_with_shared_shape_and_allocator(vm, allocator, shape, Some(wrappable), None) })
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

// SAFETY: A key holds no cells.
unsafe impl Trace for IntrinsicKey {
    fn trace(&self, _: &mut Visitor) {}
}

// SAFETY: A key holds no cells.
unsafe impl Trace for UnforgeableFunctionKey {
    fn trace(&self, _: &mut Visitor) {}
}

/// The steps that define the properties of an object that the bindings create in a realm: an interface prototype
/// object, an interface object, a namespace object, an iterator prototype object, or the global object.
pub(crate) type InitializeObject = fn(vm: &Vm, realm: Gc<Realm>, object: Gc<Object>);

/// The steps that create an object in the realm.
pub(crate) type CreateObject = fn(vm: &Vm, realm: Gc<Realm>) -> Gc<Object>;

/// The [[Construct]] steps of an interface object or a legacy factory function, which complete with the new object as
/// a value.
pub(crate) type ConstructSteps =
    unsafe extern "C" fn(constructor: *mut c_void, new_target: *mut c_void) -> RawNativeFunctionResult;

/// What the bindings generator writes for an interface that has an interface object,
/// https://webidl.spec.whatwg.org/#interface-object
pub(crate) struct InterfaceDefinition {
    /// The identifier of the interface, the name of its interface object.
    pub(crate) name: &'static str,
    /// The class of the interface prototype object, whose name errors print.
    pub(crate) prototype_host_class: &'static JSHostClass,
    /// The class of the interface object, whose user data is the interface's InterfaceObjectMetadata.
    pub(crate) constructor_host_class: &'static JSHostClass,
    pub(crate) initialize_prototype: InitializeObject,
    pub(crate) initialize_constructor: InitializeObject,
    /// Creates the named properties object of the interface, which is the [[Prototype]] of its interface prototype
    /// object: https://webidl.spec.whatwg.org/#named-properties-object
    pub(crate) create_named_properties_object: Option<CreateObject>,
    pub(crate) legacy_factory_function: Option<&'static LegacyFactoryFunctionDefinition>,
    /// Defines the unforgeable members of the interface and of the interfaces it inherits from on a new wrapper.
    pub(crate) define_unforgeable_members: Option<InitializeObject>,
}

/// What the bindings generator writes for the [LegacyFactoryFunction] of an interface,
/// https://webidl.spec.whatwg.org/#legacy-factory-functions
pub(crate) struct LegacyFactoryFunctionDefinition {
    pub(crate) name: &'static str,
    pub(crate) length: i32,
    /// The class of the function, whose user data is its InterfaceObjectMetadata.
    pub(crate) host_class: &'static JSHostClass,
}

/// What the bindings generator writes for a namespace, https://webidl.spec.whatwg.org/#namespace-object
pub(crate) struct NamespaceDefinition {
    pub(crate) initialize: InitializeObject,
    /// The identifiers of the interfaces whose [LegacyNamespace] is the namespace, with their interface objects'
    /// accessors.
    pub(crate) interfaces: &'static [(&'static str, NativeIntrinsicAccessor)],
}

/// What the bindings generator writes for the iterator prototype object of an interface, whose [[Prototype]] is
/// %IteratorPrototype% or %AsyncIteratorPrototype%: https://webidl.spec.whatwg.org/#dfn-iterator-prototype-object
pub(crate) struct IteratorPrototypeDefinition {
    pub(crate) is_async: bool,
    pub(crate) initialize: InitializeObject,
}

/// What the bindings generator writes for each value of Web::Bindings::InterfaceName.
pub(crate) enum IntrinsicDefinition {
    None,
    Interface(&'static InterfaceDefinition),
    Namespace(&'static NamespaceDefinition),
}

/// The user data of the host class of every interface object and legacy factory function.
pub(crate) struct InterfaceObjectMetadata {
    pub(crate) namespaced_name: &'static str,
    /// The [[Construct]] steps of the interface object, or none if the interface has no constructor.
    pub(crate) construct: Option<ConstructSteps>,
}

/// The conditions under which an interface or a namespace is exposed on a global object, past its [Exposed]:
/// https://webidl.spec.whatwg.org/#dfn-exposed
pub(crate) struct ExposureConditions {
    pub(crate) secure_context: bool,
    /// The name that a site-compatibility rule lists to expose an [Experimental] interface.
    pub(crate) experimental_name: Option<&'static str>,
    pub(crate) navigator_compatibility_mode: Option<NavigatorCompatibilityMode>,
}

/// Where an interface or a namespace is exposed.
pub(crate) struct InterfaceExposure {
    /// The values of Web::Bindings::InterfaceName of the globals in its exposure set.
    pub(crate) globals: &'static [u16],
    pub(crate) conditions: ExposureConditions,
}

/// A property of a global object that holds an interface object, a legacy factory function or a namespace object.
pub(crate) struct ExposedInterface {
    pub(crate) name: &'static str,
    pub(crate) accessor: NativeIntrinsicAccessor,
    pub(crate) conditions: &'static ExposureConditions,
}

#[cfg(web_idl_bindings)]
fn intrinsic_definition(interface_name: u16) -> &'static IntrinsicDefinition {
    &crate::bindings::generated::interface_objects::INTRINSIC_DEFINITIONS[usize::from(interface_name)]
}

#[cfg(web_idl_bindings)]
fn iterator_prototype_definition(interface_name: u16) -> &'static IteratorPrototypeDefinition {
    crate::bindings::generated::interface_objects::iterator_prototype_definition(interface_name)
}

/// Sets up the global object of the realm, a wrapper of a global other than a window: the interfaces exposed on it, and
/// the members of its interface.
#[cfg(web_idl_bindings)]
pub(crate) fn initialize_global_object(vm: &Vm, realm: Gc<Realm>) {
    let global = realm.global_object();
    let interface_name = interface_name_of_global_object(global);
    crate::bindings::generated::interface_objects::initialize_global_object(vm, realm, global, interface_name);
}

/// Sets up the global object of the realm, a wrapper of a window, except for the interfaces exposed on it.
#[cfg(web_idl_bindings)]
pub(crate) fn initialize_window_global_object(vm: &Vm, realm: Gc<Realm>) {
    let global = realm.global_object();
    crate::bindings::generated::interface_objects::initialize_window_global_object(vm, realm, global);
}

/// Defines the interfaces exposed on a window on the global object of the realm, a wrapper of a window.
#[cfg(web_idl_bindings)]
pub(crate) fn define_interfaces_exposed_on_window(vm: &Vm, realm: Gc<Realm>) {
    define_exposed_interfaces(
        vm,
        realm,
        realm.global_object(),
        &crate::bindings::generated::interface_objects::WINDOW_EXPOSED_INTERFACES,
    );
}

/// https://webidl.spec.whatwg.org/#dfn-exposed
#[cfg(web_idl_bindings)]
pub(crate) fn is_exposed(interface_name: u16, realm: Gc<Realm>) -> bool {
    let InterfaceExposure { globals, conditions } =
        &crate::bindings::generated::interface_objects::INTERFACE_EXPOSURES[usize::from(interface_name)];

    // 1. If construct’s exposure set is not *, and realm.[[GlobalObject]] does not implement an interface that is in
    //    construct’s exposure set, then return false.
    if !globals.contains(&interface_name_of_global_object(realm.global_object())) {
        return false;
    }

    // 2. If realm’s settings object is not a secure context, and construct is conditionally exposed on
    //    [SecureContext], then return false.
    if conditions.secure_context && !realm_is_secure_context(realm) {
        return false;
    }

    // AD-HOC: Do not expose experimental interfaces unless the global switch or a site-compatibility rule says so.
    if let Some(name) = conditions.experimental_name
        && !realm_exposes_experimental_member(realm, name)
    {
        return false;
    }

    // AD-HOC: An interface only one engine has exists only while the navigator claims to be that engine.
    if conditions
        .navigator_compatibility_mode
        .is_some_and(|mode| mode != navigator_compatibility_mode())
    {
        return false;
    }

    // FIXME: 3. If realm’s settings object’s cross-origin isolated capability is false, and construct is
    //           conditionally exposed on [CrossOriginIsolated], then return false.

    // 4. Return true.
    true
}

#[cfg(not(web_idl_bindings))]
pub(crate) fn is_exposed(_: u16, _: Gc<Realm>) -> bool {
    unreachable!("an interface is not exposed without its bindings")
}

/// Whether the CSSStyleSheet interface is exposed in the realm.
#[cfg(web_idl_bindings)]
pub(crate) fn css_style_sheet_is_exposed(realm: Gc<Realm>) -> bool {
    is_exposed(
        crate::bindings::generated::interface_objects::CSS_STYLE_SHEET_INTERFACE_NAME,
        realm,
    )
}

#[cfg(not(web_idl_bindings))]
pub(crate) fn css_style_sheet_is_exposed(_: Gc<Realm>) -> bool {
    unreachable!("an interface is not exposed without its bindings")
}

#[cfg(not(web_idl_bindings))]
pub(crate) fn initialize_global_object(_: &Vm, _: Gc<Realm>) {
    unreachable!("a global has no interfaces without its bindings")
}

#[cfg(not(web_idl_bindings))]
pub(crate) fn define_interfaces_exposed_on_window(_: &Vm, _: Gc<Realm>) {
    unreachable!("a window has no interfaces without its bindings")
}

#[cfg(not(web_idl_bindings))]
pub(crate) fn initialize_window_global_object(_: &Vm, _: Gc<Realm>) {
    unreachable!("a window has no interfaces without its bindings")
}

#[cfg(not(web_idl_bindings))]
fn intrinsic_definition(_: u16) -> &'static IntrinsicDefinition {
    unreachable!("an interface has no interface object without its bindings")
}

#[cfg(not(web_idl_bindings))]
fn iterator_prototype_definition(_: u16) -> &'static IteratorPrototypeDefinition {
    unreachable!("an interface has no iterator prototype object without its bindings")
}

fn interface_definition(interface_name: u16) -> &'static InterfaceDefinition {
    match intrinsic_definition(interface_name) {
        IntrinsicDefinition::Interface(definition) => definition,
        _ => unreachable!("the bindings ask for the interface objects of an interface"),
    }
}

/// The object of the kind in the realm for the interface or namespace, if the bindings created it.
fn intrinsic(vm: &Vm, realm: Gc<Realm>, kind: IntrinsicKind, interface_name: u16) -> Option<Gc<Object>> {
    realm_data(vm, realm)
        .intrinsics
        .objects
        .borrow()
        .get(&IntrinsicKey(kind, interface_name))
        .copied()
}

fn set_intrinsic(vm: &Vm, realm: Gc<Realm>, kind: IntrinsicKind, interface_name: u16, object: Gc<Object>) {
    realm_data(vm, realm)
        .intrinsics
        .objects
        .borrow_mut(vm)
        .insert(IntrinsicKey(kind, interface_name), object);
}

/// The interface prototype object of the interface in the realm, which the first call for it creates, with the
/// interface object.
pub(crate) fn ensure_interface_prototype_object(vm: &Vm, realm: Gc<Realm>, interface_name: u16) -> Gc<Object> {
    if let Some(prototype) = intrinsic(vm, realm, IntrinsicKind::Prototype, interface_name) {
        return prototype;
    }
    create_interface_prototype_object_and_interface_object(vm, realm, interface_name);
    intrinsic(vm, realm, IntrinsicKind::Prototype, interface_name).expect("the bindings created the prototype")
}

/// The interface object of the interface in the realm, which the first call for it creates, with the interface
/// prototype object.
pub(crate) fn ensure_interface_object(vm: &Vm, realm: Gc<Realm>, interface_name: u16) -> Gc<Object> {
    if let Some(constructor) = intrinsic(vm, realm, IntrinsicKind::Constructor, interface_name) {
        return constructor;
    }
    create_interface_prototype_object_and_interface_object(vm, realm, interface_name);
    intrinsic(vm, realm, IntrinsicKind::Constructor, interface_name).expect("the bindings created the interface object")
}

/// The legacy factory function of the interface in the realm, which the first call for it creates.
pub(crate) fn ensure_legacy_factory_function(vm: &Vm, realm: Gc<Realm>, interface_name: u16) -> Gc<Object> {
    if let Some(function) = intrinsic(vm, realm, IntrinsicKind::LegacyFactoryFunction, interface_name) {
        return function;
    }
    create_interface_prototype_object_and_interface_object(vm, realm, interface_name);
    intrinsic(vm, realm, IntrinsicKind::LegacyFactoryFunction, interface_name)
        .expect("the bindings created the legacy factory function")
}

/// The namespace object of the namespace in the realm, which the first call for it creates,
/// https://webidl.spec.whatwg.org/#namespace-object
pub(crate) fn ensure_namespace_object(vm: &Vm, realm: Gc<Realm>, interface_name: u16) -> Gc<Object> {
    if let Some(object) = intrinsic(vm, realm, IntrinsicKind::Namespace, interface_name) {
        return object;
    }
    let IntrinsicDefinition::Namespace(definition) = intrinsic_definition(interface_name) else {
        unreachable!("the bindings ask for the namespace object of a namespace");
    };
    let object_prototype = realm.intrinsics().object_prototype(vm);
    let object = Object::create(vm, realm, Some(object_prototype));
    (definition.initialize)(vm, realm, object);
    set_intrinsic(vm, realm, IntrinsicKind::Namespace, interface_name, object);
    let attributes = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
    for (name, accessor) in definition.interfaces {
        object.define_intrinsic_accessor(vm, &PropertyKey::from_utf8(name), attributes, *accessor);
    }
    object
}

/// The iterator prototype object of the interface in the realm, which the first call for it creates.
pub(crate) fn ensure_iterator_prototype_object(vm: &Vm, realm: Gc<Realm>, interface_name: u16) -> Gc<Object> {
    if let Some(prototype) = intrinsic(vm, realm, IntrinsicKind::IteratorPrototype, interface_name) {
        return prototype;
    }
    let definition = iterator_prototype_definition(interface_name);
    let parent = if definition.is_async {
        realm.intrinsics().async_iterator_prototype()
    } else {
        realm.intrinsics().iterator_prototype(vm)
    };
    let prototype = Object::create(vm, realm, Some(parent));
    (definition.initialize)(vm, realm, prototype);
    set_intrinsic(vm, realm, IntrinsicKind::IteratorPrototype, interface_name, prototype);
    prototype
}

/// The accessor of the property of a global object or a namespace object that holds the interface object of an
/// interface, which creates it in the realm on the first get.
pub(crate) fn interface_object_accessor<const INTERFACE_NAME: u16>(vm: &Vm, realm: Gc<Realm>) -> Value {
    Value::from_object(ensure_interface_object(vm, realm, INTERFACE_NAME))
}

/// The accessor of the property of a global object that holds the legacy factory function of an interface.
pub(crate) fn legacy_factory_function_accessor<const INTERFACE_NAME: u16>(vm: &Vm, realm: Gc<Realm>) -> Value {
    Value::from_object(ensure_legacy_factory_function(vm, realm, INTERFACE_NAME))
}

/// The accessor of the property of a global object that holds the namespace object of a namespace.
pub(crate) fn namespace_object_accessor<const INTERFACE_NAME: u16>(vm: &Vm, realm: Gc<Realm>) -> Value {
    Value::from_object(ensure_namespace_object(vm, realm, INTERFACE_NAME))
}

/// Defines the properties of the global object of the realm that hold the interfaces and the namespaces exposed on it,
/// which create their objects on the first get. The conditions are what the settings object of the realm has, which is
/// the same in every world.
pub(crate) fn define_exposed_interfaces(
    vm: &Vm,
    realm: Gc<Realm>,
    global: Gc<Object>,
    interfaces: &[ExposedInterface],
) {
    let attributes = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
    let is_secure_context = realm_is_secure_context(realm);
    let navigator_compatibility_mode = navigator_compatibility_mode();
    for interface in interfaces {
        let conditions = interface.conditions;
        if conditions.secure_context && !is_secure_context {
            continue;
        }
        if let Some(name) = conditions.experimental_name
            && !realm_exposes_experimental_member(realm, name)
        {
            continue;
        }
        if conditions
            .navigator_compatibility_mode
            .is_some_and(|mode| mode != navigator_compatibility_mode)
        {
            continue;
        }
        global.define_intrinsic_accessor(
            vm,
            &PropertyKey::from_utf8(interface.name),
            attributes,
            interface.accessor,
        );
    }
}

/// The accessor function of the type of the [LegacyUnforgeable] attribute of the interface in the realm, which every
/// wrapper in the realm shares, created with `behaviour` the first time it is asked for.
pub(crate) fn ensure_unforgeable_function(
    vm: &Vm,
    realm: Gc<Realm>,
    interface_name: u16,
    attribute_name: &'static str,
    behaviour: RawNativeFunctionPointer,
    function_type: UnforgeableFunctionType,
    direct_getter: Option<&'static DirectGetter>,
) -> Gc<FunctionObject> {
    let key = UnforgeableFunctionKey(interface_name, attribute_name, function_type);
    let data = realm_data(vm, realm);
    if let Some(function) = data.intrinsics.unforgeable_functions.borrow().get(&key) {
        return function.downcast().expect("an unforgeable function is a function");
    }

    let (length, prefix) = match function_type {
        UnforgeableFunctionType::Getter => (0, "get"),
        UnforgeableFunctionType::Setter => (1, "set"),
    };
    let name = PropertyKey::from_utf8(attribute_name);
    let function: Gc<FunctionObject> = if let Some(descriptor) = direct_getter {
        DirectGetterFunction::create(vm, realm, behaviour, length, &name, descriptor, Some(prefix)).upcast()
    } else {
        RawNativeFunction::create(vm, behaviour, length, &name, Some(realm), Some(prefix), None).upcast()
    };
    data.intrinsics
        .unforgeable_functions
        .borrow_mut(vm)
        .insert(key, function.upcast());
    function
}

/// Defines a [LegacyUnforgeable] attribute on a wrapper, with the accessor functions that every wrapper in the realm
/// shares. If `cached_in_main_world`, the engine keeps the value of the attribute on a wrapper of the main world after
/// the first get, as LibWeb invalidates it there when it changes.
#[expect(
    clippy::too_many_arguments,
    reason = "the generated bindings pass the attribute, its functions and where it lives"
)]
pub(crate) fn define_unforgeable_attribute(
    vm: &Vm,
    realm: Gc<Realm>,
    object: Gc<Object>,
    interface_name: u16,
    name: &'static str,
    getter: RawNativeFunctionPointer,
    setter: RawNativeFunctionPointer,
    cached_in_main_world: bool,
    direct_getter: Option<&'static DirectGetter>,
) {
    let getter_function = ensure_unforgeable_function(
        vm,
        realm,
        interface_name,
        name,
        getter,
        UnforgeableFunctionType::Getter,
        direct_getter,
    );
    let setter_function = setter.map(|setter| {
        ensure_unforgeable_function(
            vm,
            realm,
            interface_name,
            name,
            Some(setter),
            UnforgeableFunctionType::Setter,
            None,
        )
    });
    let property_key = PropertyKey::from_utf8(name);
    let attributes = PropertyAttributes::new(Attribute::ENUMERABLE);
    if cached_in_main_world && wrapper_world_of(vm, realm).is_main_world() {
        object.define_direct_cached_accessor(
            vm,
            &property_key,
            Some(getter_function),
            setter_function,
            attributes,
            false,
        );
    } else {
        object.define_direct_accessor(vm, &property_key, Some(getter_function), setter_function, attributes);
    }
}

/// Defines the unforgeable members of the interface on a new wrapper of it or of an interface that inherits from it.
pub(crate) fn define_unforgeable_members(vm: &Vm, realm: Gc<Realm>, wrapper: Gc<Object>, interface_name: u16) {
    if let Some(define) = interface_definition(interface_name).define_unforgeable_members {
        define(vm, realm, wrapper);
    }
}

/// Defines the unforgeable members of the interface `unforgeable_members_interface` on a new wrapper of the interface
/// `interface_name`, which inherits from it or is the same.
/// OPTIMIZATION: Events get a wrapper each, so the realm keeps the members of the first wrapper of an interface whose
///               new wrappers share their shape, and the next wrappers take them as they are.
pub(crate) fn define_unforgeable_members_of_new_wrapper(
    vm: &Vm,
    realm: Gc<Realm>,
    wrapper: Gc<Object>,
    interface_name: u16,
    unforgeable_members_interface: u16,
) {
    let intrinsics = &realm_data(vm, realm).intrinsics;
    if let Some(members) = intrinsics.unforgeable_members.borrow().get(&interface_name) {
        wrapper.initialize_named_properties(members.shape, &members.values);
        return;
    }
    define_unforgeable_members(vm, realm, wrapper, unforgeable_members_interface);
    if intrinsics.wrapper_shape_and_allocator(interface_name).is_some() {
        let shape = wrapper.shape();
        let mut unforgeable_members = intrinsics.unforgeable_members.borrow_mut(vm);
        let members = unforgeable_members.entry(interface_name).or_insert(UnforgeableMembers {
            shape,
            values: Vec::new(),
        });
        shape.for_each_property_in_insertion_order(|_, metadata| {
            let value = wrapper.get_direct(metadata.offset);
            // NB: Wrappers can only share members that nothing can change through one of them.
            assert!(!metadata.attributes.is_configurable() && value.is_accessor());
            members.values.push(value);
            ControlFlow::Continue(())
        });
    }
}

#[cfg(web_idl_bindings)]
pub(crate) fn cpp_wrapper_class(interface_name: u16) -> &'static JSHostClass {
    crate::bindings::generated::wrapper_classes::CPP_WRAPPER_CLASSES[usize::from(interface_name)]
        .expect("the interface is implemented in C++ and has wrappers")
}

#[cfg(not(web_idl_bindings))]
pub(crate) fn cpp_wrapper_class(_: u16) -> &'static JSHostClass {
    unreachable!("an interface has no wrappers without its bindings")
}

/// A new wrapper of the wrappable in the realm, of the host class of the wrappers of the interface implemented in C++
/// that the Web::Bindings::InterfaceName `interface_name` names. Its prototype is the interface prototype object of the
/// interface, which the table of interfaces of the realm has, or which the bindings create, and which goes in the table
/// then. Unless the interface is [Global], the wrapper gets the shape that new wrappers of the interface share in the
/// realm, which the table keeps from the first of them on. The unforgeable members of the interface are then defined
/// on the wrapper.
/// OPTIMIZATION: A new wrapper does not go through the transition from the empty object shape of the realm to the
///               interface prototype object, which leads to the same shape for every wrapper of the interface.
/// NB: A [Global] wrapper is created once per realm.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb in `vm`, and `wrappable` the start of the cell of a live Bindings::Wrappable
/// whose interface the value names.
pub(crate) unsafe fn create_wrapper_of_cpp_interface(
    vm: &Vm,
    realm: Gc<Realm>,
    interface_name: u16,
    wrappable: NonNull<c_void>,
) -> Gc<HostObject> {
    let host_class = cpp_wrapper_class(interface_name);
    // SAFETY: The caller supplies a live realm and a wrappable of the given interface.
    let wrapper = unsafe {
        if host_class.has_flag(JS_HOST_CLASS_IS_GLOBAL_OBJECT) {
            // NB: A new realm sets up its global object's prototype after installing the host-defined data.
            if realm.host_defined().is_none() {
                return HostObject::create(vm, realm, host_class, None, Some(wrappable), None);
            }
            let prototype = interface_prototype_object(realm, interface_name);
            HostObject::create(vm, realm, host_class, Some(prototype), Some(wrappable), None)
        } else if let Some(wrapper) =
            create_wrapper_with_shape_kept_in_realm(vm, realm, interface_name, host_class, Some(wrappable))
        {
            wrapper
        } else {
            let prototype = interface_prototype_object(realm, interface_name);
            create_wrapper_with_kept_shape(vm, realm, interface_name, host_class, prototype, Some(wrappable), None)
        }
    };
    define_unforgeable_members(vm, realm, wrapper.upcast(), interface_name);
    wrapper
}

/// Creates the interface prototype object and the interface object of the interface in the realm, then its legacy
/// factory function if it has one, and remembers them in the realm.
fn create_interface_prototype_object_and_interface_object(vm: &Vm, realm: Gc<Realm>, interface_name: u16) {
    let definition = interface_definition(interface_name);

    // https://webidl.spec.whatwg.org/#named-properties-object
    // The interface prototype object's [[Prototype]] is its named properties object, so that has to exist first.
    if let Some(create_named_properties_object) = definition.create_named_properties_object {
        let named_properties_object = create_named_properties_object(vm, realm);
        set_intrinsic(
            vm,
            realm,
            IntrinsicKind::NamedPropertiesObject,
            interface_name,
            named_properties_object,
        );
    }

    // SAFETY: The class is of kind JS_HOST_CLASS_OBJECT, and the object has neither a wrappable nor host data.
    let prototype =
        unsafe { HostObject::create(vm, realm, definition.prototype_host_class, None, None, None) }.upcast::<Object>();
    (definition.initialize_prototype)(vm, realm, prototype);
    set_intrinsic(vm, realm, IntrinsicKind::Prototype, interface_name, prototype);

    // SAFETY: The class is of kind JS_HOST_CLASS_FUNCTION, and the function has no host data.
    let constructor = unsafe {
        HostFunction::create_without_own_properties(
            vm,
            realm,
            definition.constructor_host_class,
            Utf16FlyString::from_utf8(definition.name),
            None,
            None,
        )
    }
    .upcast::<Object>();
    (definition.initialize_constructor)(vm, realm, constructor);
    set_intrinsic(vm, realm, IntrinsicKind::Constructor, interface_name, constructor);

    prototype.define_direct_property(
        vm,
        &NAMES.constructor,
        Value::from_object(constructor),
        PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE),
    );

    if let Some(legacy_factory_function) = definition.legacy_factory_function {
        let function = create_legacy_factory_function(vm, realm, legacy_factory_function, prototype);
        set_intrinsic(
            vm,
            realm,
            IntrinsicKind::LegacyFactoryFunction,
            interface_name,
            function,
        );
    }
}

/// The named properties object of the interface in the realm, which the bindings create before its interface prototype
/// object.
pub(crate) fn named_properties_object(vm: &Vm, realm: Gc<Realm>, interface_name: u16) -> Gc<Object> {
    intrinsic(vm, realm, IntrinsicKind::NamedPropertiesObject, interface_name)
        .expect("the bindings create the named properties object first")
}

/// A new legacy factory function in the realm, whose "prototype" is `prototype`, the interface prototype object of its
/// interface: https://webidl.spec.whatwg.org/#create-a-legacy-factory-function
fn create_legacy_factory_function(
    vm: &Vm,
    realm: Gc<Realm>,
    definition: &'static LegacyFactoryFunctionDefinition,
    prototype: Gc<Object>,
) -> Gc<Object> {
    // 4. Let F be CreateBuiltinFunction(steps, length, id, « », realm).
    // NB: CreateBuiltinFunction() gives F an [[InitialName]] of id, which Function.prototype.toString() has to include.
    let name = Utf16FlyString::from_utf8(definition.name);
    // SAFETY: The class is of kind JS_HOST_CLASS_FUNCTION, and the function has no host data.
    let function = unsafe {
        HostFunction::create_without_own_properties(vm, realm, definition.host_class, name.clone(), None, None)
    }
    .upcast::<Object>();
    let configurable = PropertyAttributes::new(Attribute::CONFIGURABLE);
    function.define_direct_property(vm, &NAMES.length, Value::from_i32(definition.length), configurable);
    let name_value = Value::from_string(PrimitiveString::create_from_fly_string(vm, &name));
    function.define_direct_property(vm, &NAMES.name, name_value, configurable);
    function.define_direct_property(
        vm,
        &NAMES.prototype,
        Value::from_object(prototype),
        PropertyAttributes::new(0),
    );
    function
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
        self.namespaced_name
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
    let completion = unsafe { construct(function.cast(), new_target.cast()) }.into_completion();
    let completion_value = completion.as_ref().map_or_else(|throw| throw.value(), |value| *value);
    // SAFETY: The runtime passes a live interface object.
    let function_realm = unsafe { object_from_abi(function) }.shape().realm();
    verify_value_is_of_world_of_realm(
        vm,
        function_realm,
        completion_value,
        "the result of the constructor",
        &|| metadata.namespaced_name().into(),
    );
    completion_into_abi(completion.map(Value::as_object))
}

/// The [[Call]] and [[Construct]] behavior of every interface object and legacy factory function.
static INTERFACE_OBJECT_HOOKS: JSHostFunctionHooks = JSHostFunctionHooks {
    call: Some(call_interface_object),
    construct: Some(construct_interface_object),
    finalize: None,
};

/// The parent of the class of every interface prototype object. The classes share the parent's allocator, as each of
/// them has only one object per realm.
static INTERFACE_PROTOTYPE_OBJECT_PARENT_HOST_CLASS: JSHostClass = JSHostClass::new(
    JS_HOST_CLASS_OBJECT,
    "InterfacePrototypeObject",
    None,
    core::ptr::null(),
    0,
);

/// The parent of the class of every interface object and legacy factory function. The classes share the parent's
/// allocator, as each of them has only one object per realm.
static INTERFACE_CONSTRUCTOR_PARENT_HOST_CLASS: JSHostClass = JSHostClass::new(
    JS_HOST_CLASS_FUNCTION,
    "InterfaceConstructor",
    None,
    (&raw const INTERFACE_OBJECT_HOOKS).cast(),
    JS_HOST_CLASS_HAS_CONSTRUCTOR,
);

/// The class of the interface prototype object of an interface, whose name is the internal class name that errors
/// print, such as "[object Node] is not a constructor".
pub(crate) const fn interface_prototype_object_host_class(
    name: &'static str,
    has_immutable_prototype: bool,
) -> JSHostClass {
    let flags = if has_immutable_prototype {
        JS_HOST_CLASS_IMMUTABLE_PROTOTYPE
    } else {
        0
    };
    JSHostClass::new(
        JS_HOST_CLASS_OBJECT,
        name,
        Some(&INTERFACE_PROTOTYPE_OBJECT_PARENT_HOST_CLASS),
        core::ptr::null(),
        flags,
    )
}

/// The class of the interface object of an interface, or of a legacy factory function, whose user data is its
/// metadata.
pub(crate) const fn interface_object_host_class(
    name: &'static str,
    metadata: &'static InterfaceObjectMetadata,
) -> JSHostClass {
    JSHostClass {
        user_data: core::ptr::from_ref(metadata).cast(),
        ..JSHostClass::new(
            JS_HOST_CLASS_FUNCTION,
            name,
            Some(&INTERFACE_CONSTRUCTOR_PARENT_HOST_CLASS),
            (&raw const INTERFACE_OBJECT_HOOKS).cast(),
            JS_HOST_CLASS_HAS_CONSTRUCTOR,
        )
    }
}
