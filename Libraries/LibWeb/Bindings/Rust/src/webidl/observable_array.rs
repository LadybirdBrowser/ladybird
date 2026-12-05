/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Observable arrays, https://webidl.spec.whatwg.org/#idl-observable-array.
//!
//! Script sees an observable array as an Array exotic object of a host class of its own, whose [[DefineOwnProperty]],
//! [[Set]] and [[Delete]] follow the defineProperty, set and deleteProperty traps of the handler of an observable array
//! exotic object. The array itself holds the backing list, and the type of the array provides the algorithms.

use libjs_rust::api::{
    Attribute, ErrorKind, ErrorType, Gc, HostArray, JSCompletion, JSHostArrayHooks, JSObject, JSPropertyDescriptor,
    JSPropertyKey, JSSetCacheMetadata, JSValue, Must, PropertyAttributes, PropertyDescriptor, PropertyKey,
    ThrowCompletionOr, Value, Vm, completion_into_abi, lookup_phase_lent_to_hook, object_from_abi,
    property_descriptor_for_hook, property_descriptor_lent_to_hook, property_key_lent_to_hook,
    set_cache_metadata_lent_to_hook,
};

use crate::bindings::cpp_cell::vm_of_cell;

/// The type of the elements of an observable array, and the algorithms that the array runs as script changes it.
pub(crate) trait ObservableArrayType {
    /// Converts the value to the type of the elements, which throws if it does not convert. The algorithms take the
    /// value that this accepted.
    fn convert_to_idl_value(vm: &Vm, array: Gc<HostArray>, value: Value) -> ThrowCompletionOr<()>;

    /// The set an indexed value algorithm, given the value and the index.
    fn set_an_indexed_value(vm: &Vm, array: Gc<HostArray>, value: Value, index: u32) -> ThrowCompletionOr<()>;

    /// The delete an indexed value algorithm, given the value and the index.
    fn delete_an_indexed_value(vm: &Vm, array: Gc<HostArray>, value: Value, index: u32) -> ThrowCompletionOr<()>;

    /// Runs after the backing list changed, once the algorithms for the change have run.
    fn backing_list_changed(array: Gc<HostArray>);
}

/// The hooks of the host class of the observable arrays of the type.
pub(crate) const fn observable_array_hooks<T: ObservableArrayType>() -> JSHostArrayHooks {
    JSHostArrayHooks {
        define_own_property: Some(define_own_property::<T>),
        set: Some(set::<T>),
        delete_property: Some(delete_property::<T>),
    }
}

/// The size of the backing list.
pub(crate) fn length(vm: &Vm, array: Gc<HostArray>) -> u32 {
    let length = libjs_rust::api::length_of_array_like(vm, &array).must();
    u32::try_from(length).expect("the length of an array fits in 32 bits")
}

/// The value of the element at the index, which is nothing for a hole, an accessor or an index past the end. Reading
/// it never runs script.
pub(crate) fn element_value(vm: &Vm, array: Gc<HostArray>, index: u32) -> Option<Value> {
    if index >= length(vm, array) {
        return None;
    }
    array
        .internal_get_own_property(vm, &PropertyKey::from(index))
        .must()
        .and_then(|descriptor| descriptor.value)
}

/// Appends the value, which must convert to the type of the elements, as setting the indexed value at the end does.
/// Unlike CreateDataProperty, this also appends to an array that script has made non-extensible or frozen.
pub(crate) fn append<T: ObservableArrayType>(vm: &Vm, array: Gc<HostArray>, value: Value) -> ThrowCompletionOr<()> {
    T::convert_to_idl_value(vm, array, value)?;
    T::set_an_indexed_value(vm, array, value, length(vm, array))?;
    array.indexed_append(
        value,
        PropertyAttributes::new(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
    );
    T::backing_list_changed(array);
    Ok(())
}

/// Empties the backing list. Each delete an indexed value algorithm runs while its element is still in the array, as
/// in the deleteProperty trap, and may read the elements that remain. Unlike [[Delete]], taking an element ignores any
/// attributes that script has given it.
pub(crate) fn clear<T: ObservableArrayType>(vm: &Vm, array: Gc<HostArray>) {
    while length(vm, array) != 0 {
        // NB: A hole holds no value to delete.
        if let Some(deleted_value) = element_value(vm, array, 0) {
            T::delete_an_indexed_value(vm, array, deleted_value, 0).must();
        }
        array.indexed_take_first();
        T::backing_list_changed(array);
    }
}

/// The observable array that a hook runs on, and the VM.
///
/// # Safety
///
/// `array` must be a live observable array that the runtime lent the hook.
unsafe fn array_and_vm<'a>(array: *mut JSObject) -> (Gc<HostArray>, &'a Vm) {
    // SAFETY: Guaranteed by the caller.
    let (object, vm) = unsafe { (object_from_abi(array), vm_of_cell(array.cast_const().cast())) };
    (
        object
            .downcast::<HostArray>()
            .expect("an observable array is a host array"),
        vm,
    )
}

/// Runs the delete an indexed value algorithm for the element at the index, unless it is a hole.
fn run_delete_an_indexed_value<T: ObservableArrayType>(
    vm: &Vm,
    array: Gc<HostArray>,
    index: u32,
) -> ThrowCompletionOr<()> {
    match element_value(vm, array, index) {
        Some(deleted_value) => T::delete_an_indexed_value(vm, array, deleted_value, index),
        None => Ok(()),
    }
}

/// Object.preventExtensions() can make the backing array refuse a store. Check before running the algorithms.
fn can_store(vm: &Vm, array: Gc<HostArray>, property_key: &PropertyKey) -> bool {
    match array.internal_get_own_property(vm, property_key).must() {
        None => array.extensible(),
        Some(descriptor) => descriptor.is_data_descriptor() && descriptor.writable.unwrap_or(false),
    }
}

fn can_remove(vm: &Vm, array: Gc<HostArray>, index: u32) -> bool {
    match array.internal_get_own_property(vm, &PropertyKey::from(index)).must() {
        None => true,
        Some(descriptor) => descriptor.configurable.unwrap_or(false),
    }
}

/// Sets the length of the array as removing the last item from the backing list does.
fn remove_last_item(vm: &Vm, array: Gc<HostArray>, index: u32) -> ThrowCompletionOr<bool> {
    let mut descriptor = PropertyDescriptor {
        value: Some(Value::from_f64(f64::from(index))),
        ..Default::default()
    };
    array.array_define_own_property(vm, &vm.names.length, &mut descriptor, None)
}

// https://webidl.spec.whatwg.org/#js-observable-array-defineProperty
unsafe extern "C" fn define_own_property<T: ObservableArrayType>(
    array: *mut JSObject,
    property_key: JSPropertyKey,
    descriptor: *mut JSPropertyDescriptor,
    precomputed_get_own_property: *const JSPropertyDescriptor,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live array of its class, a key, a present descriptor that it may write back,
    //         and null or the result of a [[GetOwnProperty]] it already ran.
    let ((array, vm), property_key, mut property_descriptor, precomputed_get_own_property) = unsafe {
        (
            array_and_vm(array),
            property_key_lent_to_hook(&property_key),
            property_descriptor_lent_to_hook(&*descriptor).expect("the runtime passes a present descriptor"),
            precomputed_get_own_property
                .as_ref()
                .map(|precomputed| property_descriptor_lent_to_hook(precomputed)),
        )
    };
    let result = define_own_property_steps::<T>(
        vm,
        array,
        property_key,
        &mut property_descriptor,
        precomputed_get_own_property.as_ref(),
    );
    // SAFETY: The runtime passes a descriptor that the hook may write back.
    unsafe { descriptor.write(property_descriptor_for_hook(Some(&property_descriptor))) };
    completion_into_abi(result)
}

fn define_own_property_steps<T: ObservableArrayType>(
    vm: &Vm,
    array: Gc<HostArray>,
    property_key: &PropertyKey,
    descriptor: &mut PropertyDescriptor,
    precomputed_get_own_property: Option<&Option<PropertyDescriptor>>,
) -> ThrowCompletionOr<bool> {
    // 1. Let handler be the this value.
    // 2. Let descriptor be ! ToPropertyDescriptor(descriptorObj).
    // NB: LibJS passes the host array and the converted property descriptor to this hook.

    // 3. If P is "length", then:
    if *property_key == vm.names.length {
        // 1. If IsAccessorDescriptor(descriptor) is true, then return false.
        if descriptor.is_accessor_descriptor() {
            return Ok(false);
        }

        // 2. If descriptor.[[Configurable]] is present and has the value true, then return false.
        if descriptor.configurable.unwrap_or(false) {
            return Ok(false);
        }

        // 3. If descriptor.[[Enumerable]] is present and has the value true, then return false.
        if descriptor.enumerable.unwrap_or(false) {
            return Ok(false);
        }

        // 4. If descriptor.[[Writable]] is present and has the value false, then return false.
        if !descriptor.writable.unwrap_or(true) {
            return Ok(false);
        }

        // 5. If descriptor.[[Value]] is present, then return the result of setting the length given handler and
        //    descriptor.[[Value]].
        if let Some(value) = descriptor.value {
            return set_the_length::<T>(vm, array, value);
        }

        // 6. Return true.
        return Ok(true);
    }

    // 4. If P is an array index, then:
    if property_key.is_number() {
        // 1. If IsAccessorDescriptor(descriptor) is true, then return false.
        if descriptor.is_accessor_descriptor() {
            return Ok(false);
        }

        // 2. If descriptor.[[Configurable]] is present and has the value false, then return false.
        if !descriptor.configurable.unwrap_or(true) {
            return Ok(false);
        }

        // 3. If descriptor.[[Enumerable]] is present and has the value false, then return false.
        if !descriptor.enumerable.unwrap_or(true) {
            return Ok(false);
        }

        // 4. If descriptor.[[Writable]] is present and has the value false, then return false.
        if !descriptor.writable.unwrap_or(true) {
            return Ok(false);
        }

        // 5. If descriptor.[[Value]] is present, then return the result of setting the indexed value given handler,
        //    P, and descriptor.[[Value]].
        if let Some(value) = descriptor.value {
            return set_the_indexed_value::<T>(vm, array, property_key.as_number(), value);
        }

        // 6. Return true.
        return Ok(true);
    }

    // 5. Return ? O.[[DefineOwnProperty]](P, descriptor).
    array.array_define_own_property(vm, property_key, descriptor, precomputed_get_own_property)
}

// https://webidl.spec.whatwg.org/#js-observable-array-set
unsafe extern "C" fn set<T: ObservableArrayType>(
    array: *mut JSObject,
    property_key: JSPropertyKey,
    value: JSValue,
    receiver: JSValue,
    cache_metadata: *mut JSSetCacheMetadata,
    phase: u8,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live array of its class, a key, a value and a receiver, and its cache
    //         metadata.
    let ((array, vm), property_key, value, receiver, cache_metadata) = unsafe {
        (
            array_and_vm(array),
            property_key_lent_to_hook(&property_key),
            Value::from_raw(value),
            Value::from_raw(receiver),
            set_cache_metadata_lent_to_hook(cache_metadata),
        )
    };
    let phase = lookup_phase_lent_to_hook(phase);

    // 2. If P is "length", then return the result of setting the length given handler and V.
    if *property_key == vm.names.length {
        return completion_into_abi(set_the_length::<T>(vm, array, value));
    }

    // 3. If P is an array index, then return the result of setting the indexed value given handler, P, and V.
    if property_key.is_number() {
        return completion_into_abi(set_the_indexed_value::<T>(vm, array, property_key.as_number(), value));
    }

    // 4. Return ? O.[[Set]](P, V, Receiver).
    completion_into_abi(array.array_set(vm, property_key, value, receiver, cache_metadata, phase))
}

// https://webidl.spec.whatwg.org/#js-observable-array-deleteProperty
unsafe extern "C" fn delete_property<T: ObservableArrayType>(
    array: *mut JSObject,
    property_key: JSPropertyKey,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live array of its class and a key.
    let ((array, vm), property_key) = unsafe { (array_and_vm(array), property_key_lent_to_hook(&property_key)) };
    completion_into_abi(delete_property_steps::<T>(vm, array, property_key))
}

fn delete_property_steps<T: ObservableArrayType>(
    vm: &Vm,
    array: Gc<HostArray>,
    property_key: &PropertyKey,
) -> ThrowCompletionOr<bool> {
    // 2. If P is "length", then return false.
    if *property_key == vm.names.length {
        return Ok(false);
    }

    // 3. If P is an array index, then:
    if property_key.is_number() {
        // 1. Let oldLen be handler.[[BackingList]]'s size.
        let old_length = length(vm, array);

        // 2. Let index be ! ToUint32(P).
        let index = property_key.as_number();

        // 3. If index ≠ oldLen − 1, then return false.
        if old_length == 0 || index != old_length - 1 {
            return Ok(false);
        }

        if !can_store(vm, array, &vm.names.length) || !can_remove(vm, array, index) {
            return Ok(false);
        }

        // 4. Perform the algorithm steps given by handler.[[DeleteAlgorithm]], given handler.[[BackingList]][index]
        //    and index.
        run_delete_an_indexed_value::<T>(vm, array, index)?;

        // 5. Remove the last item from handler.[[BackingList]].
        // 6. Return true.
        if !remove_last_item(vm, array, index)? {
            return Ok(false);
        }
        T::backing_list_changed(array);
        return Ok(true);
    }

    // 4. Return ? O.[[Delete]](P).
    array.array_delete(vm, property_key)
}

// https://webidl.spec.whatwg.org/#observable-array-exotic-object-set-the-length
fn set_the_length<T: ObservableArrayType>(vm: &Vm, array: Gc<HostArray>, new_length: Value) -> ThrowCompletionOr<bool> {
    // 1. Let uint32Len be ? ToUint32(newLen).
    let uint32_length = new_length.to_u32(vm)?;

    // 2. Let numberLen be ? ToNumber(newLen).
    let number_length = new_length.to_double(vm)?;

    // 3. If uint32Len ≠ numberLen, then throw a RangeError exception.
    if f64::from(uint32_length) != number_length {
        return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"array"]);
    }

    // 4. Let oldLen be handler.[[BackingList]]'s size.
    let old_length = length(vm, array);

    // 5. If uint32Len > oldLen, then return false.
    if uint32_length > old_length {
        return Ok(false);
    }

    if !can_store(vm, array, &vm.names.length) {
        return Ok(false);
    }

    // 6. Let indexToDelete be oldLen − 1.
    // 7. While indexToDelete ≥ uint32Len:
    let mut index_to_delete = old_length;
    while index_to_delete > uint32_length {
        index_to_delete -= 1;

        if !can_remove(vm, array, index_to_delete) {
            return Ok(false);
        }

        // 1. Perform the algorithm steps given by handler.[[DeleteAlgorithm]], given
        //    handler.[[BackingList]][indexToDelete] and indexToDelete.
        run_delete_an_indexed_value::<T>(vm, array, index_to_delete)?;

        // 2. Remove the last item from handler.[[BackingList]].
        if !remove_last_item(vm, array, index_to_delete)? {
            return Ok(false);
        }

        T::backing_list_changed(array);

        // 3. Set indexToDelete to indexToDelete − 1.
    }

    // 8. Return true.
    Ok(true)
}

// https://webidl.spec.whatwg.org/#observable-array-exotic-object-set-the-indexed-value
fn set_the_indexed_value<T: ObservableArrayType>(
    vm: &Vm,
    array: Gc<HostArray>,
    index: u32,
    value: Value,
) -> ThrowCompletionOr<bool> {
    // 1. Let oldLen be handler.[[BackingList]]'s size.
    let old_length = length(vm, array);

    // 2. Let index be ! ToUint32(P).
    // 3. If index > oldLen, return false.
    if index > old_length {
        return Ok(false);
    }

    let property_key = PropertyKey::from(index);
    if !can_store(vm, array, &property_key) {
        return Ok(false);
    }

    // NB: Appending also writes the length.
    if index == old_length && !can_store(vm, array, &vm.names.length) {
        return Ok(false);
    }

    // 4. Let idlValue be the result of converting V to the type given by handler.[[Type]].
    T::convert_to_idl_value(vm, array, value)?;

    // 5. If index < oldLen, then:
    if index < old_length {
        // 1. Perform the algorithm steps given by handler.[[DeleteAlgorithm]], given handler.[[BackingList]][index]
        //    and index.
        run_delete_an_indexed_value::<T>(vm, array, index)?;
    }

    // 6. Perform the algorithm steps given by handler.[[SetAlgorithm]], given idlValue and index.
    T::set_an_indexed_value(vm, array, value, index)?;

    // 7. If index = oldLen, then append idlValue to handler.[[BackingList]].
    // 8. Otherwise, set handler.[[BackingList]][index] to idlValue.
    // 9. Return true.
    // NB: [[Set]] would run a setter that script put on the prototype for a missing index, and leave the array
    //     without the element. The backing list takes the value directly, so define the element instead.
    let mut descriptor = PropertyDescriptor {
        value: Some(value),
        ..Default::default()
    };
    if array.internal_get_own_property(vm, &property_key).must().is_none() {
        descriptor.writable = Some(true);
        descriptor.enumerable = Some(true);
        descriptor.configurable = Some(true);
    }
    if !array.array_define_own_property(vm, &property_key, &mut descriptor, None)? {
        return Ok(false);
    }
    T::backing_list_changed(array);
    Ok(true)
}
