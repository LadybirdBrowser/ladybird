/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::fmt;

use libgc_api::Trace;

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::function_object::FunctionObject;
use crate::layout::value::Value;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::indexed_properties::ValueAndAttributes;
use crate::runtime::object::{InlineObjectAllocator, Object};
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::shape::ShapeKey;
use crate::runtime::watchpoint_set::WatchpointSet;
use crate::utf16::Utf16Display;

// 6.2.5.4 FromPropertyDescriptor ( Desc ), https://tc39.es/ecma262/#sec-frompropertydescriptor
pub fn from_property_descriptor(vm: &Vm, property_descriptor: &Option<PropertyDescriptor>) -> Value {
    let Some(property_descriptor) = property_descriptor else {
        return Value::UNDEFINED;
    };
    let realm = vm
        .current_realm()
        .expect("there is a current realm to create the descriptor object in");
    from_property_descriptor_in_realm(vm, realm, property_descriptor)
}

/// FromPropertyDescriptor(Desc) where Desc isn't undefined, with the descriptor object created in the realm.
pub(crate) fn from_property_descriptor_in_realm(vm: &Vm, realm: Gc<Realm>, descriptor: &PropertyDescriptor) -> Value {
    let function_or_undefined =
        |function: Option<Gc<FunctionObject>>| function.map_or(Value::UNDEFINED, Value::from_object);
    // A complete descriptor always defines the same four properties in the same order.
    // Partial descriptors, such as a proxy trap can receive, must omit absent fields.
    if let (Some(enumerable), Some(configurable)) = (descriptor.enumerable, descriptor.configurable) {
        let fields = match (descriptor.value, descriptor.writable, descriptor.get, descriptor.set) {
            (Some(value), Some(writable), None, None) => Some((
                realm.intrinsics().data_property_descriptor_shape(vm),
                value,
                Value::from_bool(writable),
            )),
            (None, None, Some(get), Some(set)) => Some((
                realm.intrinsics().accessor_property_descriptor_shape(vm),
                function_or_undefined(get),
                function_or_undefined(set),
            )),
            _ => None,
        };
        if let Some((shape, first, second)) = fields {
            return DescriptorObjects(InlineObjectAllocator::new(vm, shape)).create_one(
                first,
                second,
                enumerable,
                configurable,
            );
        }
    }

    let object = Object::create(vm, realm, Some(realm.object_prototype()));
    // OPTIMIZATION: Defining a property that a new ordinary object lacks always succeeds and runs no code, so it needs
    //               none of the steps of CreateDataPropertyOrThrow that find that out.
    let create_data_property =
        |property_key, value| object.define_direct_property(vm, property_key, value, DEFAULT_ATTRIBUTES);
    if let Some(value) = descriptor.value {
        create_data_property(&NAMES.value, value);
    }
    if let Some(writable) = descriptor.writable {
        create_data_property(&NAMES.writable, Value::from_bool(writable));
    }
    if let Some(get) = descriptor.get {
        create_data_property(&NAMES.get, function_or_undefined(get));
    }
    if let Some(set) = descriptor.set {
        create_data_property(&NAMES.set, function_or_undefined(set));
    }
    if let Some(enumerable) = descriptor.enumerable {
        create_data_property(&NAMES.enumerable, Value::from_bool(enumerable));
    }
    if let Some(configurable) = descriptor.configurable {
        create_data_property(&NAMES.configurable, Value::from_bool(configurable));
    }
    Value::from_object(object)
}

/// FromPropertyDescriptor of a property in storage. None if the accessor
/// functions or descriptor shape still have to be made.
#[inline(always)]
pub(crate) fn from_stored_property(vm: &Vm, entry: ValueAndAttributes) -> Option<Value> {
    let intrinsics = vm.current_realm()?.intrinsics();
    let (shape, first, second) = if entry.value.is_accessor() {
        let (get, set) = stored_accessor_functions(entry.value)?;
        (intrinsics.accessor_property_descriptor_shape_if_made()?, get, set)
    } else {
        (
            intrinsics.data_property_descriptor_shape_if_made()?,
            entry.value,
            Value::from_bool(entry.attributes.is_writable()),
        )
    };
    Some(DescriptorObjects(InlineObjectAllocator::new(vm, shape)).create_one(
        first,
        second,
        entry.attributes.is_enumerable(),
        entry.attributes.is_configurable(),
    ))
}

#[inline]
fn stored_accessor_functions(value: Value) -> Option<(Value, Value)> {
    let accessor = value.as_accessor();
    if accessor.has_unmade_functions() {
        return None;
    }
    Some((
        accessor.getter_if_made().map_or(Value::UNDEFINED, Value::from_object),
        accessor.setter_if_made().map_or(Value::UNDEFINED, Value::from_object),
    ))
}

/// Allocate a batch of complete descriptors with the same four fields.
pub(super) struct DescriptorObjects<'vm>(InlineObjectAllocator<'vm, 4>);

impl<'vm> DescriptorObjects<'vm> {
    #[inline]
    pub(super) fn data(vm: &'vm Vm, realm: Gc<Realm>) -> Self {
        Self(InlineObjectAllocator::new(
            vm,
            realm.intrinsics().data_property_descriptor_shape(vm),
        ))
    }

    #[inline]
    pub(super) fn accessor(vm: &'vm Vm, realm: Gc<Realm>) -> Self {
        Self(InlineObjectAllocator::new(
            vm,
            realm.intrinsics().accessor_property_descriptor_shape(vm),
        ))
    }

    #[inline(always)]
    pub(super) fn create_data(&self, value: Value, attributes: PropertyAttributes) -> Value {
        debug_assert!(!value.is_accessor());
        Value::from_object(self.create(
            value,
            Value::from_bool(attributes.is_writable()),
            attributes.is_enumerable(),
            attributes.is_configurable(),
        ))
    }

    #[inline(always)]
    pub(super) fn create_accessor(&self, value: Value, attributes: PropertyAttributes) -> Option<Value> {
        let (get, set) = stored_accessor_functions(value)?;
        Some(Value::from_object(self.create(
            get,
            set,
            attributes.is_enumerable(),
            attributes.is_configurable(),
        )))
    }

    #[inline(always)]
    fn create_one(self, first: Value, second: Value, enumerable: bool, configurable: bool) -> Value {
        let object = self.create(first, second, enumerable, configurable);
        // Ending the deferral can collect. Keep the full cell pointer
        // live for the conservative scan before boxing it.
        drop(self);
        Value::from_object(core::hint::black_box(object))
    }

    #[inline(always)]
    fn create(&self, first: Value, second: Value, enumerable: bool, configurable: bool) -> Gc<Object> {
        self.0.create([
            first,
            second,
            Value::from_bool(enumerable),
            Value::from_bool(configurable),
        ])
    }
}

#[derive(Clone, Copy)]
enum Field {
    Enumerable,
    Configurable,
    Value,
    Writable,
    Get,
    Set,
}

impl Field {
    const ALL: [Self; 6] = [
        Self::Enumerable,
        Self::Configurable,
        Self::Value,
        Self::Writable,
        Self::Get,
        Self::Set,
    ];

    fn key(self) -> &'static PropertyKey {
        match self {
            Self::Enumerable => &NAMES.enumerable,
            Self::Configurable => &NAMES.configurable,
            Self::Value => &NAMES.value,
            Self::Writable => &NAMES.writable,
            Self::Get => &NAMES.get,
            Self::Set => &NAMES.set,
        }
    }
}

/// A descriptor literal can omit a field only if Object.prototype does
/// not supply it. Invalidate compiled code if that assumption changes.
#[cfg(feature = "jit")]
pub(crate) fn descriptor_prototype_watchpoint(prototype: &Object) -> Option<Gc<WatchpointSet>> {
    let shape = prototype.shape();
    let validity = shape.prototype_chain_validity()?;
    (validity.is_valid()
        && prototype.prototype().is_none()
        && prototype.has_ordinary_lookups_for(&NAMES.enumerable)
        && Field::ALL.iter().all(|field| shape.lookup(field.key()).is_none()))
    .then_some(validity)
}

#[derive(Clone, Copy)]
enum FieldSlot {
    Absent,
    Own(u8),
    Prototype(u8),
    SecondPrototype(u8),
}

#[derive(Clone, Copy)]
struct DescriptorFields {
    shape: ShapeKey,
    prototype_chain: Option<Gc<WatchpointSet>>,
    slots: FieldSlots,
}

#[derive(Clone, Copy)]
struct FieldSlots([FieldSlot; Field::ALL.len()]);

impl FieldSlots {
    #[inline(always)]
    fn descriptor(&self, object: &Object) -> Option<PropertyDescriptor> {
        property_descriptor_of_fields(|field| self.read(object, field).ok_or(()), |_, _| Err(())).ok()
    }

    /// A slot can hold a different value or even an accessor without a shape change.
    /// Return None where reading the field requires the ordinary lookup.
    #[inline(always)]
    fn read(&self, object: &Object, field: Field) -> Option<Option<Value>> {
        match self.0[field as usize] {
            FieldSlot::Absent => Some(None),
            FieldSlot::Own(offset) => object.own_data_property_at(u32::from(offset)).map(Some),
            slot => Self::read_inherited(object, slot).map(Some),
        }
    }

    #[inline(never)]
    fn read_inherited(object: &Object, slot: FieldSlot) -> Option<Value> {
        let prototype = object.prototype()?;
        match slot {
            FieldSlot::Prototype(offset) => prototype.own_data_property_at(u32::from(offset)),
            FieldSlot::SecondPrototype(offset) => prototype.prototype()?.own_data_property_at(u32::from(offset)),
            _ => unreachable!("an inherited field"),
        }
    }
}

/// Most descriptor objects have just a few different shapes. Remember the six
/// field locations for each. The VM clears all entries on collection.
#[derive(Default)]
pub(crate) struct DescriptorFieldCache {
    entries: [Cell<Option<DescriptorFields>>; 8],
}

impl DescriptorFieldCache {
    // FieldSlot can represent a property on either of the first two prototypes.
    const MAX_DEPTH: u8 = 2;

    pub(crate) fn clear(&self) {
        for entry in &self.entries {
            entry.set(None);
        }
    }

    /// ToPropertyDescriptor(Obj) when all fields are data properties in storage
    /// or missing. None if the steps might run code or throw.
    pub(crate) fn read_descriptor(&self, object: &Object) -> Option<PropertyDescriptor> {
        self.lookup(object, Self::MAX_DEPTH)?.descriptor(object)
    }

    /// ToPropertyDescriptor for a property we know will be new. For a
    /// data property missing fields have their final default values.
    pub(super) fn read_new_property(&self, vm: &Vm, object: &Object) -> Option<(Value, PropertyAttributes)> {
        let fields = self.lookup(object, Self::MAX_DEPTH)?;
        if matches!(fields.0[Field::Get as usize], FieldSlot::Absent)
            && matches!(fields.0[Field::Set as usize], FieldSlot::Absent)
        {
            let mut attributes = PropertyAttributes::default();
            attributes.set_enumerable(fields.read(object, Field::Enumerable)?.is_some_and(Value::to_boolean));
            attributes.set_configurable(fields.read(object, Field::Configurable)?.is_some_and(Value::to_boolean));
            let value = fields.read(object, Field::Value)?.unwrap_or(Value::UNDEFINED);
            attributes.set_writable(fields.read(object, Field::Writable)?.is_some_and(Value::to_boolean));
            return Some((value, attributes));
        }
        let descriptor = fields.descriptor(object)?;
        Some((
            crate::runtime::abstract_operations::value_of_new_property(vm, &descriptor),
            descriptor.attributes(),
        ))
    }

    #[inline(always)]
    fn lookup(&self, object: &Object, remaining: u8) -> Option<FieldSlots> {
        // NB: None of these keys are "length", "name" or "prototype". An
        //     ordinary lookup for one of them suffices for all six.
        if !object.has_ordinary_lookups_for(&NAMES.enumerable) {
            return None;
        }
        let shape = object.shape();
        let entry = &self.entries[(shape.as_ptr().addr() >> 5) & (self.entries.len() - 1)];
        // NB: ShapeKey includes the generation of a dictionary. The validity
        //     protects both inherited and absent fields.
        if let Some(fields) = entry.get()
            && fields.shape == ShapeKey::of(shape)
            && fields.prototype_chain.is_none_or(|validity| validity.is_valid())
        {
            return Some(fields.slots);
        }
        let fields = self.find_fields(object, remaining)?;
        entry.set(Some(fields));
        Some(fields.slots)
    }

    #[inline(never)]
    fn find_fields(&self, object: &Object, remaining: u8) -> Option<DescriptorFields> {
        // Different descriptor shapes often share the same prototype.
        let (mut slots, prototype_chain) = match object.prototype() {
            Some(prototype) => {
                let validity = prototype.shape().prototype_chain_validity()?;
                let mut slots = self.lookup(&prototype, remaining.checked_sub(1)?)?.0;
                for slot in &mut slots {
                    *slot = match *slot {
                        FieldSlot::Absent => FieldSlot::Absent,
                        FieldSlot::Own(offset) => FieldSlot::Prototype(offset),
                        FieldSlot::Prototype(offset) => FieldSlot::SecondPrototype(offset),
                        FieldSlot::SecondPrototype(_) => return None,
                    };
                }
                (slots, Some(validity))
            }
            None => ([FieldSlot::Absent; Field::ALL.len()], None),
        };
        let shape = object.shape();
        if shape.property_count() <= Field::ALL.len() as u32 {
            shape.for_each_property_in_insertion_order(|key, metadata| {
                if let Some(field) = Field::ALL.into_iter().find(|field| field.key() == key) {
                    slots[field as usize] = FieldSlot::Own(metadata.offset as u8);
                }
                core::ops::ControlFlow::Continue(())
            });
        } else {
            for field in Field::ALL {
                if let Some(metadata) = shape.lookup(field.key()) {
                    slots[field as usize] = FieldSlot::Own(u8::try_from(metadata.offset).ok()?);
                }
            }
        }
        Some(DescriptorFields {
            shape: ShapeKey::of(object.shape()),
            prototype_chain,
            slots: FieldSlots(slots),
        })
    }
}

// 6.2.5.5 ToPropertyDescriptor ( Obj ), https://tc39.es/ecma262/#sec-topropertydescriptor
pub fn to_property_descriptor(vm: &Vm, argument: Value) -> ThrowCompletionOr<PropertyDescriptor> {
    // 1. If Type(Obj) is not Object, throw a TypeError exception.
    if !argument.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&argument]);
    }

    let object = argument.as_object();
    let Some(fields) = vm
        .descriptor_field_cache()
        .lookup(&object, DescriptorFieldCache::MAX_DEPTH)
    else {
        return property_descriptor_of_fields(
            |field| object.get_if_present(vm, field.key()),
            |error_type, arguments| vm.throw_completion(ErrorKind::TypeError, error_type, arguments),
        );
    };
    // Reading data slots can neither call a getter nor throw. Use the
    // ordinary algorithm below if a field needs a lookup or a TypeError.
    if let Some(descriptor) = fields.descriptor(&object) {
        return Ok(descriptor);
    }
    let mut use_slots = true;
    property_descriptor_of_fields(
        |field| {
            if use_slots && let Some(value) = fields.read(&object, field) {
                return Ok(value);
            }
            // NB: A getter may change any of the later fields.
            use_slots = false;
            object.get_if_present(vm, field.key())
        },
        |error_type, arguments| vm.throw_completion(ErrorKind::TypeError, error_type, arguments),
    )
}

/// Steps 2 to 16 of ToPropertyDescriptor, which read the fields of Obj with `get_if_present` (HasProperty, then Get of
/// a property that is present), and fail with what `throw` makes of a TypeError.
#[inline(always)]
fn property_descriptor_of_fields<E>(
    mut get_if_present: impl FnMut(Field) -> Result<Option<Value>, E>,
    throw: impl Fn(ErrorType, &[&dyn Utf16Display]) -> Result<PropertyDescriptor, E>,
) -> Result<PropertyDescriptor, E> {
    // 2. Let desc be a new Property Descriptor that initially has no fields.
    let mut descriptor = PropertyDescriptor::default();

    // 3. Let hasEnumerable be ? HasProperty(Obj, "enumerable").
    // 4. If hasEnumerable is true, then
    if let Some(enumerable) = get_if_present(Field::Enumerable)? {
        // a. Let enumerable be ToBoolean(? Get(Obj, "enumerable")).
        let enumerable = enumerable.to_boolean();

        // b. Set desc.[[Enumerable]] to enumerable.
        descriptor.enumerable = Some(enumerable);
    }

    // 5. Let hasConfigurable be ? HasProperty(Obj, "configurable").
    // 6. If hasConfigurable is true, then
    if let Some(configurable) = get_if_present(Field::Configurable)? {
        // a. Let configurable be ToBoolean(? Get(Obj, "configurable")).
        let configurable = configurable.to_boolean();

        // b. Set desc.[[Configurable]] to configurable.
        descriptor.configurable = Some(configurable);
    }

    // 7. Let hasValue be ? HasProperty(Obj, "value").
    // 8. If hasValue is true, then
    // a. Let value be ? Get(Obj, "value").
    if let Some(value) = get_if_present(Field::Value)? {
        // b. Set desc.[[Value]] to value.
        descriptor.value = Some(value);
    }

    // 9. Let hasWritable be ? HasProperty(Obj, "writable").
    // 10. If hasWritable is true, then
    if let Some(writable) = get_if_present(Field::Writable)? {
        // a. Let writable be ToBoolean(? Get(Obj, "writable")).
        let writable = writable.to_boolean();

        // b. Set desc.[[Writable]] to writable.
        descriptor.writable = Some(writable);
    }

    // 11. Let hasGet be ? HasProperty(Obj, "get").
    // 12. If hasGet is true, then
    // a. Let getter be ? Get(Obj, "get").
    if let Some(getter) = get_if_present(Field::Get)? {
        // b. If IsCallable(getter) is false and getter is not undefined, throw a TypeError exception.
        if !getter.is_function() && !getter.is_undefined() {
            return throw(ErrorType::AccessorBadField, &[&"get"]);
        }

        // c. Set desc.[[Get]] to getter.
        descriptor.get = Some(getter.is_function().then(|| getter.as_function()));
    }

    // 13. Let hasSet be ? HasProperty(Obj, "set").
    // 14. If hasSet is true, then
    // a. Let setter be ? Get(Obj, "set").
    if let Some(setter) = get_if_present(Field::Set)? {
        // b. If IsCallable(setter) is false and setter is not undefined, throw a TypeError exception.
        if !setter.is_function() && !setter.is_undefined() {
            return throw(ErrorType::AccessorBadField, &[&"set"]);
        }

        // c. Set desc.[[Set]] to setter.
        descriptor.set = Some(setter.is_function().then(|| setter.as_function()));
    }

    // 15. If desc has a [[Get]] field or desc has a [[Set]] field, then
    if descriptor.get.is_some() || descriptor.set.is_some() {
        // a. If desc has a [[Value]] field or desc has a [[Writable]] field, throw a TypeError exception.
        if descriptor.value.is_some() || descriptor.writable.is_some() {
            return throw(ErrorType::AccessorValueOrWritable, &[]);
        }
    }

    // 16. Return desc.
    Ok(descriptor)
}

// 6.2.5 The Property Descriptor Specification Type, https://tc39.es/ecma262/#sec-property-descriptor-specification-type
#[derive(Clone, Copy, Default, Trace)]
pub struct PropertyDescriptor {
    pub value: Option<Value>,
    pub get: Option<Option<Gc<FunctionObject>>>,
    pub set: Option<Option<Gc<FunctionObject>>>,
    pub writable: Option<bool>,
    pub enumerable: Option<bool>,
    pub configurable: Option<bool>,
    pub property_offset: Option<u32>,
}

impl PropertyDescriptor {
    // 6.2.5.1 IsAccessorDescriptor ( Desc ), https://tc39.es/ecma262/#sec-isaccessordescriptor
    pub fn is_accessor_descriptor(&self) -> bool {
        // 1. If Desc is undefined, return false.

        // 2. If Desc has a [[Get]] field, return true.
        if self.get.is_some() {
            return true;
        }

        // 3. If Desc has a [[Set]] field, return true.
        if self.set.is_some() {
            return true;
        }

        // 4. Return false.
        false
    }

    // 6.2.5.2 IsDataDescriptor ( Desc ), https://tc39.es/ecma262/#sec-isdatadescriptor
    pub fn is_data_descriptor(&self) -> bool {
        // 1. If Desc is undefined, return false.

        // 2. If Desc has a [[Value]] field, return true.
        if self.value.is_some() {
            return true;
        }

        // 3. If Desc has a [[Writable]] field, return true.
        if self.writable.is_some() {
            return true;
        }

        // 4. Return false.
        false
    }

    // 6.2.5.3 IsGenericDescriptor ( Desc ), https://tc39.es/ecma262/#sec-isgenericdescriptor
    pub fn is_generic_descriptor(&self) -> bool {
        // 1. If Desc is undefined, return false.

        // 2. If IsAccessorDescriptor(Desc) is true, return false.
        if self.is_accessor_descriptor() {
            return false;
        }

        // 3. If IsDataDescriptor(Desc) is true, return false.
        if self.is_data_descriptor() {
            return false;
        }

        // 4. Return true.
        true
    }

    // 6.2.5.6 CompletePropertyDescriptor ( Desc ), https://tc39.es/ecma262/#sec-completepropertydescriptor
    pub fn complete(&mut self) {
        if self.is_generic_descriptor() || self.is_data_descriptor() {
            self.value.get_or_insert(Value::UNDEFINED);
            self.writable.get_or_insert(false);
        } else {
            self.get.get_or_insert(None);
            self.set.get_or_insert(None);
        }
        self.enumerable.get_or_insert(false);
        self.configurable.get_or_insert(false);
    }

    // Non-standard, just a convenient way to get from three Optional<bool> to PropertyAttributes.
    pub fn attributes(&self) -> PropertyAttributes {
        let mut attributes = 0;
        if self.writable.unwrap_or(false) {
            attributes |= Attribute::WRITABLE;
        }
        if self.enumerable.unwrap_or(false) {
            attributes |= Attribute::ENUMERABLE;
        }
        if self.configurable.unwrap_or(false) {
            attributes |= Attribute::CONFIGURABLE;
        }
        PropertyAttributes::new(attributes)
    }

    // Not a standard abstract operation, but "If every field in Desc is absent".
    pub fn is_empty(&self) -> bool {
        self.value.is_none()
            && self.get.is_none()
            && self.set.is_none()
            && self.writable.is_none()
            && self.enumerable.is_none()
            && self.configurable.is_none()
    }
}

impl fmt::Debug for PropertyDescriptor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let function_address =
            |function: Option<Gc<FunctionObject>>| function.map_or(core::ptr::null_mut(), |function| function.as_ptr());
        let mut parts = Vec::new();
        if let Some(value) = self.value {
            parts.push(format!("[[Value]]: {value:?}"));
        }
        if let Some(get) = self.get {
            parts.push(format!("[[Get]]: JS::Function* @ {:p}", function_address(get)));
        }
        if let Some(set) = self.set {
            parts.push(format!("[[Set]]: JS::Function* @ {:p}", function_address(set)));
        }
        if let Some(writable) = self.writable {
            parts.push(format!("[[Writable]]: {writable}"));
        }
        if let Some(enumerable) = self.enumerable {
            parts.push(format!("[[Enumerable]]: {enumerable}"));
        }
        if let Some(configurable) = self.configurable {
            parts.push(format!("[[Configurable]]: {configurable}"));
        }
        write!(formatter, "PropertyDescriptor {{ {} }}", parts.join(", "))
    }
}
