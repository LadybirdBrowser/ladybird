/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Values, property keys, names and references: what the fields of cells are made of.

use ak::Utf16FlyString;
use libjs_abi::value as nan_box;
use libsnapshot_rust::field::AtRest;
use libsnapshot_rust::{Field, Loader, Refusal, SnapshotField, SnapshotInParts, Wire, Writer};

use super::embedder::read_cell_with_class;
use super::{RealmLoader, RealmWriter};
use crate::gc::class::{Extends, GcCell};
use crate::gc::embedder_cell::{EmbedderCell, EmbedderValue};
use crate::gc::foreign::ForeignCellSlot;
use crate::gc::gc_ref_cell::GcRefCell;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::member::{Member, NullableMember, RecordedCell, RecordedOnceCell};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::regexp_flags::RegExpFlags;
use crate::runtime::accessor::Accessor;
use crate::runtime::big_int::BigInt;
use crate::runtime::object::{IterationKind, PropertyKind};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::symbol::Symbol;
use crate::utf16::Utf16View;

/// The place of each choice in the type of a value, and of a property.
mod value_choice {
    pub const UNDEFINED: u64 = 0;
    pub const NULL: u64 = 1;
    pub const BOOLEAN: u64 = 2;
    /// A Number that is a small integer. Script can't tell it from a DOUBLE.
    pub const INTEGER: u64 = 3;
    pub const DOUBLE: u64 = 4;
    /// A String, a Symbol, a BigInt or an Object.
    pub const REFERENCE: u64 = 5;
    /// What a property has in place of a value if it has a [[Get]] and a [[Set]].
    pub const ACCESSOR: u64 = 6;
    /// What registers have in place of values.
    pub const NOTHING: u64 = 6;
    pub const CELL_OF_ENGINE: u64 = 7;
}

fn choices_of_value() -> Vec<Field> {
    vec![
        Field::new("undefined", Wire::NOTHING),
        Field::new("null", Wire::NOTHING),
        Field::new("Boolean", Wire::Boolean),
        Field::new("integer", Wire::Signed),
        Field::new("Number", Wire::Double),
        Field::new("cell", Wire::Reference),
    ]
}

impl SnapshotField for Value {
    fn wire() -> Wire {
        Wire::Choice(choices_of_value())
    }

    fn write(&self, writer: &mut Writer<'_>) {
        if self.is_undefined() {
            writer.write_unsigned(value_choice::UNDEFINED);
        } else if self.is_null() {
            writer.write_unsigned(value_choice::NULL);
        } else if self.is_boolean() {
            writer.write_unsigned(value_choice::BOOLEAN);
            writer.write_boolean(self.as_bool());
        } else if self.is_int32() {
            writer.write_unsigned(value_choice::INTEGER);
            writer.write_signed(i64::from(self.as_i32()));
        } else if self.is_double() {
            writer.write_unsigned(value_choice::DOUBLE);
            writer.write_double(self.as_f64());
        } else if self.is_object() || self.is_string() || self.is_symbol() || self.is_bigint() {
            writer.write_unsigned(value_choice::REFERENCE);
            write_reference(self.as_cell(), writer);
        } else {
            writer.refuse("a value that only the engine has");
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let choice = loader.read_unsigned()?;
        read_value_of_choice(choice, loader)
    }
}

fn read_value_of_choice(choice: u64, loader: &mut Loader<'_>) -> Result<Value, Refusal> {
    Ok(match choice {
        value_choice::UNDEFINED => Value::UNDEFINED,
        value_choice::NULL => Value::NULL,
        value_choice::BOOLEAN => Value::from_bool(loader.read_boolean()?),
        value_choice::INTEGER => Value::from_i32(i32::read(loader)?),
        value_choice::DOUBLE => Value::from_f64(loader.read_double()?),
        value_choice::REFERENCE => {
            let cell = read_cell_with_class(loader)?;
            if let Some(object) = cell.downcast::<Object>() {
                Value::from_object(object)
            } else if let Some(string) = cell.downcast::<PrimitiveString>() {
                Value::from_string(string)
            } else if let Some(symbol) = cell.downcast::<Symbol>().filter(|symbol| !symbol.is_private()) {
                Value::from_symbol(symbol)
            } else if let Some(bigint) = cell.downcast::<BigInt>() {
                Value::from_bigint(bigint)
            } else {
                return Err(Refusal::damaged("a value is something that only the engine has"));
            }
        }
        _ => return Err(Refusal::unknown_choice()),
    })
}

/// What an object keeps for one of its properties: a value, or an accessor.
pub struct PropertyValue(pub Value);

impl SnapshotField for PropertyValue {
    fn wire() -> Wire {
        let mut choices = choices_of_value();
        choices.push(Field::new(
            "accessor",
            Wire::Record(vec![
                Field::new("[[Get]]", Wire::optional(Wire::Reference)),
                Field::new("[[Set]]", Wire::optional(Wire::Reference)),
            ]),
        ));
        Wire::Choice(choices)
    }

    fn write(&self, writer: &mut Writer<'_>) {
        if !self.0.is_accessor() {
            return self.0.write(writer);
        }
        let (vm, accessor) = (RealmWriter::of(writer).vm, self.0.as_accessor());
        writer.write_unsigned(value_choice::ACCESSOR);
        accessor.getter(vm).write(writer);
        accessor.setter(vm).write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let choice = loader.read_unsigned()?;
        if choice != value_choice::ACCESSOR {
            return read_value_of_choice(choice, loader).map(Self);
        }
        let (getter, setter) = (SnapshotField::read(loader)?, SnapshotField::read(loader)?);
        let accessor = Accessor::create(RealmLoader::of(loader).vm, getter, setter, None);
        Ok(Self(Value::from_accessor(accessor)))
    }
}

/// What only the engine keeps in the place of a value, besides values: nothing, or a cell that is no value.
#[derive(Clone, Copy)]
pub struct EngineValue(pub Value);

impl EngineValue {
    pub fn cell_of_engine(self) -> Option<Gc<CellHeader>> {
        (self.0.tag() == nan_box::IS_CELL_BIT).then(|| self.0.as_cell())
    }
}

impl SnapshotField for EngineValue {
    fn wire() -> Wire {
        let mut choices = choices_of_value();
        choices.push(Field::new("nothing", Wire::NOTHING));
        choices.push(Field::new("cell of the engine", Wire::Reference));
        Wire::Choice(choices)
    }

    fn write(&self, writer: &mut Writer<'_>) {
        if self.0.is_empty() {
            writer.write_unsigned(value_choice::NOTHING);
        } else if let Some(cell) = self.cell_of_engine() {
            writer.write_unsigned(value_choice::CELL_OF_ENGINE);
            write_reference(cell, writer);
        } else {
            self.0.write(writer);
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(Self(match loader.read_unsigned()? {
            value_choice::NOTHING => Value::EMPTY,
            value_choice::CELL_OF_ENGINE => {
                let cell = read_cell_with_class(loader)?;
                Value::with_cell_tag(nan_box::IS_CELL_BIT, cell)
            }
            choice => read_value_of_choice(choice, loader)?,
        }))
    }
}

/// Writes the number of a string that names something.
pub fn write_name(name: &Utf16FlyString, writer: &mut Writer<'_>) {
    let number = RealmWriter::of(writer).number_of_name(name);
    writer.write_unsigned(u64::from(number));
}

pub fn read_name(loader: &mut Loader<'_>) -> Result<Utf16FlyString, Refusal> {
    let number = loader.read_index()?;
    RealmLoader::of(loader).name(number)
}

mod key_choice {
    pub const STRING: u64 = 0;
    pub const ARRAY_INDEX: u64 = 1;
    pub const SYMBOL: u64 = 2;
}

/// A property key, or a private name in its place.
impl SnapshotField for PropertyKey {
    fn wire() -> Wire {
        Wire::Choice(vec![
            Field::new("String", Wire::Unsigned),
            Field::new("array index", Wire::Unsigned),
            Field::new("Symbol", Wire::Reference),
        ])
    }

    fn write(&self, writer: &mut Writer<'_>) {
        if self.is_symbol() {
            writer.write_unsigned(key_choice::SYMBOL);
            self.as_symbol().write(writer);
        } else if self.is_number() {
            writer.write_unsigned(key_choice::ARRAY_INDEX);
            self.as_number().write(writer);
        } else {
            writer.write_unsigned(key_choice::STRING);
            write_name(self.as_string(), writer);
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(match loader.read_unsigned()? {
            key_choice::STRING => {
                let key = Self::from(read_name(loader)?);
                super::expect(!key.is_number(), "the name of a property is an array index")?;
                key
            }
            key_choice::ARRAY_INDEX => {
                let index = loader.read_index()?;
                super::expect(index != u32::MAX, "an array index is too large")?;
                Self::from(index)
            }
            key_choice::SYMBOL => Self::from(Gc::<Symbol>::read(loader)?),
            _ => return Err(Refusal::unknown_choice()),
        })
    }
}

/// What a path and a refusal call a property.
pub fn describe_key(key: &PropertyKey) -> String {
    if key.is_number() {
        return format!("[{}]", key.as_number());
    }
    if !key.is_symbol() {
        return Utf16View::of_fly_string(key.as_string()).to_utf8();
    }
    if key.is_private() {
        return "[private name]".into();
    }
    let description = key
        .as_symbol()
        .description()
        .map(|it| Utf16View::of_string(it).to_utf8());
    let description = description.unwrap_or_default();
    match description.strip_prefix("Symbol.") {
        Some(name) if key.as_symbol().well_known_symbol().is_some() => format!("[@@{name}]"),
        _ => format!("[{description}]"),
    }
}

pub fn write_reference(cell: Gc<CellHeader>, writer: &mut Writer<'_>) {
    // SAFETY: A Gc is a reference to a live cell of LibJS.
    unsafe { writer.write_reference(cell.as_non_null().cast()) };
}

impl<T: GcCell + Extends<CellHeader>> SnapshotField for Gc<T> {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        write_reference(self.upcast(), writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let cell = read_cell_with_class(loader)?.downcast::<T>();
        cell.ok_or_else(|| Refusal::damaged("a field has a cell of another type"))
    }
}

/// Fields that hold another type in a way of their own.
macro_rules! holders {
    ($([$($parameter:tt)*] $type:ty as $held:ty, |$field:ident| $get:expr, $new:expr;)*) => {
        $(
            impl<$($parameter)*> SnapshotField for $type {
                fn wire() -> Wire {
                    <$held>::wire()
                }

                fn write(&self, writer: &mut Writer<'_>) {
                    let $field = self;
                    SnapshotField::write(&$get, writer);
                }

                fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
                    <$held>::read(loader).map($new)
                }
            }
        )*
    };
}

holders! {
    [T: GcCell + Extends<CellHeader>] Member<T> as Gc<T>, |field| field.get(), Member::new;
    [T: GcCell + Extends<CellHeader>] NullableMember<T> as Option<Gc<T>>, |field| field.get(), NullableMember::new;
    [T: SnapshotField + Copy] RecordedCell<T> as T, |field| field.get(), RecordedCell::new;
}

impl<T: SnapshotField> SnapshotField for GcRefCell<T> {
    fn wire() -> Wire {
        T::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.borrow().write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        T::read(loader).map(Self::new)
    }
}

impl<T: AtRest + Copy> AtRest for RecordedCell<T> {
    fn is_at_rest(&self) -> bool {
        self.get().is_at_rest()
    }
}

/// For an object that only belongs to another one, and that no record refers to.
impl<T: SnapshotInParts + EmbedderValue> SnapshotInParts for Gc<EmbedderCell<T>> {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        T::refuse_what_files_lack(self, writer);
    }
}

impl<T: SnapshotInParts + Copy> SnapshotInParts for RecordedCell<T> {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        self.get().refuse_what_files_lack(writer);
    }
}

impl<T: SnapshotInParts> SnapshotInParts for RecordedOnceCell<T> {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        if let Some(value) = self.get() {
            value.refuse_what_files_lack(writer);
        }
    }
}

impl<T: SnapshotInParts> SnapshotInParts for GcRefCell<T> {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        self.borrow().refuse_what_files_lack(writer);
    }
}

impl<T: AtRest> AtRest for GcRefCell<T> {
    fn is_at_rest(&self) -> bool {
        self.borrow().is_at_rest()
    }
}

impl SnapshotField for IterationKind {
    fn wire() -> Wire {
        Wire::Choice(vec![
            Field::new("key", Wire::NOTHING),
            Field::new("value", Wire::NOTHING),
            Field::new("key+value", Wire::NOTHING),
        ])
    }

    fn write(&self, writer: &mut Writer<'_>) {
        writer.write_unsigned(self.0 as u64);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        match loader.read_unsigned()? {
            0 => Ok(Self(PropertyKind::Key)),
            1 => Ok(Self(PropertyKind::Value)),
            2 => Ok(Self(PropertyKind::KeyAndValue)),
            _ => Err(Refusal::unknown_choice()),
        }
    }
}

impl SnapshotField for RegExpFlags {
    fn wire() -> Wire {
        Wire::Unsigned
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.bits().write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(Self::from_bits(u8::read(loader)?))
    }
}

/// A slot of which nobody has said which cells can be in it.
impl SnapshotField for ForeignCellSlot {
    fn wire() -> Wire {
        Wire::NOTHING
    }

    fn write(&self, writer: &mut Writer<'_>) {
        if self.get().is_some() {
            writer.refuse("something that belongs to the host");
        }
    }

    fn read(_: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(Self::empty())
    }
}
