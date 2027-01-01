/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Host objects of kind JS_HOST_CLASS_OBJECT.
//!
//! The exported functions of this file run on the thread that owns the VM, and trust their arguments, as those of
//! embedding/object.rs do: `vm` is the embedder's VM, objects and realms are live cells of its heap, host classes are
//! tables that live as long as the process, and the embedder's cells are null or live GC cells of the same heap.
#![allow(
    clippy::missing_safety_doc,
    reason = "the module documentation states the contract every exported function shares"
)]

use core::ffi::c_void;
use core::ops::Range;
use core::ptr::NonNull;

use crate::embedding::abi_types::{
    JSRealm, cell_from_abi, completion_from_abi, object_into_abi, optional_cell_from_abi, optional_object_into_abi,
    value_from_abi, vm_from_abi,
};
use crate::embedding::error::error_data_from_host_hook;
use crate::embedding::hooks::lend_property_key_to_abi;
use crate::embedding::host::class_table::{
    add_host_class_flags_to_object, bool_completion_from_hook, completion_without_result_from_hook,
    get_cache_metadata_into_abi, host_class_from_abi, lend_object_to_hook, lookup_phase_into_abi,
    object_flags_of_host_class, optional_object_completion_from_hook, set_cache_metadata_into_abi,
    set_result_completion_from_hook,
};
use crate::embedding::host::host_array::HostArray;
use crate::embedding::host::host_function::HostFunction;
use crate::embedding::host::registry::runtime_class_and_allocator_of_host_class;
use crate::embedding::object::{property_descriptor_from_abi, property_descriptor_to_abi};
use crate::gc::class::{Class, cast_ref, define_cell, downcast_ref};
use crate::gc::class_id::ClassId;
use crate::gc::foreign::ForeignCellSlot;
use crate::gc::heap::RuntimeClassAllocator;
use crate::gc::root::MarkedVec;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::host_class::{
    JS_HOST_CLASS_IMMUTABLE_PROTOTYPE, JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS,
    JS_HOST_CLASS_NOT_CACHEABLE_FOR_INDEXED_PROPERTY_ABSENCE, JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE,
    JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH, JS_HOST_CLASS_OBJECT, JS_PD_CONFIGURABLE,
    JS_PD_ENUMERABLE, JS_PD_HAS_CONFIGURABLE, JS_PD_HAS_ENUMERABLE, JS_PD_HAS_VALUE, JS_PD_HAS_WRITABLE, JS_PD_PRESENT,
    JS_PD_WRITABLE, JSHostClass, JSHostObjectHooks, JSObject, JSPropertyDescriptor, JSVM, JSValue, JSValueSink,
};
pub use crate::layout::host_object::HostObject;
use crate::layout::object::object_flag;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error_data::ErrorData;
use crate::runtime::object::{
    CacheableGetPropertyMetadata, CacheableSetPropertyMetadata, MayInterfereWithIndexedPropertyAccess,
    ORDINARY_OBJECT_METHODS, Object, ObjectMethods, PropertyLookupPhase, SetResult,
    allocate_object_in_allocator_of_subclass,
};
use crate::runtime::property_descriptor::PropertyDescriptor;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::shape::Shape;

// The class that the class of every host class table of this kind extends. Its own internal methods are ordinary,
// and no object has it as its class.
define_cell!(HostObject, Object, extends: [Object], methods: ORDINARY_OBJECT_METHODS);

// SAFETY: The object and the embedder's two cells are all the cells a host object reaches.
libgc_api::trace_fields!(unsafe HostObject { base, wrappable, host_data; untraced: host_class });

/// Whether the own lookup of the objects of a host class table can answer for a name itself, before their prototype
/// chain does: the table has a hook for their own properties or for [[Get]].
fn host_objects_answer_for_names(table: &'static JSHostClass) -> bool {
    let hooks = table.host_object_hooks();
    hooks.get_own_property.is_some() || hooks.get.is_some()
}

/// Whether the lookups of an array index on the objects of a host class table may find what their indexed storage does
/// not say: the table has a hook for their own properties, [[HasProperty]], [[Get]], their indexed values or their
/// prototype. Like the objects of the engine's exotic classes that do, they are created with the flag that tells the
/// fast paths of indexed property access to use their internal methods.
fn host_objects_answer_for_indices(table: &'static JSHostClass) -> bool {
    let hooks = table.host_object_hooks();
    hooks.get_own_property.is_some()
        || hooks.has_property.is_some()
        || hooks.get.is_some()
        || hooks.get_indexed_value.is_some()
        || hooks.get_prototype_of.is_some()
}

/// The object flags of each new object of a host class table of kind JS_HOST_CLASS_OBJECT, beside those that every object
/// has.
pub fn flags_of_new_host_object(table: &'static JSHostClass) -> u16 {
    let flags = object_flags_of_host_class(table);
    match host_objects_answer_for_indices(table) {
        true => flags | object_flag::MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS,
        false => flags,
    }
}

/// The internal methods of the objects of a host class table: those of an ordinary object, with each method that the
/// table has a hook for calling the hook, as modified by the table's flags.
fn host_object_methods(table: &'static JSHostClass) -> ObjectMethods {
    let hooks = table.host_object_hooks();
    let mut methods = ObjectMethods {
        error_data: no_error_data,
        ..ORDINARY_OBJECT_METHODS
    };
    if hooks.get_prototype_of.is_some() {
        methods.internal_get_prototype_of = Some(get_prototype_of_through_hook);
    }
    if hooks.set_prototype_of.is_some() {
        methods.internal_set_prototype_of = Some(set_prototype_of_through_hook);
    } else if table.has_flag(JS_HOST_CLASS_IMMUTABLE_PROTOTYPE) {
        methods.internal_set_prototype_of = Some(Object::set_immutable_prototype);
    }
    if hooks.is_extensible.is_some() {
        methods.internal_is_extensible = Some(is_extensible_through_hook);
    }
    if hooks.prevent_extensions.is_some() {
        methods.internal_prevent_extensions = Some(prevent_extensions_through_hook);
    }
    if hooks.get_own_property.is_some() {
        methods.internal_get_own_property = Some(get_own_property_through_hook);
        if hooks.has_own_index.is_some() {
            methods.has_own_index = Some(has_own_index_through_hook);
        }
    }
    if hooks.define_own_property.is_some() {
        methods.internal_define_own_property = Some(define_own_property_through_hook);
    }
    if hooks.has_property.is_some() {
        methods.internal_has_property = Some(has_property_through_hook);
    }
    if hooks.get.is_some() {
        methods.internal_get = Some(get_through_hook);
    }
    if hooks.set.is_some() {
        methods.internal_set = Some(set_through_hook);
    }
    if hooks.delete_property.is_some() {
        methods.internal_delete = Some(delete_through_hook);
    }
    if hooks.own_property_keys.is_some() {
        methods.internal_own_property_keys = Some(own_property_keys_through_hook);
    }
    if hooks.preserve_identity.is_some() {
        methods.preserve_identity = Some(preserve_identity_through_hook);
    }
    // NB: The objects of a class that is not cacheable for the absence of any property have a flag for that (see
    //     object_flags_of_host_class()).
    if !table.has_flag(JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE)
        && table.has_flag(JS_HOST_CLASS_NOT_CACHEABLE_FOR_INDEXED_PROPERTY_ABSENCE)
    {
        methods.is_cacheable_for_absence_of = |_, _, property_key| !property_key.is_number();
    }
    if hooks.is_cacheable_for_inherited_property.is_some() {
        methods.is_cacheable_for_inherited_property = Some(is_cacheable_for_inherited_property_through_hook);
    }
    if table.has_flag(JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS) {
        methods.is_cacheable_across_realms = false;
    }
    // The fast paths read keys, attributes and values straight from the shape and storage and follow the shape's
    // prototype, so they would bypass these hooks.
    let hooks_answer_instead_of_the_shape = hooks.get_prototype_of.is_some()
        || hooks.get_own_property.is_some()
        || hooks.has_property.is_some()
        || hooks.get.is_some()
        || hooks.get_indexed_value.is_some()
        || hooks.own_property_keys.is_some();
    if hooks_answer_instead_of_the_shape
        || table.has_flag(JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH)
    {
        methods.eligible_for_own_property_enumeration_fast_path = Some(|_| false);
    }
    if hooks.error_data.is_some() {
        methods.error_data = error_data_through_hook;
    }
    if hooks.get_indexed_value.is_some() {
        // NB: The hook answers [[Get]] of array indices itself, so a [[Get]] hook would not see them.
        assert!(
            hooks.get.is_none(),
            "a host class has a get_indexed_value hook or a [[Get]] hook"
        );
        methods.internal_get = Some(get_through_indexed_value_hook);
        // Classes with both indexed hooks use indexed storage for the remaining indices. We can
        // combine HasProperty and Get as long as neither operation has to call another hook.
        if methods.has_own_index.is_some() && hooks.has_property.is_none() && hooks.get_prototype_of.is_none() {
            methods.get_own_index = Some(get_own_index_through_hook);
            if hooks.index_of_object.is_some() {
                methods.index_of_object = Some(index_of_object_through_hook);
            }
        }
    }
    methods
}

/// The class of the objects of `table`, which extends `parent`.
pub fn derive_host_object_class(table: &'static JSHostClass, parent: &'static Class) -> &'static Class {
    Class::derive_runtime(
        parent,
        table.class_name(),
        Box::leak(Box::new(host_object_methods(table))),
    )
}

fn hooks_of(object: &Object) -> &'static JSHostObjectHooks {
    as_host_object(object).host_class.host_object_hooks()
}

fn no_error_data(_: &Object) -> Option<&ErrorData> {
    None
}

// The internal methods of a class whose table has a hook for them. The runtime only installs each for a table with
// that hook, holds no borrow of its state across the call, and lends the hook the object and key for its duration.

fn get_prototype_of_through_hook(object: &Object, _vm: &Vm) -> ThrowCompletionOr<Option<Gc<Object>>> {
    let hook = hooks_of(object)
        .get_prototype_of
        .expect("the class has a [[GetPrototypeOf]] hook");
    // SAFETY: The hook takes an object of its class, and completes with null or a live object.
    unsafe { optional_object_completion_from_hook(hook(lend_object_to_hook(object))) }
}

fn set_prototype_of_through_hook(object: &Object, _vm: &Vm, prototype: Option<Gc<Object>>) -> ThrowCompletionOr<bool> {
    let hook = hooks_of(object)
        .set_prototype_of
        .expect("the class has a [[SetPrototypeOf]] hook");
    // SAFETY: The hook takes an object of its class and null or a live object.
    bool_completion_from_hook(unsafe { hook(lend_object_to_hook(object), optional_object_into_abi(prototype)) })
}

fn is_extensible_through_hook(object: &Object, _vm: &Vm) -> ThrowCompletionOr<bool> {
    let hook = hooks_of(object)
        .is_extensible
        .expect("the class has an [[IsExtensible]] hook");
    // SAFETY: The hook takes an object of its class.
    bool_completion_from_hook(unsafe { hook(lend_object_to_hook(object)) })
}

fn prevent_extensions_through_hook(object: &Object, _vm: &Vm) -> ThrowCompletionOr<bool> {
    let hook = hooks_of(object)
        .prevent_extensions
        .expect("the class has a [[PreventExtensions]] hook");
    // SAFETY: The hook takes an object of its class.
    bool_completion_from_hook(unsafe { hook(lend_object_to_hook(object)) })
}

fn get_own_property_through_hook(
    object: &Object,
    _vm: &Vm,
    key: &PropertyKey,
) -> ThrowCompletionOr<Option<PropertyDescriptor>> {
    let hook = hooks_of(object)
        .get_own_property
        .expect("the class has a [[GetOwnProperty]] hook");
    let mut descriptor = property_descriptor_to_abi(None);
    // SAFETY: The hook takes an object of its class, a key, and a zeroed descriptor to fill in.
    completion_without_result_from_hook(unsafe {
        hook(
            lend_object_to_hook(object),
            lend_property_key_to_abi(key),
            &raw mut descriptor,
        )
    })?;
    // SAFETY: The getter and setter of a descriptor that a hook fills in are null or live functions.
    Ok(unsafe { property_descriptor_from_hook(&descriptor) })
}

/// The descriptor that a [[GetOwnProperty]] hook filled in. A data property with all of its attributes, such as an
/// indexed or named property of a collection, skips the general conversion, since reads of such properties spend a
/// measurable share of their time in it.
///
/// # Safety
///
/// The getter and setter of the descriptor must be null or live functions.
unsafe fn property_descriptor_from_hook(descriptor: &JSPropertyDescriptor) -> Option<PropertyDescriptor> {
    const COMPLETE_DATA_DESCRIPTOR_FLAGS: u16 =
        JS_PD_PRESENT | JS_PD_HAS_VALUE | JS_PD_HAS_WRITABLE | JS_PD_HAS_ENUMERABLE | JS_PD_HAS_CONFIGURABLE;
    const ATTRIBUTE_FLAGS: u16 = JS_PD_WRITABLE | JS_PD_ENUMERABLE | JS_PD_CONFIGURABLE;
    if descriptor.flags & !ATTRIBUTE_FLAGS == COMPLETE_DATA_DESCRIPTOR_FLAGS {
        return Some(PropertyDescriptor {
            value: Some(Value::from_bits(descriptor.value)),
            writable: Some(descriptor.flags & JS_PD_WRITABLE != 0),
            enumerable: Some(descriptor.flags & JS_PD_ENUMERABLE != 0),
            configurable: Some(descriptor.flags & JS_PD_CONFIGURABLE != 0),
            ..Default::default()
        });
    }
    // SAFETY: The caller guarantees that the getter and setter are null or live functions.
    unsafe { property_descriptor_from_abi(descriptor) }
}

fn define_own_property_through_hook(
    object: &Object,
    _vm: &Vm,
    key: &PropertyKey,
    descriptor: &mut PropertyDescriptor,
    precomputed_get_own_property: Option<&Option<PropertyDescriptor>>,
) -> ThrowCompletionOr<bool> {
    let hook = hooks_of(object)
        .define_own_property
        .expect("the class has a [[DefineOwnProperty]] hook");
    call_define_own_property_hook(hook, object, key, descriptor, precomputed_get_own_property)
}

pub(super) fn call_define_own_property_hook(
    hook: crate::layout::host_class::DefineOwnPropertyHook,
    object: &Object,
    key: &PropertyKey,
    descriptor: &mut PropertyDescriptor,
    precomputed_get_own_property: Option<&Option<PropertyDescriptor>>,
) -> ThrowCompletionOr<bool> {
    let mut abi_descriptor = property_descriptor_to_abi(Some(descriptor));
    let abi_precomputed_get_own_property =
        precomputed_get_own_property.map(|precomputed| property_descriptor_to_abi(precomputed.as_ref()));
    // SAFETY: The hook takes an object of its class, a key, a present descriptor it may update, and null or the
    //         result of a [[GetOwnProperty]] the caller already ran.
    let completion = unsafe {
        hook(
            lend_object_to_hook(object),
            lend_property_key_to_abi(key),
            &raw mut abi_descriptor,
            abi_precomputed_get_own_property
                .as_ref()
                .map_or(core::ptr::null(), core::ptr::from_ref),
        )
    };
    // SAFETY: The getter and setter of a descriptor that a hook writes back are null or live functions.
    if let Some(descriptor_written_back_by_hook) = unsafe { property_descriptor_from_abi(&abi_descriptor) } {
        *descriptor = descriptor_written_back_by_hook;
    }
    bool_completion_from_hook(completion)
}

fn has_own_index_through_hook(object: &Object, key: &PropertyKey) -> bool {
    let hook = hooks_of(object)
        .has_own_index
        .expect("the class has a has_own_index hook");
    // SAFETY: The hook takes an object of its class and an array index.
    unsafe { hook(lend_object_to_hook(object), key.as_number()) }
}

fn has_property_through_hook(object: &Object, _vm: &Vm, key: &PropertyKey) -> ThrowCompletionOr<bool> {
    let hook = hooks_of(object)
        .has_property
        .expect("the class has a [[HasProperty]] hook");
    // SAFETY: The hook takes an object of its class and a key.
    bool_completion_from_hook(unsafe { hook(lend_object_to_hook(object), lend_property_key_to_abi(key)) })
}

fn get_own_index_through_hook(object: &Object, index: u32) -> ThrowCompletionOr<Value> {
    let hook = hooks_of(object)
        .get_indexed_value
        .expect("the class has a get_indexed_value hook");
    // SAFETY: The hook takes an object of its class and an index.
    completion_from_abi(unsafe { hook(lend_object_to_hook(object), index) })
}

fn index_of_object_through_hook(object: &Object, value: Gc<Object>, indices: Range<u32>) -> Value {
    let hook = hooks_of(object)
        .index_of_object
        .expect("the class has an index_of_object hook");
    // SAFETY: The hook takes an object of its class and a live object.
    value_from_abi(unsafe {
        hook(
            lend_object_to_hook(object),
            lend_object_to_hook(&value),
            indices.start,
            indices.end,
        )
    })
}

/// [[Get]] of a class with a get_indexed_value hook: the hook's value for an array index it answers, and otherwise
/// OrdinaryGet.
fn get_through_indexed_value_hook(
    object: &Object,
    vm: &Vm,
    key: &PropertyKey,
    receiver: Value,
    cacheable_metadata: Option<&mut CacheableGetPropertyMetadata>,
    phase: PropertyLookupPhase,
) -> ThrowCompletionOr<Value> {
    if key.is_number() {
        let value = get_own_index_through_hook(object, key.as_number())?;
        if !value.is_empty() {
            return Ok(value);
        }
    }
    object.ordinary_get(vm, key, receiver, cacheable_metadata, phase)
}

fn get_through_hook(
    object: &Object,
    _vm: &Vm,
    key: &PropertyKey,
    receiver: Value,
    cacheable_metadata: Option<&mut CacheableGetPropertyMetadata>,
    phase: PropertyLookupPhase,
) -> ThrowCompletionOr<Value> {
    let hook = hooks_of(object).get.expect("the class has a [[Get]] hook");
    // SAFETY: The hook takes an object of its class, a key, and the caller's cache metadata and phase, which it
    //         passes on untouched, if at all, to the engine operation it delegates to.
    completion_from_abi(unsafe {
        hook(
            lend_object_to_hook(object),
            lend_property_key_to_abi(key),
            receiver.0,
            get_cache_metadata_into_abi(cacheable_metadata),
            lookup_phase_into_abi(phase),
        )
    })
}

fn set_through_hook(
    object: &Object,
    _vm: &Vm,
    key: &PropertyKey,
    value: Value,
    receiver: Value,
    cacheable_metadata: Option<&mut CacheableSetPropertyMetadata>,
    phase: PropertyLookupPhase,
) -> ThrowCompletionOr<SetResult> {
    let hook = hooks_of(object).set.expect("the class has a [[Set]] hook");
    // SAFETY: As for [[Get]].
    set_result_completion_from_hook(unsafe {
        hook(
            lend_object_to_hook(object),
            lend_property_key_to_abi(key),
            value.0,
            receiver.0,
            set_cache_metadata_into_abi(cacheable_metadata),
            lookup_phase_into_abi(phase),
        )
    })
}

fn delete_through_hook(object: &Object, _vm: &Vm, key: &PropertyKey) -> ThrowCompletionOr<bool> {
    let hook = hooks_of(object)
        .delete_property
        .expect("the class has a [[Delete]] hook");
    // SAFETY: The hook takes an object of its class and a key.
    bool_completion_from_hook(unsafe { hook(lend_object_to_hook(object), lend_property_key_to_abi(key)) })
}

/// Appends a key that an [[OwnPropertyKeys]] hook hands its sink to the list that is the sink's context.
unsafe extern "C" fn append_key_to_list(keys: *mut c_void, key: JSValue) {
    // SAFETY: The sink's context is the rooted list of keys of the [[OwnPropertyKeys]] call that made the sink.
    let keys = unsafe { &*keys.cast::<MarkedVec<'_, Value>>() };
    keys.push(Value::from_bits(key));
}

fn own_property_keys_through_hook<'vm>(object: &Object, vm: &'vm Vm) -> ThrowCompletionOr<MarkedVec<'vm, Value>> {
    let hook = hooks_of(object)
        .own_property_keys
        .expect("the class has an [[OwnPropertyKeys]] hook");
    let keys = MarkedVec::new(vm);
    let mut sink = JSValueSink {
        context: core::ptr::from_ref(&keys).cast_mut().cast(),
        append: Some(append_key_to_list),
    };
    // SAFETY: The hook takes an object of its class and a sink, whose list roots the keys appended to it.
    completion_without_result_from_hook(unsafe { hook(lend_object_to_hook(object), &raw mut sink) })?;
    Ok(keys)
}

fn is_cacheable_for_inherited_property_through_hook(object: &Object) -> bool {
    let hook = hooks_of(object)
        .is_cacheable_for_inherited_property
        .expect("the class has an is_cacheable_for_inherited_property hook");
    // SAFETY: The hook takes an object of its class.
    unsafe { hook(lend_object_to_hook(object)) }
}

fn preserve_identity_through_hook(object: &Object) {
    let hook = hooks_of(object)
        .preserve_identity
        .expect("the class has a preserve_identity hook");
    // SAFETY: The hook takes an object of its class.
    unsafe { hook(lend_object_to_hook(object)) }
}

fn error_data_through_hook(object: &Object) -> Option<&ErrorData> {
    let hook = hooks_of(object).error_data.expect("the class has an error_data hook");
    // SAFETY: The hook takes an object of its class, and returns null or error data that lives as long as the object,
    //         in a cell the object keeps alive.
    unsafe { error_data_from_host_hook(object, hook(lend_object_to_hook(object))) }
}

impl HostObject {
    /// HostObject::create(): a host object of the class `table` describes, with `prototype` as its [[Prototype]],
    /// holding the embedder's `wrappable` and `host_data` cells.
    ///
    /// # Safety
    ///
    /// `table` must be of kind JS_HOST_CLASS_OBJECT, and `wrappable` and `host_data` must be absent or live cells of
    /// the VM's heap.
    pub unsafe fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        table: &'static JSHostClass,
        prototype: Option<Gc<Object>>,
        wrappable: Option<NonNull<c_void>>,
        host_data: Option<NonNull<c_void>>,
    ) -> Gc<HostObject> {
        let shape = Self::shared_shape_for_new_object(vm, realm, table, prototype).unwrap_or_else(|| {
            let shape = Shape::create(vm, realm);
            if let Some(prototype) = prototype {
                shape.set_prototype_without_transition(vm, prototype);
            }
            shape
        });
        // SAFETY: The caller passes a table of this kind and absent or live cells, and the shape is a new object's.
        unsafe { Self::create_with_shape(vm, table, shape, wrappable, host_data) }
    }

    /// The shape that create() gives each new host object of the class `table` describes with `prototype` as its
    /// [[Prototype]] in `realm`, which all of them share, or none if each of them gets a shape of its own, as the
    /// objects of a class with JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS do. Like any shape that objects share, it
    /// does not change: an object that changes moves to another shape.
    pub fn shared_shape_for_new_object(
        vm: &Vm,
        realm: Gc<Realm>,
        table: &'static JSHostClass,
        prototype: Option<Gc<Object>>,
    ) -> Option<Gc<Shape>> {
        if table.has_flag(JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS) {
            return None;
        }
        assert!(
            table.kind == JS_HOST_CLASS_OBJECT,
            "the host class {} is not a class of host objects",
            table.class_name()
        );
        if host_objects_answer_for_names(table) {
            return Some(
                realm
                    .intrinsics()
                    .shape_for_new_host_object_answering_for_names(vm, table, prototype),
            );
        }
        Some(Object::shape_for_new_object_with_prototype(vm, realm, prototype))
    }

    /// create() with the shape that shared_shape_for_new_object() returned for the table, the prototype and the realm,
    /// which an embedder that creates many objects of the class keeps, so that it does not have to be found again for
    /// each of them.
    ///
    /// # Safety
    ///
    /// As for create(), and `shape` must be a shape that shared_shape_for_new_object() returned for `table`.
    pub unsafe fn create_with_shared_shape(
        vm: &Vm,
        table: &'static JSHostClass,
        shape: Gc<Shape>,
        wrappable: Option<NonNull<c_void>>,
        host_data: Option<NonNull<c_void>>,
    ) -> Gc<HostObject> {
        assert!(
            !table.has_flag(JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS),
            "the objects of the host class {} share no shape",
            table.class_name()
        );
        // SAFETY: The caller passes a table of this kind, absent or live cells, and a shape that the new objects of the
        //         table share.
        unsafe { Self::create_with_shape(vm, table, shape, wrappable, host_data) }
    }

    /// create_with_shared_shape() with the allocator of the table, which an embedder that keeps the shape may keep
    /// next to it, so that each new object does not have to find the runtime class and the allocator of the table.
    ///
    /// # Safety
    ///
    /// As for create_with_shared_shape(), with the table of the allocator as `table`, and the allocator must be one
    /// that HostObjectAllocator::of() returned for the VM's heap.
    pub unsafe fn create_with_shared_shape_and_allocator(
        vm: &Vm,
        allocator: HostObjectAllocator,
        shape: Gc<Shape>,
        wrappable: Option<NonNull<c_void>>,
        host_data: Option<NonNull<c_void>>,
    ) -> Gc<HostObject> {
        let table = allocator.table;
        assert!(
            !table.has_flag(JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS),
            "the objects of the host class {} share no shape",
            table.class_name()
        );
        // SAFETY: Guaranteed by the caller, and the allocator is the one of the table.
        unsafe { Self::create_with_shape_and_allocator(vm, allocator, shape, wrappable, host_data) }
    }

    /// # Safety
    ///
    /// As for create(), and `shape` must be the shape of a new object of the table.
    unsafe fn create_with_shape(
        vm: &Vm,
        table: &'static JSHostClass,
        shape: Gc<Shape>,
        wrappable: Option<NonNull<c_void>>,
        host_data: Option<NonNull<c_void>>,
    ) -> Gc<HostObject> {
        let allocator = HostObjectAllocator::of(vm, table);
        // SAFETY: Guaranteed by the caller, and the allocator is the one of the table.
        unsafe { Self::create_with_shape_and_allocator(vm, allocator, shape, wrappable, host_data) }
    }

    /// # Safety
    ///
    /// As for create_with_shape(), with the table of the allocator as `table`, and the allocator must be one that
    /// HostObjectAllocator::of() returned for the VM's heap.
    unsafe fn create_with_shape_and_allocator(
        vm: &Vm,
        HostObjectAllocator {
            table,
            allocator,
            object_flags,
        }: HostObjectAllocator,
        shape: Gc<Shape>,
        wrappable: Option<NonNull<c_void>>,
        host_data: Option<NonNull<c_void>>,
    ) -> Gc<HostObject> {
        // NB: An embedder that keeps the shared shape of a class passes it to the callers of this, so check that it is the one the
        //     lineage of the class gives for the prototype. The objects of a class that is not cacheable across realms
        //     each get a new shape, which no other object has.
        debug_assert!(
            table.has_flag(JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS)
                || Self::shared_shape_for_new_object(vm, shape.realm(), table, shape.prototype()) == Some(shape),
            "a new host object of the class {} gets a shape of another lineage",
            table.class_name()
        );
        // OPTIMIZATION: The class of a host class table of this kind extends HostObject and has cells of its size, which
        //               was asserted once, when the allocator of the table was created (see
        //               runtime_class_and_allocator_of_host_class()), so neither the object nor its allocation walks the
        //               chain of the class's parents again.
        // SAFETY: The class extends HostObject, which extends Object.
        let base = unsafe {
            Object::new_with_shape_of_object_class(allocator.class(), shape, MayInterfereWithIndexedPropertyAccess::No)
        };
        add_host_class_flags_to_object(vm, object_flags, &base);
        let host_object = HostObject {
            base,
            host_class: table,
            // SAFETY: The caller passes absent or live cells, which the slots then keep alive.
            wrappable: unsafe { ForeignCellSlot::new(wrappable) },
            // SAFETY: As above.
            host_data: unsafe { ForeignCellSlot::new(host_data) },
        };
        // NB: The class of a host class table of this kind has the ordinary initialize method (see
        //     host_object_methods()), which does nothing, so the object is not initialized through its class.
        // SAFETY: The allocator's class extends HostObject and has cells of its size, as the allocators of host class
        //         tables of this kind do.
        unsafe { allocate_object_in_allocator_of_subclass(vm, allocator, |_| host_object) }
    }
}

/// The runtime class and the allocator of the objects of a host class table of kind JS_HOST_CLASS_OBJECT in the heap of
/// a VM, which an embedder that creates many objects of the table may keep, see
/// HostObject::create_with_shared_shape_and_allocator().
#[derive(Clone, Copy)]
pub struct HostObjectAllocator {
    table: &'static JSHostClass,
    allocator: RuntimeClassAllocator,
    /// The flags of each new object of the table, beside those that every object has.
    /// OPTIMIZATION: They are the same for all objects of the table, so a new object does not look at the flags and
    ///               the hooks of the table.
    object_flags: u16,
}

impl HostObjectAllocator {
    /// The allocator of the objects of `table`, which must be of kind JS_HOST_CLASS_OBJECT, in the heap of the VM.
    pub fn of(vm: &Vm, table: &'static JSHostClass) -> Self {
        let (_, allocator) = runtime_class_and_allocator_of_host_class(vm, table, JS_HOST_CLASS_OBJECT);
        Self {
            table,
            allocator,
            object_flags: flags_of_new_host_object(table),
        }
    }

    /// The table whose objects the allocator allocates.
    pub fn table(&self) -> &'static JSHostClass {
        self.table
    }
}

/// The host object an internal method of a host object class was called on.
pub(crate) fn as_host_object(object: &Object) -> &HostObject {
    cast_ref(object)
}

/// HostObjectHasImpureLookupInternalMethods(object): whether a hook of the object's host class looks its properties or
/// its prototype up, which may run script.
pub(crate) fn host_object_has_impure_lookup_internal_methods(object: &Object) -> bool {
    if object.class().id != ClassId::HostObject {
        return false;
    }
    let hooks = hooks_of(object);
    hooks.get_prototype_of.is_some() || hooks.get_own_property.is_some() || hooks.get.is_some()
}

/// host_class_of(): the host class of an object of any host kind, or none for any other object.
#[inline]
pub fn host_class_of(object: &Object) -> Option<&'static JSHostClass> {
    host_class_and_data_slot_of(object).map(|(host_class, _)| host_class)
}

/// is_host_instance_of(): whether the object's host class is `table` or derives from it through JSHostClass::parent.
#[inline]
pub fn is_host_instance_of(object: &Object, table: &'static JSHostClass) -> bool {
    host_class_of(object).is_some_and(|host_class| host_class.is_or_derives_from(table))
}

/// The slot of an object of any host kind that holds the embedder's companion cell.
#[inline]
fn host_data_slot_of(object: &Object) -> Option<&ForeignCellSlot> {
    host_class_and_data_slot_of(object).map(|(_, host_data)| host_data)
}

#[inline]
fn host_class_and_data_slot_of(object: &Object) -> Option<(&'static JSHostClass, &ForeignCellSlot)> {
    // OPTIMIZATION: The class of the object, which every host class of a kind shares the layout of, tells its kind, so
    //               the object is not cast with another look at its class.
    let object = core::ptr::from_ref(object);
    // SAFETY: Each cast is to the layout of the kind of the object, which its class tells.
    unsafe {
        match (*object).class().id {
            ClassId::HostObject => {
                let object = &*object.cast::<HostObject>();
                Some((object.host_class, &object.host_data))
            }
            ClassId::HostFunction => {
                let object = &*object.cast::<HostFunction>();
                Some((object.host_class, &object.host_data))
            }
            ClassId::HostArray => {
                let object = &*object.cast::<HostArray>();
                Some((object.host_class, &object.host_data))
            }
            _ => None,
        }
    }
}

/// host_data_of(): the companion cell of a host object of any kind, or none.
#[inline]
pub fn host_data_of(object: &Object) -> Option<NonNull<c_void>> {
    host_data_slot_of(object).and_then(ForeignCellSlot::get)
}

/// The embedder's implementation object that a platform object wraps, the cell in its wrappable slot, as LibWeb's
/// C++ wrappable_impl_from() finds it, or none for an object that is no platform object or wraps none, such as a
/// WindowProxy.
#[inline(always)]
pub fn wrappable_of(object: &Object) -> Option<NonNull<c_void>> {
    if !object.is_platform_object() {
        return None;
    }
    downcast_ref::<Object, HostObject>(object).and_then(|host_object| host_object.wrappable.get())
}

/// Replaces the companion cell of a host object of any kind.
///
/// # Safety
///
/// `host_data` must be absent or a live cell of the VM's heap.
pub unsafe fn set_host_data(object: &Object, host_data: Option<NonNull<c_void>>) {
    let slot = host_data_slot_of(object).expect("only host objects have host data");
    // SAFETY: The caller passes an absent or live cell, which the slot then keeps alive.
    unsafe { slot.set(host_data) };
}

// The embedding ABI of host objects, and of what every kind of host object shares

/// HostObject::create(): a host object of `host_class`, a table of kind JS_HOST_CLASS_OBJECT, with
/// `prototype_or_null` as its [[Prototype]]. `wrappable_or_null` is the embedder's
/// implementation object, which direct getter functions read at JS_HOST_OBJECT_WRAPPABLE_OFFSET, and
/// `host_data_or_null` a cell with the rest of its per-object state; the object keeps both alive. Returns an unrooted
/// object. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_host_object_create(
    vm: *mut JSVM,
    realm: *mut JSRealm,
    host_class: *const JSHostClass,
    prototype_or_null: *mut JSObject,
    wrappable_or_null: *mut c_void,
    host_data_or_null: *mut c_void,
) -> *mut JSObject {
    // SAFETY: See the module documentation.
    unsafe {
        object_into_abi(HostObject::create(
            vm_from_abi(vm),
            cell_from_abi::<JSRealm>(realm),
            host_class_from_abi(host_class),
            optional_cell_from_abi::<JSObject>(prototype_or_null),
            NonNull::new(wrappable_or_null),
            NonNull::new(host_data_or_null),
        ))
    }
}
