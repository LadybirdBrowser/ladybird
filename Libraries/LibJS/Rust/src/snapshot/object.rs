/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What every object has: [[Prototype]], [[Extensible]], and the own properties in the order in which they were created.

use core::ops::ControlFlow;
use core::ptr::NonNull;

use libsnapshot_rust::{AnyCell, Field, Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use super::fields::{PropertyValue, describe_key};
use super::{RealmLoader, RealmWriter, expect};
use crate::embedding::host::host_object::flags_of_new_host_object;
use crate::gc::class::{Class, Extends, GcCell, downcast_ref};
use crate::gc::class_id::ClassId;
use crate::gc::defer_gc::{DeferGc, Deferred};
use crate::layout::cell::Gc;
use crate::layout::function_object::{FunctionObject, ecmascript_function_flags};
use crate::layout::host_object::HostObject;
use crate::layout::object::{Object, array_flags, object_flag};
use crate::layout::shape::Shape;
use crate::layout::value::Value;
use crate::runtime::array::Array;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::Must;
use crate::runtime::ecmascript_function_object::EcmascriptFunctionObject;
use crate::runtime::indexed_properties::ValueAndAttributes;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, set_up_named_storage};
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::typed_array::TypedArrayBase;

/// What the header of an object says for fast paths that don't look at its class: flags and class bits.
type Marks = (u16, u8);

/// The marks that the constructors of a class give all of its objects. A loaded typed array has those of a new one without
/// this, see TypedArrayBase::without_buffer(), and so has a host object, which the embedder makes.
fn marks_of_class(class: &'static Class) -> Marks {
    use ecmascript_function_flags::{HAS_RARE_DATA, IS_ECMASCRIPT_FUNCTION};
    use object_flag::*;
    const IS_EXOTIC: u16 = MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS;
    match class.id {
        ClassId::Array => (HAS_MAGICAL_LENGTH_PROPERTY, 0),
        ClassId::StringObject | ClassId::ArgumentsObject => (IS_EXOTIC, 0),
        ClassId::ModuleNamespaceObject => (IS_EXOTIC | HAS_PROPERTIES_BEYOND_SHAPE, 0),
        ClassId::ProxyObject => (IS_EXOTIC | HAS_PROPERTIES_BEYOND_SHAPE | IS_FUNCTION, 0),
        ClassId::EcmascriptFunctionObject => (IS_FUNCTION | IS_ECMASCRIPT_FUNCTION_OBJECT, IS_ECMASCRIPT_FUNCTION),
        ClassId::EcmascriptFunctionObjectWithRareData => (
            IS_FUNCTION | IS_ECMASCRIPT_FUNCTION_OBJECT,
            IS_ECMASCRIPT_FUNCTION | HAS_RARE_DATA,
        ),
        _ if class.is_subclass_of(FunctionObject::CLASS) => (IS_FUNCTION, 0),
        _ => (0, 0),
    }
}

/// The marks that are not the same for all objects of a class. They come from the file or from other objects.
fn marks_of_state(class: &'static Class) -> Marks {
    let (flags, class_bits) = match class.id {
        ClassId::Array => (0, array_flags::LENGTH_NOT_WRITABLE | array_flags::IS_PROXY_TARGET),
        // NB: New ones of functions without parameters don't have the flag, which only keeps fast paths away.
        ClassId::ArgumentsObject => (object_flag::MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS, 0),
        ClassId::ProxyObject => (object_flag::IS_FUNCTION, 0),
        // NB: The embedder takes it away once it keeps the object for its properties. With it, adding one takes longer.
        ClassId::HostObject => (object_flag::REQUIRES_SLOW_ADD_OWN_PROPERTY, 0),
        ClassId::EcmascriptFunctionObject | ClassId::EcmascriptFunctionObjectWithRareData => {
            (0, EcmascriptFunctionObject::flags_in_file())
        }
        _ => (0, 0),
    };
    (flags | object_flag::IS_EXTENSIBLE, class_bits)
}

/// Whether the object would still have its marks after loading. If not, a constructor makes some that are not known here.
fn has_marks_that_loading_gives(object: &Object) -> bool {
    let Object {
        shape,
        indexed_array_like_size: _,
        identity_hash_state: _,
        state: _,
        kind: _,
        indexed_storage_kind: _,
        flags,
        inline_named_capacity: _,
        class_bits,
        named_properties: _,
        indexed_elements: _,
        inline_named_storage: _,
    } = object;
    let class = object.class();
    let (loaded_flags, loaded_class_bits) = if let Some(typed_array) = downcast_ref::<_, TypedArrayBase>(object) {
        let Object { flags, class_bits, .. } =
            TypedArrayBase::without_buffer(class, shape.get(), typed_array.kind()).base;
        (flags.get(), class_bits.get())
    } else if let Some(host_object) = downcast_ref::<_, HostObject>(object) {
        (flags_of_new_host_object(host_object.host_class), 0)
    } else {
        marks_of_class(class)
    };
    let (flags_of_state, class_bits_of_state) = marks_of_state(class);
    (flags.get() ^ loaded_flags) & !flags_of_state == 0
        && (class_bits.get() ^ loaded_class_bits) & !class_bits_of_state == 0
}

/// An object without properties for a cell of the kind of T, whose other fields have no values yet.
pub fn make_object<T: GcCell + Extends<Object>>(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
    let root_shape = RealmLoader::of(loader).root_shape(T::CLASS, false);
    make_object_with_root_shape::<T>(loader, root_shape)
}

/// make_object() for a class whose new objects start from a shape in Intrinsics that no other class has.
pub fn make_object_with_root_shape<T: GcCell + Extends<Object>>(
    loader: &mut Loader<'_>,
    root_shape: Gc<Shape>,
) -> Result<AnyCell, Refusal> {
    let object = Object::new_with_shape(T::CLASS, root_shape, MayInterfereWithIndexedPropertyAccess::No);
    let (flags, class_bits) = marks_of_class(T::CLASS);
    object.flags.set(object.flags.get() | flags);
    object.class_bits.set(class_bits);
    make_object_from::<T, Object>(loader, object)
}

/// An object whose cell starts with `base`, and whose other fields have no values yet.
pub fn make_object_from<T: GcCell + Extends<Base> + Extends<Object>, Base: GcCell + Extends<Object>>(
    loader: &mut Loader<'_>,
    base: Base,
) -> Result<AnyCell, Refusal> {
    let context = RealmLoader::of(loader);
    // SAFETY: Each T starts with its Base.
    let cell = unsafe {
        let write_base = |storage: *mut T| storage.cast::<Base>().write(base);
        context.allocate_cell::<T>(write_base)
    };
    Ok(set_up_named_storage(cell).as_non_null().cast())
}

/// The name of a field with the attributes of a property, which are in a file as the engine has them.
const ATTRIBUTES: &str = "attributes (1 [[Writable]], 2 [[Enumerable]], 4 [[Configurable]])";
const ALL_ATTRIBUTES: u64 = 7;
const _: () = assert!(Attribute::WRITABLE == 1 && Attribute::ENUMERABLE == 2 && Attribute::CONFIGURABLE == 4);

impl SnapshotField for PropertyAttributes {
    fn wire() -> Wire {
        Wire::Unsigned
    }

    fn write(&self, writer: &mut Writer<'_>) {
        writer.write_unsigned(u64::from(self.bits()));
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let attributes = loader.read_unsigned()?;
        expect(attributes <= ALL_ATTRIBUTES, "a property has unknown attributes")?;
        Ok(Self::new(attributes as u8))
    }
}

pub fn wire_of_property() -> Wire {
    Wire::Record(vec![
        Field::new("key", PropertyKey::wire()),
        Field::new(ATTRIBUTES, PropertyAttributes::wire()),
        Field::new("value", PropertyValue::wire()),
    ])
}

/// Writes an own property of an object as wire_of_property() says. It has to be there.
pub fn write_property(object: &Object, key: &PropertyKey, writer: &mut Writer<'_>) {
    let vm = RealmWriter::of(writer).vm;
    let property = object.storage_get(vm, key).expect("the object has the property");
    let value = match property.property_offset {
        Some(offset) if property.value.is_accessor() => Value::from_accessor(object.own_accessor(vm, offset)),
        _ => property.value,
    };
    writer.enter_entry(|| describe_key(key));
    key.write(writer);
    property.attributes.write(writer);
    PropertyValue(value).write(writer);
}

pub fn read_property(loader: &mut Loader<'_>) -> Result<(PropertyKey, ValueAndAttributes), Refusal> {
    let (key, attributes) = (PropertyKey::read(loader)?, PropertyAttributes::read(loader)?);
    let PropertyValue(value) = PropertyValue::read(loader)?;
    Ok((key, ValueAndAttributes::new(value, attributes)))
}

/// The keys of the own properties that are no array indices, in the order in which they were created.
pub fn named_keys<'a>(defer_gc: &'a DeferGc<'_>, object: &Object) -> Deferred<'a, Vec<PropertyKey>> {
    let mut keys = defer_gc.cover(Vec::with_capacity(object.shape().property_count() as usize));
    object.shape().for_each_property_in_insertion_order(|key, _| {
        keys.push(key.clone());
        ControlFlow::Continue(())
    });
    keys
}

mod elements_choice {
    /// All indices from 0 on, with the attributes that an assignment gives a property.
    pub const VALUES: u64 = 0;
    pub const ANY: u64 = 1;
}

fn wire_of_elements() -> Wire {
    Wire::Choice(vec![
        Field::new("values", Wire::list(PropertyValue::wire())),
        Field::new(
            "elements",
            Wire::list(Wire::Record(vec![
                Field::new("index", Wire::Unsigned),
                Field::new(ATTRIBUTES, PropertyAttributes::wire()),
                Field::new("value", PropertyValue::wire()),
            ])),
        ),
    ])
}

/// The properties whose keys are array indices.
fn write_elements(object: &Object, writer: &mut Writer<'_>) {
    let indices = object.indexed_indices();
    let element = |index| object.indexed_get(index).expect("the object has the index");
    let only_have_values = indices.last().is_none_or(|&last| last as usize + 1 == indices.len())
        && indices
            .iter()
            .all(|&index| element(index).attributes == DEFAULT_ATTRIBUTES);
    writer.write_unsigned(match only_have_values {
        true => elements_choice::VALUES,
        false => elements_choice::ANY,
    });
    writer.write_unsigned(indices.len() as u64);
    for index in indices {
        let element = element(index);
        writer.enter_entry(|| format!("[{index}]"));
        if !only_have_values {
            index.write(writer);
            element.attributes.write(writer);
        }
        PropertyValue(element.value).write(writer);
    }
}

fn read_elements(object: Gc<Object>, loader: &mut Loader<'_>) -> Result<(), Refusal> {
    let context = RealmLoader::of(loader);
    let only_have_values = match loader.read_unsigned()? {
        elements_choice::VALUES => true,
        elements_choice::ANY => false,
        _ => return Err(Refusal::unknown_choice()),
    };
    let count = loader.read_count()?;
    // NB: A function uses the space for elements for slots of its own.
    if only_have_values && !object.is_ecmascript_function_object() {
        let mut values = context.defer_gc.cover(Vec::with_capacity(count));
        for _ in 0..count {
            values.push(PropertyValue::read(loader)?.0);
        }
        object.set_indexed_property_elements_from(values.iter().copied());
        return Ok(());
    }
    let mut lowest_possible_index = 0;
    for _ in 0..count {
        let (mut index, mut attributes) = (lowest_possible_index, DEFAULT_ATTRIBUTES);
        if !only_have_values {
            (index, attributes) = (loader.read_index()?, PropertyAttributes::read(loader)?);
            let is_in_order = (lowest_possible_index..u32::MAX).contains(&index);
            expect(is_in_order, "the elements of an object are out of order")?;
        }
        lowest_possible_index = index + 1;
        let PropertyValue(value) = PropertyValue::read(loader)?;
        let element = ValueAndAttributes::new(value, attributes);
        object.storage_set(context.vm, &PropertyKey::from(index), element);
    }
    Ok(())
}

// SAFETY: A cell whose type extends Object is made with a whole object at its start, see make_object().
unsafe impl Snapshot for Object {
    const KIND: &'static str = "Object";

    fn fields(fields: &mut Vec<Field>) {
        fields.push(Field::new("[[Prototype]]", Wire::optional(Wire::Reference)));
        fields.push(Field::new("[[Extensible]]", Wire::Boolean));
        fields.push(Field::new("has a [[ParameterMap]]", Wire::Boolean));
        fields.push(Field::new("has a dictionary shape", Wire::Boolean));
        fields.push(Field::new("properties", Wire::list(wire_of_property())));
        fields.push(Field::new("elements", wire_of_elements()));
    }

    fn write_state(&self, writer: &mut Writer<'_>) {
        write_object(self, 0, writer);
    }

    unsafe fn read_state(this: *mut Self, loader: &mut Loader<'_>) -> Result<(), Refusal> {
        // SAFETY: The caller passes a cell that starts with an object.
        let object = unsafe { Gc::from_non_null(NonNull::new_unchecked(this)) };
        let context = RealmLoader::of(loader);
        let vm = context.vm;
        let prototype = Option::<Gc<Self>>::read(loader)?;
        let (is_extensible, has_parameter_map) = (loader.read_boolean()?, loader.read_boolean()?);
        let has_dictionary = loader.read_boolean()?;
        if has_parameter_map {
            object.unsafe_set_shape(context.root_shape(object.class(), true));
        } else if prototype == Some(context.realm.object_prototype())
            && object.shape() == context.realm.empty_object_shape()
        {
            // NB: As for a new object. Module namespaces have shapes that come from the empty one with this prototype.
            object.unsafe_set_shape(context.realm.new_object_shape());
        }
        if has_dictionary {
            context.give_dictionary(object);
        }
        context.set_prototype_in_the_end(object, prototype);
        for _ in 0..loader.read_count()? {
            let (key, property) = read_property(loader)?;
            expect(!key.is_number(), "an element is among the other properties")?;
            expect(!object.storage_has(&key), "an object has a property twice")?;
            // NB: The number of properties doesn't tell which objects have dictionaries. Functions that make their lazy
            //     properties can have more than others without one, and objects that lose properties keep theirs.
            object.add_property_to_shape_of_any_size(vm, &key, property);
        }
        read_elements(object, loader)?;
        if !is_extensible {
            object.set_non_extensible(vm);
        }
        Ok(())
    }

    fn after_load(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        Ok(())
    }
}

/// Object::write_state() for an object that is made with some properties, which are its first ones for as long as it
/// lives. The loader has to get an object with the same.
pub fn write_object(object: &Object, number_of_properties_it_is_made_with: usize, writer: &mut Writer<'_>) {
    let context = RealmWriter::of(writer);
    if object.shape().realm() != context.realm {
        writer.refuse("an object of another realm");
    }
    if !has_marks_that_loading_gives(object) {
        writer.refuse(format!(
            "loading does not make the flags of this {}",
            object.class().name
        ));
    }
    writer.enter_field("[[Prototype]]");
    object.prototype().write(writer);
    writer.write_boolean(object.extensible());
    writer.write_boolean(object.has_parameter_map());
    writer.write_boolean(object.shape().is_dictionary());
    writer.enter_field("properties");
    let keys = named_keys(context.defer_gc, object);
    let keys = &keys[number_of_properties_it_is_made_with..];
    writer.write_unsigned(keys.len() as u64);
    for key in keys {
        write_property(object, key, writer);
    }
    writer.enter_field("elements");
    write_elements(object, writer);
}

/// The "length" of an array is not in the list of its properties. It comes last, as adding an element can make it larger.
// SAFETY: An array is an object and nothing else.
unsafe impl Snapshot for Array {
    const KIND: &'static str = "Array";

    fn fields(fields: &mut Vec<Field>) {
        Object::fields(fields);
        fields.push(Field::new("length", wire_of_length()));
    }

    fn write_state(&self, writer: &mut Writer<'_>) {
        Object::write_state(self, writer);
        write_length(self, writer);
    }

    unsafe fn read_state(this: *mut Self, loader: &mut Loader<'_>) -> Result<(), Refusal> {
        // SAFETY: As above.
        unsafe { Object::read_state(this.cast(), loader) }?;
        // SAFETY: The array is whole, as its object is.
        let array = unsafe { &*this };
        expect(!array.storage_has(&NAMES.length), "an array has a second length")?;
        read_length(array, loader)
    }

    fn after_load(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        Ok(())
    }
}

pub fn wire_of_length() -> Wire {
    Wire::Record(vec![
        Field::new("value", Wire::Unsigned),
        Field::new("[[Writable]]", Wire::Boolean),
    ])
}

pub fn write_length(array: &Array, writer: &mut Writer<'_>) {
    array.indexed_array_like_size().write(writer);
    writer.write_boolean(array.has_writable_array_length());
}

pub fn read_length(array: &Array, loader: &mut Loader<'_>) -> Result<(), Refusal> {
    let length = loader.read_index()?;
    let has_room = length >= array.indexed_array_like_size();
    expect(has_room, "an array is shorter than its elements")?;
    array.set_indexed_array_like_size(length as usize);
    if !loader.read_boolean()? {
        array.make_length_read_only();
    }
    Ok(())
}

pub fn make_array(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
    let RealmLoader { vm, realm, .. } = RealmLoader::of(loader);
    let array = Array::create(vm, *realm, 0, None).must();
    Ok(array.as_non_null().cast())
}
