/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;
use wide::u64x8;

use crate::gc::class::{Class, GcCell, cast_ref, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::root::MarkedVec;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::array_flags;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::call_function_object;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::object::{
    CacheableSetPropertyMetadata, IndexedStorageKind, MayInterfereWithIndexedPropertyAccess, NewElements,
    ORDINARY_OBJECT_METHODS, Object, ObjectMethods, PropertyLookupPhase, SetResult, allocate_object,
};
use crate::runtime::property_attributes::DEFAULT_ATTRIBUTES;
use crate::runtime::property_descriptor::PropertyDescriptor;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::shape::Shape;
use crate::runtime::value::same_value_zero;

/// The Array exotic object. Its "length" is not a stored property: it is the size of the indexed storage, which the
/// interpreter reads through the object's magical length flag.
#[repr(C)]
#[derive(Trace)]
pub struct Array {
    base: Object,
}

const _: () = assert!(size_of::<Array>() == 32);

/// The named properties the arrays of create_with_premade_shape() hold in their cell, in its size classes.
const ARRAY_INLINE_NAMED_CAPACITIES: [u32; 1] = [3];
const ARRAY_CELL_SIZES: [u32; ARRAY_INLINE_NAMED_CAPACITIES.len()] = {
    let mut cell_sizes = [0; ARRAY_INLINE_NAMED_CAPACITIES.len()];
    let mut index = 0;
    while index < cell_sizes.len() {
        cell_sizes[index] =
            size_of::<Array>() as u32 + ARRAY_INLINE_NAMED_CAPACITIES[index] * size_of::<Value>() as u32;
        index += 1;
    }
    cell_sizes
};

pub static ARRAY_OBJECT_METHODS: ObjectMethods = ObjectMethods {
    internal_get_own_property: Some(Array::internal_get_own_property),
    is_cacheable_for_absence_of: |_, _, property_key| !property_key.is_number() && *property_key != NAMES.length,
    internal_set: Some(Array::internal_set),
    internal_define_own_property: Some(Array::internal_define_own_property),
    internal_delete: Some(Array::internal_delete),
    ..ORDINARY_OBJECT_METHODS
};

define_cell!(Array, Object, extends: [Object], methods: ARRAY_OBJECT_METHODS);

// NB: The sweep frees dead arrays by their allocated bits alone, without reading them, see Object.
const _: () = assert!(!core::mem::needs_drop::<Array>());

impl Object {
    pub fn is_array_exotic_object(&self) -> bool {
        // Only Array exotic objects have a magical length, as in the interpreter and JIT.
        self.has_magical_length_property()
    }

    pub(crate) fn has_writable_array_length(&self) -> bool {
        self.is_array_exotic_object() && self.class_bits.get() & array_flags::LENGTH_NOT_WRITABLE == 0
    }

    /// Defining an own element does not consult the prototype chain.
    pub(crate) fn can_create_array_elements(&self) -> bool {
        self.has_writable_array_length()
            && !self.is_array_proxy_target()
            && !self.may_interfere_with_indexed_property_access()
            && self.extensible()
            && self.indexed_storage_kind() != IndexedStorageKind::Dictionary
    }

    pub fn is_simple_packed_array(&self) -> bool {
        self.indexed_storage_kind().is_packed() && self.is_simple_dense_array()
    }

    pub(crate) fn is_array_proxy_target(&self) -> bool {
        debug_assert!(self.has_magical_length_property());
        self.class_bits.get() & array_flags::IS_PROXY_TARGET != 0
    }

    #[inline(never)]
    pub(crate) fn default_array_prototype_chain_intact(&self) -> bool {
        let realm = self.shape().realm();
        // OPTIMIZATION: The realm watches whether the rest of the chain has indexed properties.
        self.shape().prototype() == Some(realm.array_prototype())
            && realm_watchpoints::default_array_prototype_chain_has_no_indexed_properties(realm)
    }

    /// Recheck the length after coercing arguments, which can run JavaScript.
    pub(crate) fn is_simple_dense_array_of_length(&self, length: u64) -> bool {
        u64::from(self.indexed_array_like_size()) == length && self.is_simple_dense_array()
    }

    /// Only holey arrays can have more indices than allocated slots.
    pub(crate) fn has_unallocated_holes(&self) -> bool {
        self.indexed_storage_kind() == IndexedStorageKind::Holey
            && self.indexed_packed_element_count() < self.indexed_array_like_size()
    }

    /// Reading the storage must not skip inherited properties or invoke getters.
    #[inline]
    fn can_read_array_elements_directly(&self) -> bool {
        self.is_array_exotic_object()
            && !self.is_array_proxy_target()
            && !self.may_interfere_with_indexed_property_access()
            && match self.indexed_storage_kind() {
                IndexedStorageKind::None | IndexedStorageKind::Packed | IndexedStorageKind::Shared => true,
                IndexedStorageKind::Holey => self.default_array_prototype_chain_intact(),
                IndexedStorageKind::Dictionary => {
                    self.default_array_prototype_chain_intact()
                        && self.indexed_dictionary().all_have_default_attributes()
                }
                IndexedStorageKind::Sealed
                | IndexedStorageKind::Frozen
                | IndexedStorageKind::HoleySealed
                | IndexedStorageKind::HoleyFrozen => false,
            }
    }

    #[inline]
    pub(crate) fn is_simple_dense_array(&self) -> bool {
        self.indexed_storage_kind() != IndexedStorageKind::Dictionary && self.can_read_array_elements_directly()
    }
}

/// The array an Array internal method was called on.
fn as_array(object: &Object) -> &Array {
    cast_ref(object)
}

impl Array {
    /// An array with `prototype`, for `class`, which is Array or a class that extends it.
    pub fn new_with_class(vm: &Vm, class: &'static Class, realm: Gc<Realm>, prototype: Gc<Object>) -> Self {
        let premade_shape = realm.intrinsics().new_array_shape_if_created();
        let base = match premade_shape {
            Some(shape) if shape.prototype() == Some(prototype) => {
                Object::new_with_shape(class, shape, MayInterfereWithIndexedPropertyAccess::No)
            }
            Some(shape) => Object::new_with_shape(
                class,
                shape.create_prototype_transition(vm, Some(prototype)),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            None => Object::new_with_prototype(
                vm,
                class,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
        };
        Self::from_base(base)
    }

    fn from_base(base: Object) -> Self {
        base.set_has_magical_length_property();
        Self { base }
    }

    // 10.4.2.2 ArrayCreate ( length [ , proto ] ), https://tc39.es/ecma262/#sec-arraycreate
    // OPTIMIZATION: Many callers pass a length of zero and the default prototype.
    #[inline]
    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        length: u64,
        prototype: Option<Gc<Object>>,
    ) -> ThrowCompletionOr<Gc<Array>> {
        // 1. If length > 2^32 - 1, throw a RangeError exception.
        if length > u64::from(u32::MAX) {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"array"]);
        }

        // 2. If proto is not present, set proto to %Array.prototype%.
        // OPTIMIZATION: The initial array shape already has %Array.prototype% as its prototype.
        //               Only resolve the prototype separately during bootstrap or for a custom prototype.
        let shape = realm.intrinsics().new_array_shape_if_created();

        // 3. Let A be MakeBasicObject(« [[Prototype]], [[Extensible]] »).
        // 4. Set A.[[Prototype]] to proto.
        // 5. Set A.[[DefineOwnProperty]] as specified in 10.4.2.1.
        let array = if let (None, Some(shape)) = (prototype, shape) {
            allocate_object(vm, |_| {
                let base = Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No);
                Self::from_base(base)
            })
        } else {
            let prototype = prototype.unwrap_or_else(|| realm.intrinsics().array_prototype(vm));
            allocate_object(vm, |_| Self::new_with_class(vm, Self::CLASS, realm, prototype))
        };

        // 6. Perform ! OrdinaryDefineOwnProperty(A, "length", PropertyDescriptor { [[Value]]: 𝔽(length), [[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: false }).
        // OPTIMIZATION: The length of an array is the size of its indexed storage, and a new array's length is already
        //               writable, so this only sets that size.
        if length != 0 {
            array.set_indexed_array_like_size(length as usize);
        }

        // 7. Return A.
        Ok(array)
    }

    /// ArrayCreate(0) and a CreateDataProperty for each of the elements that `make_elements` returns, with collections
    /// deferred from before it runs until the array is in the heap.
    // OPTIMIZATION: The properties are consecutive default data properties, so the array is made with its storage.
    #[inline]
    pub(crate) fn create_with_elements(
        vm: &Vm,
        realm: Gc<Realm>,
        make_elements: impl FnOnce(&DeferGc<'_>) -> NewElements,
    ) -> Gc<Array> {
        let array = vm.heap().allocate(|defer_gc| {
            let array = match realm.intrinsics().new_array_shape_if_created() {
                Some(shape) => Self::from_base(Object::new_with_shape(
                    Self::CLASS,
                    shape,
                    MayInterfereWithIndexedPropertyAccess::No,
                )),
                None => Self::new_with_class(vm, Self::CLASS, realm, realm.intrinsics().array_prototype(vm)),
            };
            array.base.set_elements_before_allocation(make_elements(defer_gc));
            array
        });
        // NB: The new array shape has no named properties. Its inline storage suffices.
        debug_assert_eq!(array.base.shape().property_count(), 0);
        array
            .base
            .named_properties
            .set(array.base.inline_named_storage_pointer());
        array
    }

    /// ArrayCreate(0) for an array that gets the named properties of `shape`, a shape of %Array.prototype% objects,
    /// right away, all of them undefined.
    /// OPTIMIZATION: The array has room for the properties in its cell, so they need no storage of their own.
    pub fn create_with_premade_shape(vm: &Vm, realm: Gc<Realm>, shape: Gc<Shape>) -> Gc<Array> {
        let property_count = shape.property_count();
        let Some(size_class) = ARRAY_INLINE_NAMED_CAPACITIES
            .iter()
            .position(|&capacity| property_count <= capacity)
        else {
            let array = Self::create(vm, realm, 0, None).must();
            array.unsafe_set_shape(shape);
            return array;
        };
        let base = Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No);
        base.inline_named_capacity
            .set(ARRAY_INLINE_NAMED_CAPACITIES[size_class] as u8);
        let array = Self::from_base(base);
        let size_class_allocator = vm.heap().size_classes(&ARRAY_CELL_SIZES)[size_class];
        let cell = vm
            .heap()
            .allocate_with_size_class(size_class_allocator, array, Value::UNDEFINED);
        cell.base.named_properties.set(cell.base.inline_named_storage_pointer());
        cell
    }

    // 7.3.18 CreateArrayFromList ( elements ), https://tc39.es/ecma262/#sec-createarrayfromlist
    pub fn create_from(vm: &Vm, realm: Gc<Realm>, elements: &[Value]) -> Gc<Array> {
        // 1. Let array be ! ArrayCreate(0).
        // 2. Let n be 0.
        // 3. For each element e of elements, do
        // a. Perform ! CreateDataPropertyOrThrow(array, ! ToString(𝔽(n)), e).
        // b. Set n to n + 1.
        // 4. Return array.
        Self::create_with_elements(vm, realm, |defer_gc| {
            NewElements::from_values(vm, defer_gc, elements.iter().copied())
        })
    }

    /// CreateArrayFromList for the dense two-element arrays returned by the entries builtins.
    pub(crate) fn create_pair(vm: &Vm, realm: Gc<Realm>, key: Value, value: Value) -> Gc<Array> {
        Self::create_with_elements(vm, realm, |defer_gc| {
            NewElements::packed(vm, defer_gc, &[&[key, value]])
        })
    }

    /// CreateArrayFromList for a list that is kept alive while the array is allocated.
    pub fn create_from_list(vm: &Vm, realm: Gc<Realm>, elements: &MarkedVec<'_, Value>) -> Gc<Array> {
        Self::create_from(vm, realm, &elements.values())
    }

    /// Copy the `count` dense elements from index `start` of `source`, preserving holes.
    pub(crate) fn create_from_dense_range(
        vm: &Vm,
        realm: Gc<Realm>,
        source: &Object,
        start: u32,
        count: u32,
    ) -> Gc<Array> {
        if source.indexed_storage_kind() == IndexedStorageKind::Holey {
            let array = Self::create(vm, realm, 0, None).must();
            array.set_dense_slice(source, start, count);
            return array;
        }
        Self::create_with_elements(vm, realm, |defer_gc| {
            // SAFETY: Only the elements of the new array are written.
            unsafe {
                source.with_dense_elements(|elements| {
                    let range = start as usize..(start + count) as usize;
                    NewElements::packed(vm, defer_gc, &[&elements[range]])
                })
            }
        })
    }

    pub(super) fn make_length_read_only(&self) {
        self.class_bits
            .set(self.class_bits.get() | array_flags::LENGTH_NOT_WRITABLE);
    }

    pub fn set_is_proxy_target(&self, is_proxy_target: bool) {
        let flags = self.class_bits.get();
        self.class_bits.set(if is_proxy_target {
            flags | array_flags::IS_PROXY_TARGET
        } else {
            flags & !array_flags::IS_PROXY_TARGET
        });
    }

    // 10.4.2.4 ArraySetLength ( A, Desc ), https://tc39.es/ecma262/#sec-arraysetlength
    fn set_length(&self, vm: &Vm, property_descriptor: &PropertyDescriptor) -> ThrowCompletionOr<bool> {
        // 1. If Desc does not have a [[Value]] field, then
        // a. Return ! OrdinaryDefineOwnProperty(A, "length", Desc).
        // 2. Let newLenDesc be a copy of Desc.
        // NOTE: Handled by step 16

        let mut new_length = self.indexed_array_like_size() as usize;
        if let Some(value) = property_descriptor.value {
            // 3. Let newLen be ? ToUint32(Desc.[[Value]]).
            new_length = value.to_u32(vm)? as usize;
            // 4. Let numberLen be ? ToNumber(Desc.[[Value]]).
            let number_length = value.to_number(vm)?;
            // 5. If newLen is not the same value as numberLen, throw a RangeError exception.
            if new_length as f64 != number_length.as_f64() {
                return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"array"]);
            }
        }

        // 6. Set newLenDesc.[[Value]] to newLen.
        // 7. Let oldLenDesc be OrdinaryGetOwnProperty(A, "length").
        // 8. Assert: IsDataDescriptor(oldLenDesc) is true.
        // 9. Assert: oldLenDesc.[[Configurable]] is false.
        // 10. Let oldLen be oldLenDesc.[[Value]].
        // 11. If newLen ≥ oldLen, then
        // a. Return ! OrdinaryDefineOwnProperty(A, "length", newLenDesc).
        // 12. If oldLenDesc.[[Writable]] is false, return false.
        // NOTE: Handled by step 16

        // 13. If newLenDesc does not have a [[Writable]] field or newLenDesc.[[Writable]] true, let newWritable be true.
        // 14. Else,
        // a. NOTE: Setting the [[Writable]] attribute to false is deferred in case any elements cannot be deleted.
        // b. Let newWritable be false.
        let new_writable = property_descriptor.writable.unwrap_or(true);

        // c. Set newLenDesc.[[Writable]] to true.
        // 15. Let succeeded be ! OrdinaryDefineOwnProperty(A, "length", newLenDesc).
        // 16. If succeeded is false, return false.
        // NOTE: Because the length property does not actually exist calling OrdinaryDefineOwnProperty
        // will result in unintended behavior, so instead we only implement here the small subset of
        // checks performed inside of it that would have mattered to us:

        // 10.1.6.3 ValidateAndApplyPropertyDescriptor ( O, P, extensible, Desc, current ), https://tc39.es/ecma262/#sec-validateandapplypropertydescriptor
        // 5. If current.[[Configurable]] is false, then
        // a. If Desc has a [[Configurable]] field and Desc.[[Configurable]] is true, return false.
        if property_descriptor.configurable == Some(true) {
            return Ok(false);
        }
        // b. If Desc has an [[Enumerable]] field and SameValue(Desc.[[Enumerable]], current.[[Enumerable]]) is false, return false.
        if property_descriptor.enumerable == Some(true) {
            return Ok(false);
        }
        // c. If IsGenericDescriptor(Desc) is false and SameValue(IsAccessorDescriptor(Desc), IsAccessorDescriptor(current)) is false, return false.
        if !property_descriptor.is_generic_descriptor() && property_descriptor.is_accessor_descriptor() {
            return Ok(false);
        }
        // NOTE: Step d. doesn't apply here.
        // e. Else if current.[[Writable]] is false, then
        if !self.has_writable_array_length() {
            // i. If Desc has a [[Writable]] field and Desc.[[Writable]] is true, return false.
            if property_descriptor.writable == Some(true) {
                return Ok(false);
            }
            // ii. If Desc has a [[Value]] field and SameValue(Desc.[[Value]], current.[[Value]]) is false, return false.
            if new_length != self.indexed_array_like_size() as usize {
                return Ok(false);
            }
        }

        // 17. For each own property key P of A that is an array index, whose numeric value is greater than or equal to newLen, in descending numeric index order, do
        // a. Let deleteSucceeded be ! A.[[Delete]](P).
        // b. If deleteSucceeded is false, then
        // i. Set newLenDesc.[[Value]] to ! ToUint32(P) + 1𝔽.
        let success = self.set_indexed_array_like_size(new_length);

        // ii. If newWritable is false, set newLenDesc.[[Writable]] to false.
        // iii. Perform ! OrdinaryDefineOwnProperty(A, "length", newLenDesc).
        // NOTE: Handled by step 18

        // 18. If newWritable is false, then
        // a. Set succeeded to ! OrdinaryDefineOwnProperty(A, "length", PropertyDescriptor { [[Writable]]: false }).
        // b. Assert: succeeded is true.
        if !new_writable {
            self.make_length_read_only();
        }

        // NOTE: Continuation of step #17
        // iv. Return false.
        if !success {
            return Ok(false);
        }

        // 19. Return true.
        Ok(true)
    }

    pub fn realm(&self) -> Gc<Realm> {
        self.shape().realm()
    }

    // NON-STANDARD: Used to return the value of the ephemeral length property
    fn internal_get_own_property(
        object: &Object,
        vm: &Vm,
        property_key: &PropertyKey,
    ) -> ThrowCompletionOr<Option<PropertyDescriptor>> {
        let array = as_array(object);

        // OPTIMIZATION: Fast path for arrays with non-Dictionary indexed storage.
        if property_key.is_number() && array.indexed_storage_kind() != IndexedStorageKind::Dictionary {
            let Some(result) = array.indexed_get(property_key.as_number()) else {
                return Ok(None);
            };
            return Ok(Some(PropertyDescriptor {
                value: Some(result.value),
                writable: Some(result.attributes.is_writable()),
                enumerable: Some(true),
                configurable: Some(result.attributes.is_configurable()),
                ..Default::default()
            }));
        }

        if property_key.is_string() && property_key.as_string() == NAMES.length.as_string() {
            return Ok(Some(PropertyDescriptor {
                value: Some(Value::from_f64(f64::from(array.indexed_array_like_size()))),
                writable: Some(array.has_writable_array_length()),
                enumerable: Some(false),
                configurable: Some(false),
                ..Default::default()
            }));
        }

        array.ordinary_get_own_property(vm, property_key)
    }

    pub(crate) fn internal_set(
        object: &Object,
        vm: &Vm,
        property_key: &PropertyKey,
        value: Value,
        receiver: Value,
        cacheable_metadata: Option<&mut CacheableSetPropertyMetadata>,
        phase: PropertyLookupPhase,
    ) -> ThrowCompletionOr<SetResult> {
        // OPTIMIZATION: An array always has its own "length" data property. When it is also the receiver,
        //               we can check writability directly and skip both descriptor lookups.
        // https://tc39.es/ecma262/#sec-ordinarysetwithowndescriptor
        if *property_key == NAMES.length && receiver.is_object() && receiver.as_object() == object.as_gc() {
            if !object.has_writable_array_length() {
                return Ok(SetResult::RefusedForReadOnlyProperty);
            }

            // g. Let valueDesc be the PropertyDescriptor { [[Value]]: value }.
            let mut value_descriptor = PropertyDescriptor {
                value: Some(value),
                ..Default::default()
            };
            // h. Return ? receiver.[[DefineOwnProperty]](propertyKey, valueDesc).
            return object
                .internal_define_own_property(vm, property_key, &mut value_descriptor, None)
                .map(SetResult::from);
        }

        object.ordinary_set(vm, property_key, value, receiver, cacheable_metadata, phase)
    }

    // 10.4.2.1 [[DefineOwnProperty]] ( P, Desc ), https://tc39.es/ecma262/#sec-array-exotic-objects-defineownproperty-p-desc
    pub(crate) fn internal_define_own_property(
        object: &Object,
        vm: &Vm,
        property_key: &PropertyKey,
        property_descriptor: &mut PropertyDescriptor,
        precomputed_get_own_property: Option<&Option<PropertyDescriptor>>,
    ) -> ThrowCompletionOr<bool> {
        let array = as_array(object);

        // 1. If P is "length", then
        if property_key.is_string() && property_key.as_string() == NAMES.length.as_string() {
            // a. Return ? ArraySetLength(A, Desc).
            return array.set_length(vm, property_descriptor);
        }

        // 2. Else if P is an array index, then
        if property_key.is_number() {
            // a. Let oldLenDesc be OrdinaryGetOwnProperty(A, "length").
            // b. Assert: IsDataDescriptor(oldLenDesc) is true.
            // c. Assert: oldLenDesc.[[Configurable]] is false.
            // d. Let oldLen be oldLenDesc.[[Value]].
            // e. Assert: oldLen is a non-negative integral Number.
            // f. Let index be ! ToUint32(P).

            // g. If index ≥ oldLen and oldLenDesc.[[Writable]] is false, return false.
            if property_key.as_number() >= array.indexed_array_like_size() && !array.has_writable_array_length() {
                return Ok(false);
            }

            // h. Let succeeded be ! OrdinaryDefineOwnProperty(A, P, Desc).
            let mut succeeded = true;
            let attributes = property_descriptor.attributes();
            // OPTIMIZATION: Both existing and incoming indices have default attributes.
            if let Some(value) = property_descriptor.value
                && attributes == DEFAULT_ATTRIBUTES
                && array.indexed_storage_kind().has_default_attributes()
            {
                if !array.extensible() {
                    let existing_descriptor = array.internal_get_own_property(vm, property_key)?;
                    if existing_descriptor.is_none() {
                        return Ok(false);
                    }
                }

                array.indexed_put(property_key.as_number(), value, DEFAULT_ATTRIBUTES);
            } else {
                succeeded = array
                    .ordinary_define_own_property(vm, property_key, property_descriptor, precomputed_get_own_property)
                    .must();
            }

            // i. If succeeded is false, return false.
            if !succeeded {
                return Ok(false);
            }

            // j. If index ≥ oldLen, then
            // i. Set oldLenDesc.[[Value]] to index + 1𝔽.
            // ii. Set succeeded to ! OrdinaryDefineOwnProperty(A, "length", oldLenDesc).
            // iii. Assert: succeeded is true.

            // k. Return true.
            return Ok(true);
        }

        // 3. Return ? OrdinaryDefineOwnProperty(A, P, Desc).
        array.ordinary_define_own_property(vm, property_key, property_descriptor, precomputed_get_own_property)
    }

    // NON-STANDARD: Used to reject deletes to ephemeral (non-configurable) length property
    pub(crate) fn internal_delete(object: &Object, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<bool> {
        let array = as_array(object);
        if property_key.is_string() && property_key.as_string() == NAMES.length.as_string() {
            return Ok(false);
        }
        array.ordinary_delete(vm, property_key)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArraySearch {
    IndexOf,
    LastIndexOf,
    Includes,
}

impl ArraySearch {
    #[inline]
    pub(super) fn position<T>(self, values: &[T], predicate: impl FnMut(&T) -> bool) -> Option<usize> {
        match self {
            Self::LastIndexOf => values.iter().rposition(predicate),
            _ => values.iter().position(predicate),
        }
    }

    /// Search an array whose length is unchanged after converting fromIndex.
    /// Return None if the caller needs to perform ordinary property lookups.
    #[inline]
    pub(crate) fn try_search(self, array: &Object, length: u64, needle: Value, from: u64) -> Option<Value> {
        if u64::from(array.indexed_array_like_size()) != length || !array.can_read_array_elements_directly() {
            return None;
        }
        // NB: IsStrictlyEqual differs from SameValueZero only for NaN.
        if from == length || (self != Self::Includes && needle.is_nan()) {
            return Some(self.result(None));
        }
        if array.indexed_storage_kind() == IndexedStorageKind::Dictionary {
            return self.search_dictionary(array, needle, from as u32);
        }

        // SAFETY: Comparing values for equality cannot change the indexed storage.
        let result = unsafe {
            array.with_dense_elements(|elements| {
                if self == Self::Includes && needle.is_undefined() && elements.len() < length as usize {
                    return Value::TRUE;
                }
                let from = from as usize;
                let index = if self == Self::LastIndexOf {
                    self.find(&elements[..(from + 1).min(elements.len())], needle)
                } else {
                    self.find(&elements[from.min(elements.len())..], needle)
                        .map(|offset| from + offset)
                };
                self.result(index)
            })
        };
        Some(result)
    }

    pub(super) fn result(self, index: Option<usize>) -> Value {
        if self == Self::Includes {
            Value::from_bool(index.is_some())
        } else {
            index.map_or(Value::from_i32(-1), |index| Value::from_f64(index as f64))
        }
    }

    fn search_dictionary(self, array: &Object, needle: Value, from: u32) -> Option<Value> {
        let range = match self {
            Self::LastIndexOf => 0..from + 1,
            _ => from..array.indexed_array_like_size(),
        };
        let dictionary = array.indexed_dictionary();
        // NB: Scan the smaller set in table order if there are no getters. There must be a hole.
        if dictionary.size() >= range.len() {
            return None;
        }
        if self == Self::Includes && needle.is_undefined() {
            return Some(Value::TRUE);
        }
        let choose = if self == Self::LastIndexOf { u32::max } else { u32::min };
        let mut found = None;
        dictionary.for_each(|index, entry| {
            if range.contains(&index) && same_value_zero(needle, entry.value) {
                found = Some(choose(index, found.unwrap_or(index)));
            }
        });
        Some(self.result(found.map(|index| index as usize)))
    }

    fn find(self, elements: &[Value], value: Value) -> Option<usize> {
        if value.is_string() {
            let string = value.as_string();
            return self.position(elements, |element| {
                element.is_string() && *element.as_string() == *string
            });
        }
        if value.is_bigint() {
            let integer = value.as_bigint();
            return self.position(elements, |element| {
                element.is_bigint() && element.as_bigint().big_integer() == integer.big_integer()
            });
        }

        // NB: Only signed zero and, for includes, undefined need a second bit pattern.
        //     Numbers otherwise have a canonical representation, including NaN.
        let alternative = if value == Value::from_i32(0) {
            Value::from_f64(-0.0)
        } else if value.is_negative_zero() {
            Value::from_i32(0)
        } else if value.is_undefined() && self == Self::Includes {
            Value::EMPTY
        } else {
            value
        };
        let matches = |element: &Value| *element == value || *element == alternative;
        let bits = |chunk: &[Value; 8]| u64x8::from_array(chunk.map(Value::to_raw));
        let first = u64x8::splat(value.to_raw());
        if value == alternative {
            self.find_in_chunks(elements, matches, |chunk| bits(chunk).simd_eq(first).to_bitmask())
        } else {
            let second = u64x8::splat(alternative.to_raw());
            self.find_in_chunks(elements, matches, |chunk| {
                let bits = bits(chunk);
                (bits.simd_eq(first) | bits.simd_eq(second)).to_bitmask()
            })
        }
    }

    /// The low bit of each match mask corresponds to the first element in the chunk.
    /// lastIndexOf visits the tail first and takes the highest matching lane.
    #[inline]
    pub(super) fn find_in_chunks<T, const N: usize, M: Into<u64>>(
        self,
        elements: &[T],
        matches: impl Fn(&T) -> bool,
        match_mask: impl Fn(&[T; N]) -> M,
    ) -> Option<usize> {
        let (chunks, rest) = elements.as_chunks::<N>();
        let scalar = || self.position(rest, matches).map(|offset| chunks.len() * N + offset);
        let vectors = || {
            let mut mask = 0;
            let index = self.position(chunks, |chunk| {
                mask = match_mask(chunk).into();
                mask != 0
            })?;
            let lane = if self == Self::LastIndexOf {
                mask.ilog2()
            } else {
                mask.trailing_zeros()
            };
            Some(index * N + lane as usize)
        };
        match self {
            Self::LastIndexOf => scalar().or_else(vectors),
            _ => vectors().or_else(scalar),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holes {
    SkipHoles,
    ReadThroughHoles,
}

// 23.1.3.30.1 SortIndexedProperties ( obj, len, SortCompare, holes ), https://tc39.es/ecma262/#sec-sortindexedproperties
// NB: SortCompare is CompareArrayElements with `comparator`.
pub fn sort_indexed_properties<'vm>(
    vm: &'vm Vm,
    object: &Object,
    length: u64,
    comparator: Option<Gc<FunctionObject>>,
    holes: Holes,
) -> ThrowCompletionOr<MarkedVec<'vm, Value>> {
    // 1. Let items be a new empty List.
    let items = MarkedVec::new(vm);
    // OPTIMIZATION: Take a rooted snapshot before calling the comparator. Holes can only
    //               be skipped if they cannot expose an inherited element. For toSorted,
    //               every missing index contributes an undefined after the sorted values.
    if object.is_simple_dense_array_of_length(length)
        && (holes == Holes::SkipHoles || length <= u64::from(crate::runtime::value_storage::MAX_CAPACITY))
    {
        // SAFETY: Copying the allocated elements runs no code and collects no garbage.
        unsafe { object.with_dense_elements(|values| items.extend_from_slice(values)) };
        let sorted = sort_array_elements(vm, items, comparator)?;
        if holes == Holes::ReadThroughHoles {
            sorted.resize(length as usize, Value::UNDEFINED);
        }
        return Ok(sorted);
    }

    // 2. Let k be 0.
    // 3. Repeat, while k < len,
    for k in 0..length {
        // a. Let Pk be ! ToString(𝔽(k)).
        let property_key = PropertyKey::from_number(k);

        // b. If holes is skip-holes, then
        let k_value = if holes == Holes::SkipHoles {
            // i. Let kRead be ? HasProperty(obj, Pk).
            // d. If kRead is true, then
            //    i. Let kValue be ? Get(obj, Pk).
            object.get_if_present(vm, &property_key)?
        }
        // c. Else,
        else {
            // i. Assert: holes is read-through-holes.
            assert!(holes == Holes::ReadThroughHoles);

            // ii. Let kRead be true.
            // d. If kRead is true, then
            //    i. Let kValue be ? Get(obj, Pk).
            Some(object.get(vm, &property_key)?)
        };

        if let Some(k_value) = k_value {
            // ii. Append kValue to items.
            items.push(k_value);
        }

        // e. Set k to k + 1.
    }

    // 4. Sort items using an implementation-defined sequence of calls to SortCompare. If any such call returns an abrupt completion, stop before performing any further calls to SortCompare or steps in this algorithm and return that Completion Record.
    // 5. Return items.
    sort_array_elements(vm, items, comparator)
}

/// Sorts `items`, stable, in the order of CompareArrayElements ( x, y, comparator ),
/// https://tc39.es/ecma262/#sec-comparearrayelements
fn sort_array_elements<'vm>(
    vm: &'vm Vm,
    items: MarkedVec<'vm, Value>,
    comparator: Option<Gc<FunctionObject>>,
) -> ThrowCompletionOr<MarkedVec<'vm, Value>> {
    // 1. If x and y are both undefined, return +0𝔽.
    // 2. If x is undefined, return 1𝔽.
    // 3. If y is undefined, return -1𝔽.
    // NB: Undefined goes last and the comparator never sees it. Discard holes
    //     in the same pass that sets undefined values aside.
    let mut length = items.len();
    let defined_count = {
        let mut values = items.values_mut();
        let mut defined_count = 0;
        for index in 0..values.len() {
            if values[index].is_empty() {
                length -= 1;
            } else if !values[index].is_undefined() {
                values[defined_count] = values[index];
                defined_count += 1;
            }
        }
        defined_count
    };
    items.resize(defined_count, Value::UNDEFINED);

    // 4. If comparator is not undefined, then
    //    a. Let v be ? ToNumber(? Call(comparator, undefined, « x, y »)).
    //    b. If v is NaN, return +0𝔽.
    //    c. Return v.
    // 5-11. Compare the strings of x and y.
    let items = match comparator {
        Some(comparator) => sort_items_with_comparator(vm, items, comparator)?,
        None => {
            sort_items_by_string(vm, &items)?;
            items
        }
    };

    items.resize(length, Value::UNDEFINED);
    Ok(items)
}

/// Sorts `items`, stable, with a comparator, whose results below zero put x before y.
// NB: The sort is written in JavaScript, so that the comparator is an ordinary call from bytecode.
pub(crate) fn sort_items_with_comparator<'vm>(
    vm: &'vm Vm,
    items: MarkedVec<'vm, Value>,
    comparator: Gc<FunctionObject>,
) -> ThrowCompletionOr<MarkedVec<'vm, Value>> {
    if items.len() < 2 {
        return Ok(items);
    }
    let realm = vm.current_realm().expect("a builtin runs in a realm");
    let array = Array::create_from_list(vm, realm, &items);
    // NB: The array takes the place of the list while the comparator runs.
    drop(items);
    let sorted = call_function_object(
        vm,
        realm.intrinsics().sort_items_abstract_operation_function(vm).upcast(),
        Value::UNDEFINED,
        &[Value::from_object(array), Value::from_object(comparator)],
    )?;
    Ok(sorted.as_object().indexed_packed_elements(vm))
}

/// CopyPackedArray ( array ), for builtin files.
#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
pub(crate) fn copy_packed_array_abstract_operation(vm: &Vm) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("a builtin runs in a realm");
    let array = vm.argument(0).as_object();
    Ok(Value::from_object(Array::create_from_dense_range(
        vm,
        realm,
        &array,
        0,
        array.indexed_array_like_size(),
    )))
}

/// Sorts `items` in place, stable, by the code units of their strings.
fn sort_items_by_string(vm: &Vm, items: &MarkedVec<'_, Value>) -> ThrowCompletionOr<()> {
    if items.len() < 2 {
        return Ok(());
    }
    if items.values().iter().all(|value| value.is_string()) {
        items
            .values_mut()
            .sort_by(|x, y| x.as_string().compare_code_units(&y.as_string()));
        return Ok(());
    }
    // OPTIMIZATION: Convert each element once. Keep the sort key with
    //               the item to avoid a separate permutation and copy.
    let strings = MarkedVec::with_capacity(vm, items.len());
    for index in 0..items.len() {
        let item = items.get(index).expect("the index is in bounds");
        strings.push((item.to_primitive_string(vm)?, item));
    }
    let mut strings = strings.values_mut();
    strings.sort_by(|(x, _), (y, _)| x.compare_code_units(y));
    for (item, &(_, value)) in items.values_mut().iter_mut().zip(strings.iter()) {
        *item = value;
    }
    Ok(())
}

// The class tables point at code that uses the heap, so this links only against LibGC.
