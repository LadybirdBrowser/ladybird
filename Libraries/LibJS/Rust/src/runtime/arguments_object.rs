/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use ak::Utf16FlyString;
use libgc_api::Trace;
use libsnapshot_rust::{Field, Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::gc::class::{GcCell, cast_ref, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::environment::Environment;
use crate::layout::member::{NullableMember, RecordedCell, ValueStorageSlot};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::declarative_environment::DeclarativeEnvironment;
use crate::runtime::object::{
    CacheableGetPropertyMetadata, CacheableSetPropertyMetadata, MayInterfereWithIndexedPropertyAccess,
    ORDINARY_OBJECT_METHODS, ObjectMethods, PropertyLookupPhase, SetResult, allocate_object,
};
use crate::runtime::property_descriptor::PropertyDescriptor;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::shared_function_instance_data::SharedFunctionInstanceData;
use crate::runtime::value::same_value;
use crate::snapshot::{RealmLoader, expect};

const ARGUMENTS_OBJECT_NAMED_PROPERTY_COUNT: usize = 3;

/// The arguments exotic object of a function with a simple parameter list in sloppy mode code, whose indexed
/// properties alias the bindings of the parameters they were passed for.
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "Arguments", after = ArgumentsObject::check_mapped_parameters)]
pub struct ArgumentsObject {
    base: Object,
    /// OPTIMIZATION: The named properties of arguments objects, "length", "callee" and @@iterator, are inline.
    #[gc(untraced = "the object traces its inline named storage")]
    #[snapshot(made_again = "a loaded object has its properties outside of the cell", init = [const { Cell::new(Value::UNDEFINED) }; ARGUMENTS_OBJECT_NAMED_PROPERTY_COUNT])]
    inline_named_storage: [Cell<Value>; ARGUMENTS_OBJECT_NAMED_PROPERTY_COUNT],
    #[snapshot("[[Environment]]")]
    environment: RecordedCell<Gc<Environment>>,
    #[snapshot("[[ParameterMap]]")]
    parameter_map: ParameterMap,
}

// NB: The parameter map is in GC memory, so the sweep frees dead arguments objects without reading them.
const _: () = assert!(!core::mem::needs_drop::<ArgumentsObject>());

/// The [[ParameterMap]] of an arguments object: the indices below `mapped_count` map to the parameters that the mapped
/// argument names of the function's shared data give them, which every arguments object of the function shares, except
/// the indices it no longer maps.
#[derive(Trace)]
struct ParameterMap {
    shared_data: NullableMember<SharedFunctionInstanceData>,
    mapped_count: Cell<u32>,
    /// A bit for each mapped index that no longer maps, 32 to an Int32 value, in value storage, or null while every
    /// index maps.
    unmapped: ValueStorageSlot,
}

const UNMAPPED_BITS_PER_VALUE: usize = 32;

impl ParameterMap {
    fn mapped_indices(&self) -> impl Iterator<Item = u32> {
        let names = self.shared_data.get().map_or(&[][..], |data| {
            // SAFETY: The map keeps the shared data, whose names never change.
            unsafe { &*data.as_ptr() }.mapped_argument_names()
        });
        let is_mapped = |&index: &u32| !names[index as usize].is_empty() && !self.is_unmapped(index as usize);
        (0..self.mapped_count.get()).filter(is_mapped)
    }

    fn is_unmapped(&self, index: usize) -> bool {
        assert!(
            index < self.mapped_count.get() as usize,
            "only mapped indices have an unmapped bit"
        );
        let unmapped = self.unmapped.get();
        if unmapped.is_null() {
            return false;
        }
        // SAFETY: The storage has a value for every UNMAPPED_BITS_PER_VALUE mapped indices, and the index is mapped.
        let word = unsafe { unmapped.add(index / UNMAPPED_BITS_PER_VALUE).read() }.as_i32() as u32;
        word & (1 << (index % UNMAPPED_BITS_PER_VALUE)) != 0
    }

    fn unmap(&self, vm: &Vm, index: usize) {
        assert!(
            index < self.mapped_count.get() as usize,
            "only mapped indices have an unmapped bit"
        );
        if self.unmapped.get().is_null() {
            let words = (self.mapped_count.get() as usize).div_ceil(UNMAPPED_BITS_PER_VALUE);
            let words = u32::try_from(words).expect("the mapped count fits in u32");
            self.unmapped.allocate(vm.heap(), words, Value::from_i32(0));
        }
        // SAFETY: As in is_unmapped().
        unsafe {
            let word = self.unmapped.get().add(index / UNMAPPED_BITS_PER_VALUE);
            let bits = word.read().as_i32() as u32 | (1 << (index % UNMAPPED_BITS_PER_VALUE));
            word.write(Value::from_i32(bits as i32));
        }
    }
}

/// The indices of the arguments that are still mapped, which the code of the function has the names for.
impl SnapshotField for ParameterMap {
    fn wire() -> Wire {
        Wire::Record(vec![
            Field::new("function", Wire::optional(Wire::Reference)),
            Field::new("mapped arguments", Vec::<u32>::wire()),
        ])
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.shared_data.write(writer);
        self.mapped_indices().collect::<Vec<_>>().write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let map = Self {
            shared_data: NullableMember::read(loader)?,
            mapped_count: Cell::new(0),
            unmapped: ValueStorageSlot::null(),
        };
        let indices = Vec::<u32>::read(loader)?;
        let (Some(shared_data), Some(&last)) = (map.shared_data.get(), indices.last()) else {
            expect(indices.is_empty(), "an arguments object has parameters of no function")?;
            return Ok(map);
        };
        let RealmLoader { vm, code, .. } = RealmLoader::of(loader);
        // NB: The code says which parameters there are.
        code.compile(shared_data)?;
        let is_parameter = |&index: &u32| {
            let name = shared_data.mapped_argument_names().get(index as usize);
            name.is_some_and(|name| !name.is_empty())
        };
        expect(
            indices.is_sorted() && indices.iter().all(is_parameter),
            "an arguments object has parameters that its function does not have",
        )?;
        map.mapped_count.set(last + 1);
        for index in (0..last).filter(|index| indices.binary_search(index).is_err()) {
            map.unmap(vm, index as usize);
        }
        Ok(map)
    }
}

pub static ARGUMENTS_OBJECT_METHODS: ObjectMethods = ObjectMethods {
    internal_get_own_property: Some(ArgumentsObject::internal_get_own_property),
    internal_define_own_property: Some(ArgumentsObject::internal_define_own_property),
    internal_get: Some(ArgumentsObject::internal_get),
    is_cacheable_for_absence_of: |_, _, property_key| !property_key.is_number(),
    internal_set: Some(ArgumentsObject::internal_set),
    internal_delete: Some(ArgumentsObject::internal_delete),
    ..ORDINARY_OBJECT_METHODS
};

define_cell!(ArgumentsObject, Object, extends: [Object], methods: ARGUMENTS_OBJECT_METHODS);

/// The arguments object an internal method of an arguments object was called on.
fn as_arguments_object(object: &Object) -> &ArgumentsObject {
    cast_ref(object)
}

// NB: The inline named storage of an object comes right after its Object.
const _: () = assert!(core::mem::offset_of!(ArgumentsObject, inline_named_storage) == size_of::<Object>());

impl ArgumentsObject {
    fn check_mapped_parameters(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        let environment = self.environment.get().downcast::<DeclarativeEnvironment>();
        let mut mapped = self.parameter_map.mapped_indices();
        let has_all = mapped.all(|index| {
            let name = self.mapped_name(&PropertyKey::from(index));
            environment.is_some_and(|environment| environment.has_binding_of_parameter(&name))
        });
        expect(
            has_all,
            "an arguments object has a parameter that its [[Environment]] does not have",
        )
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>, environment: Gc<Environment>, parameter_list_is_empty: bool) -> Gc<Self> {
        let base = Object::new_with_shape(
            Self::CLASS,
            realm.mapped_arguments_object_shape(),
            if parameter_list_is_empty {
                MayInterfereWithIndexedPropertyAccess::No
            } else {
                MayInterfereWithIndexedPropertyAccess::Yes
            },
        );
        base.inline_named_capacity
            .set(ARGUMENTS_OBJECT_NAMED_PROPERTY_COUNT as u8);
        allocate_object(vm, |_| ArgumentsObject {
            base,
            inline_named_storage: [const { Cell::new(Value::UNDEFINED) }; ARGUMENTS_OBJECT_NAMED_PROPERTY_COUNT],
            environment: RecordedCell::new(environment),
            parameter_map: ParameterMap {
                shared_data: NullableMember::null(),
                mapped_count: Cell::new(0),
                unmapped: ValueStorageSlot::null(),
            },
        })
    }

    /// Maps the indices below `mapped_count` to the parameters that the mapped argument names of `shared_data` give
    /// them, where they have one.
    pub fn set_parameter_map(&self, shared_data: Gc<SharedFunctionInstanceData>, mapped_count: usize) {
        assert!(mapped_count <= shared_data.mapped_argument_names().len());
        assert!(
            self.parameter_map.shared_data.is_null(),
            "the parameter map is set once"
        );
        self.parameter_map.shared_data.set(Some(shared_data));
        self.parameter_map
            .mapped_count
            .set(u32::try_from(mapped_count).expect("the mapped count fits in u32"));
    }

    fn parameter_map_has(&self, property_key: &PropertyKey) -> bool {
        if !property_key.is_number() {
            return false;
        }
        let parameter_map = &self.parameter_map;
        let index = property_key.as_number() as usize;
        let Some(shared_data) = parameter_map.shared_data.get() else {
            return false;
        };
        index < parameter_map.mapped_count.get() as usize
            && !shared_data.mapped_argument_names()[index].is_empty()
            && !parameter_map.is_unmapped(index)
    }

    /// The name of the parameter `property_key` is mapped to, copied out since using it calls into the environment.
    fn mapped_name(&self, property_key: &PropertyKey) -> Utf16FlyString {
        let shared_data = self
            .parameter_map
            .shared_data
            .get()
            .expect("a mapped index has a parameter map");
        shared_data.mapped_argument_names()[property_key.as_number() as usize].clone()
    }

    // 10.4.4.3 [[Get]] ( P, Receiver ), https://tc39.es/ecma262/#sec-arguments-exotic-objects-get-p-receiver
    fn internal_get(
        object: &Object,
        vm: &Vm,
        property_key: &PropertyKey,
        receiver: Value,
        cacheable_metadata: Option<&mut CacheableGetPropertyMetadata>,
        phase: PropertyLookupPhase,
    ) -> ThrowCompletionOr<Value> {
        let arguments_object = as_arguments_object(object);

        // 1. Let map be args.[[ParameterMap]].
        // 2. Let isMapped be ! HasOwnProperty(map, P).
        let is_mapped = arguments_object.parameter_map_has(property_key);

        // 3. If isMapped is false, then
        if !is_mapped {
            // a. Return ? OrdinaryGet(args, P, Receiver).
            return object.ordinary_get(vm, property_key, receiver, cacheable_metadata, phase);
        }

        // a. Assert: map contains a formal parameter mapping for P.
        // b. Return ! Get(map, P).
        Ok(arguments_object.get_from_parameter_map(vm, property_key))
    }

    // 10.4.4.4 [[Set]] ( P, V, Receiver ), https://tc39.es/ecma262/#sec-arguments-exotic-objects-set-p-v-receiver
    fn internal_set(
        object: &Object,
        vm: &Vm,
        property_key: &PropertyKey,
        value: Value,
        receiver: Value,
        _cacheable_metadata: Option<&mut CacheableSetPropertyMetadata>,
        _phase: PropertyLookupPhase,
    ) -> ThrowCompletionOr<SetResult> {
        let arguments_object = as_arguments_object(object);

        // 1. If SameValue(args, Receiver) is false, then
        let is_mapped = if !same_value(Value::from_object(object.as_gc()), receiver) {
            // a. Let isMapped be false.
            false
        } else {
            // a. Let map be args.[[ParameterMap]].
            // b. Let isMapped be ! HasOwnProperty(map, P).
            arguments_object.parameter_map_has(property_key)
        };

        // 3. If isMapped is true, then
        if is_mapped {
            // a. Assert: The following Set will succeed, since formal parameters mapped by arguments objects are always writable.
            // b. Perform ! Set(map, P, V, false).
            arguments_object.set_in_parameter_map(vm, property_key, value);
        }

        // 4. Return ? OrdinarySet(args, P, V, Receiver).
        object.ordinary_set(
            vm,
            property_key,
            value,
            receiver,
            None,
            PropertyLookupPhase::OwnProperty,
        )
    }

    // 10.4.4.5 [[Delete]] ( P ), https://tc39.es/ecma262/#sec-arguments-exotic-objects-delete-p
    fn internal_delete(object: &Object, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<bool> {
        let arguments_object = as_arguments_object(object);

        // 1. Let map be args.[[ParameterMap]].
        // 2. Let isMapped be ! HasOwnProperty(map, P).
        let is_mapped = arguments_object.parameter_map_has(property_key);

        // 3. Let result be ? OrdinaryDelete(args, P).
        let result = object.ordinary_delete(vm, property_key)?;

        // 4. If result is true and isMapped is true, then
        if result && is_mapped {
            // a. Perform ! map.[[Delete]](P).
            arguments_object.delete_from_parameter_map(property_key);
        }

        // 5. Return result.
        Ok(result)
    }

    // 10.4.4.1 [[GetOwnProperty]] ( P ), https://tc39.es/ecma262/#sec-arguments-exotic-objects-getownproperty-p
    #[allow(
        clippy::unnecessary_wraps,
        reason = "the internal method's type lets other objects throw"
    )]
    fn internal_get_own_property(
        object: &Object,
        vm: &Vm,
        property_key: &PropertyKey,
    ) -> ThrowCompletionOr<Option<PropertyDescriptor>> {
        let arguments_object = as_arguments_object(object);

        // 1. Let desc be OrdinaryGetOwnProperty(args, P).
        let descriptor = object.ordinary_get_own_property(vm, property_key).must();

        // 2. If desc is undefined, return desc.
        let Some(mut descriptor) = descriptor else {
            return Ok(None);
        };

        // 3. Let map be args.[[ParameterMap]].
        // 4. Let isMapped be ! HasOwnProperty(map, P).
        let is_mapped = arguments_object.parameter_map_has(property_key);

        // 5. If isMapped is true, then
        if is_mapped {
            // a. Set desc.[[Value]] to ! Get(map, P).
            descriptor.value = Some(arguments_object.get_from_parameter_map(vm, property_key));
        }

        // 6. Return desc.
        Ok(Some(descriptor))
    }

    // 10.4.4.2 [[DefineOwnProperty]] ( P, Desc ), https://tc39.es/ecma262/#sec-arguments-exotic-objects-defineownproperty-p-desc
    #[allow(
        clippy::unnecessary_wraps,
        reason = "the internal method's type lets other objects throw"
    )]
    fn internal_define_own_property(
        object: &Object,
        vm: &Vm,
        property_key: &PropertyKey,
        descriptor: &mut PropertyDescriptor,
        precomputed_get_own_property: Option<&Option<PropertyDescriptor>>,
    ) -> ThrowCompletionOr<bool> {
        let arguments_object = as_arguments_object(object);

        // 1. Let map be args.[[ParameterMap]].
        // 2. Let isMapped be ! HasOwnProperty(map, P).
        let is_mapped = arguments_object.parameter_map_has(property_key);

        // 3. Let newArgDesc be Desc.
        let mut new_arg_desc = *descriptor;

        // 4. If isMapped is true and IsDataDescriptor(Desc) is true, then
        if is_mapped && descriptor.is_data_descriptor() {
            // a. If Desc does not have a [[Value]] field and Desc has a [[Writable]] field, and Desc.[[Writable]] is false, then
            if descriptor.value.is_none() && descriptor.writable == Some(false) {
                // i. Set newArgDesc to a copy of Desc.
                new_arg_desc = *descriptor;
                // ii. Set newArgDesc.[[Value]] to ! Get(map, P).
                new_arg_desc.value = Some(arguments_object.get_from_parameter_map(vm, property_key));
            }
        }

        // 5. Let allowed be ! OrdinaryDefineOwnProperty(args, P, newArgDesc).
        let allowed = object
            .ordinary_define_own_property(vm, property_key, &mut new_arg_desc, precomputed_get_own_property)
            .must();

        // 6. If allowed is false, return false.
        if !allowed {
            return Ok(false);
        }

        // 7. If isMapped is true, then
        if is_mapped {
            // a. If IsAccessorDescriptor(Desc) is true, then
            if descriptor.is_accessor_descriptor() {
                // i. Perform ! map.[[Delete]](P).
                arguments_object.delete_from_parameter_map(property_key);
            } else {
                // i. If Desc has a [[Value]] field, then
                if let Some(value) = descriptor.value {
                    // 1. Assert: The following Set will succeed, since formal parameters mapped by arguments objects are always writable.

                    // 2. Perform ! Set(map, P, Desc.[[Value]], false).
                    arguments_object.set_in_parameter_map(vm, property_key, value);
                }
                // ii. If Desc has a [[Writable]] field and Desc.[[Writable]] is false, then
                if descriptor.writable == Some(false) {
                    // 1. Perform ! map.[[Delete]](P).
                    arguments_object.delete_from_parameter_map(property_key);
                }
            }
        }

        // 8. Return true.
        Ok(true)
    }

    fn delete_from_parameter_map(&self, property_key: &PropertyKey) {
        self.parameter_map
            .unmap(Vm::of_cell(self), property_key.as_number() as usize);
    }

    fn get_from_parameter_map(&self, vm: &Vm, property_key: &PropertyKey) -> Value {
        self.environment
            .get()
            .get_binding_value(vm, &self.mapped_name(property_key), false)
            .must()
    }

    fn set_in_parameter_map(&self, vm: &Vm, property_key: &PropertyKey, value: Value) {
        self.environment
            .get()
            .set_mutable_binding(vm, &self.mapped_name(property_key), value, false)
            .must();
    }
}
