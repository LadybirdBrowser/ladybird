/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How the types that cells have as their fields are written and read.

use core::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String};

use crate::wire::{Field, Wire};
use crate::{Loader, Refusal, Writer};

/// A value in the record of a cell.
#[diagnostic::on_unimplemented(
    message = "nothing says how a saved page has a `{Self}`",
    label = "this field holds one",
    note = "derive Snapshot for the type, or say #[snapshot(made_again = \"why\")] if a loaded page can work it out"
)]
pub trait SnapshotField: Sized {
    /// What write() writes and read() reads. The compiler doesn't notice if they differ, but a test with
    /// check_descriptions() does. NB: This would never return for a type that has itself somewhere within it.
    fn wire() -> Wire;
    fn write(&self, writer: &mut Writer<'_>);
    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal>;
}

/// What files have in place of a `T`. A field asks for it with `with = TYPE`.
///
/// NB: Nothing else asks what becomes of the fields of a `T`, so of() should take it apart without a `..`.
#[diagnostic::on_unimplemented(
    message = "a `{Self}` does not stand for a `{T}` in files",
    label = "this field holds a `{T}`",
    note = "implement libsnapshot_rust::StandsFor<{T}> for `{Self}`"
)]
pub trait StandsFor<T>: SnapshotField {
    fn of(value: &T, writer: &mut Writer<'_>) -> Self;
    fn into_field(self, loader: &mut Loader<'_>) -> Result<T, Refusal>;
}

impl<T, S: StandsFor<T>> StandsFor<Option<T>> for Option<S> {
    fn of(value: &Option<T>, writer: &mut Writer<'_>) -> Self {
        value.as_ref().map(|value| S::of(value, writer))
    }

    fn into_field(self, loader: &mut Loader<'_>) -> Result<Option<T>, Refusal> {
        self.map(|value| value.into_field(loader)).transpose()
    }
}

impl<T, S: StandsFor<T>> StandsFor<RefCell<T>> for RefCell<S> {
    fn of(value: &RefCell<T>, writer: &mut Writer<'_>) -> Self {
        Self::new(S::of(&value.borrow(), writer))
    }

    fn into_field(self, loader: &mut Loader<'_>) -> Result<RefCell<T>, Refusal> {
        self.into_inner().into_field(loader).map(RefCell::new)
    }
}

/// For a field that refuses a page in which it is set.
#[diagnostic::on_unimplemented(
    message = "nothing says when a `{Self}` is not set",
    label = "this field holds one",
    note = "implement libsnapshot_rust::field::AtRest for the type: it is at rest while it is as in a new object"
)]
pub trait AtRest {
    fn is_at_rest(&self) -> bool;
}

macro_rules! integer_fields {
    ($($type:ty => $wire:ident $write:ident $read:ident),* $(,)?) => {
        $(
            impl SnapshotField for $type {
                fn wire() -> Wire {
                    Wire::$wire
                }

                fn write(&self, writer: &mut Writer<'_>) {
                    writer.$write(*self as _);
                }

                fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
                    Self::try_from(loader.$read()?).map_err(|_| Refusal::damaged("a number is too large for its field"))
                }
            }

            impl AtRest for $type {
                fn is_at_rest(&self) -> bool {
                    *self == 0
                }
            }
        )*
    };
}

integer_fields! {
    u8 => Unsigned write_unsigned read_unsigned,
    u16 => Unsigned write_unsigned read_unsigned,
    u32 => Unsigned write_unsigned read_unsigned,
    u64 => Unsigned write_unsigned read_unsigned,
    usize => Unsigned write_unsigned read_unsigned,
    i16 => Signed write_signed read_signed,
    i32 => Signed write_signed read_signed,
    i64 => Signed write_signed read_signed,
}

/// Types that the writer and the loader have functions for.
macro_rules! simple_fields {
    ($($type:ty => $wire:ident, |$value:ident, $writer:ident| $write:expr, |$loader:ident| $read:expr;)*) => {
        $(
            impl SnapshotField for $type {
                fn wire() -> Wire {
                    Wire::$wire
                }

                fn write(&self, $writer: &mut Writer<'_>) {
                    let $value = self;
                    $write;
                }

                fn read($loader: &mut Loader<'_>) -> Result<Self, Refusal> {
                    $read
                }
            }
        )*
    };
}

simple_fields! {
    bool => Boolean, |value, writer| writer.write_boolean(*value), |loader| loader.read_boolean();
    f64 => Double, |value, writer| writer.write_double(*value), |loader| loader.read_double();
    f32 => Double, |value, writer| writer.write_double(f64::from(*value)),
        |loader| loader.read_double().map(|value| value as Self);
    Utf16String => Text, |value, writer| writer.write_text(value.as_units()), |loader| loader.read_text();
    Utf16FlyString => Text, |value, writer| writer.write_text(value.as_units()),
        |loader| loader.read_text().map(|text| Self::from_utf16_string(&text));
    String => Text, |value, writer| writer.write_text(Utf16String::from_utf8(value).as_units()),
        |loader| loader.read_text().map(|text| text.to_utf8());
    SavedBytes => Bytes, |value, writer| writer.write_bytes(&value.0),
        |loader| loader.read_bytes().map(|bytes| Self(bytes.to_vec()));
}

/// Bytes that are written as they are, and not one by one as a list of numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedBytes(pub Vec<u8>);

impl AtRest for bool {
    fn is_at_rest(&self) -> bool {
        !self
    }
}

impl<T: SnapshotField> SnapshotField for Option<T> {
    fn wire() -> Wire {
        Wire::optional(T::wire())
    }

    fn write(&self, writer: &mut Writer<'_>) {
        write_optional(self.as_ref(), writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        loader.read_boolean()?.then(|| T::read(loader)).transpose()
    }
}

impl<T> AtRest for Option<T> {
    fn is_at_rest(&self) -> bool {
        self.is_none()
    }
}

impl AtRest for Utf16String {
    fn is_at_rest(&self) -> bool {
        self.is_empty()
    }
}

impl<K, V, S> AtRest for HashMap<K, V, S> {
    fn is_at_rest(&self) -> bool {
        self.is_empty()
    }
}

impl<K, V> AtRest for BTreeMap<K, V> {
    fn is_at_rest(&self) -> bool {
        self.is_empty()
    }
}

impl<T: AtRest> AtRest for Rc<T> {
    fn is_at_rest(&self) -> bool {
        T::is_at_rest(self)
    }
}

impl<T> AtRest for OnceCell<T> {
    fn is_at_rest(&self) -> bool {
        self.get().is_none()
    }
}

impl<T: SnapshotField> SnapshotField for OnceCell<T> {
    fn wire() -> Wire {
        Wire::optional(T::wire())
    }

    fn write(&self, writer: &mut Writer<'_>) {
        write_optional(self.get(), writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(Option::<T>::read(loader)?.map(Self::from).unwrap_or_default())
    }
}

fn write_optional<T: SnapshotField>(value: Option<&T>, writer: &mut Writer<'_>) {
    writer.write_boolean(value.is_some());
    if let Some(value) = value {
        value.write(writer);
    }
}

macro_rules! list_fields {
    ($($list:ty),*) => {
        $(
            impl<T: SnapshotField> SnapshotField for $list {
                fn wire() -> Wire {
                    Wire::list(T::wire())
                }

                fn write(&self, writer: &mut Writer<'_>) {
                    writer.write_unsigned(self.len() as u64);
                    self.iter().for_each(|element| element.write(writer));
                }

                fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
                    (0..loader.read_count()?).map(|_| T::read(loader)).collect()
                }
            }

            impl<T> AtRest for $list {
                fn is_at_rest(&self) -> bool {
                    self.is_empty()
                }
            }
        )*
    };
}

list_fields!(Vec<T>, VecDeque<T>, Box<[T]>);

/// Types that hold a value of another one, and add nothing that a file has.
macro_rules! holders {
    ($($holder:ident<$type:ident $(: $bound:ident)?>: |$value:ident| $get:expr;)*) => {
        $(
            impl<$type: SnapshotField $(+ $bound)?> SnapshotField for $holder<$type> {
                fn wire() -> Wire {
                    $type::wire()
                }

                fn write(&self, writer: &mut Writer<'_>) {
                    let $value = self;
                    $get.write(writer);
                }

                fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
                    $type::read(loader).map(Self::new)
                }
            }

            impl<$type: AtRest $(+ $bound)?> AtRest for $holder<$type> {
                fn is_at_rest(&self) -> bool {
                    let $value = self;
                    $get.is_at_rest()
                }
            }
        )*
    };
}

holders! {
    Cell<T: Copy>: |cell| cell.get();
    RefCell<T>: |cell| cell.borrow();
    Box<T>: |boxed| **boxed;
}

impl<A: SnapshotField, B: SnapshotField> SnapshotField for (A, B) {
    fn wire() -> Wire {
        Wire::Record(vec![Field::new("0", A::wire()), Field::new("1", B::wire())])
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.0.write(writer);
        self.1.write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok((A::read(loader)?, B::read(loader)?))
    }
}
