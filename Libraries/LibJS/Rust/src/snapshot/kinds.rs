/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The kinds of cells that a file can have.

use libsnapshot_rust::stream::{ByteReader, ByteWriter};
use libsnapshot_rust::{AnyCell, Kind, Refusal, Rule, Snapshot};

use super::object::{make_array, make_object};
use super::primitives::{self, BIGINT, GLOBAL_ENVIRONMENT, REALM, STRING, SYMBOL};
use super::{RealmLoader, RealmWriter, builtins};
use crate::gc::class::{Extends, GcCell, class_of};
use crate::gc::class_id::ClassId;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::object::Object;
use crate::runtime::array::Array;

/// A kind of cells that other cells need as they are made, and not just to refer to them: a name has to be there for the
/// properties that have it, and a Map finds its keys by what is in them. So the file has what such cells are made from,
/// their heads, before all records.
pub struct KindWithHead {
    pub kind: &'static Kind,
    pub write_head: fn(Gc<CellHeader>, &RealmWriter<'_>, &mut ByteWriter),
    pub make: for<'a> fn(&RealmLoader<'a>, &mut ByteReader<'a>) -> Result<Gc<CellHeader>, Refusal>,
}

/// In the order in which the loader makes their cells.
static KINDS_WITH_HEADS: &[KindWithHead] = &[
    primitives::REALM_WITH_HEAD,
    primitives::STRING_WITH_HEAD,
    primitives::SYMBOL_WITH_HEAD,
    primitives::BIGINT_WITH_HEAD,
    primitives::GLOBAL_ENVIRONMENT_WITH_HEAD,
    builtins::BUILTIN_WITH_HEAD,
];

pub fn kinds_with_heads() -> &'static [KindWithHead] {
    KINDS_WITH_HEADS
}

/// The place of a kind among those with heads.
pub fn place_among_heads(kind: &'static Kind) -> Option<usize> {
    kinds_with_heads().iter().position(|other| other.kind == kind)
}

pub fn header(cell: AnyCell) -> Gc<CellHeader> {
    // SAFETY: Every cell that this library gives to a writer or a loader starts with a header.
    unsafe { Gc::from_non_null(cell.cast()) }
}

/// The kind of the objects that are values of T.
pub const fn object_kind<T: Snapshot + GcCell + Extends<Object>>() -> Kind {
    Kind::of::<T>(make_object::<T>)
}

/// What becomes of a cell that is not a built-in object.
pub fn rule_of_cell(cell: Gc<CellHeader>) -> Rule {
    Rule::Written(kind_of_class(class_of(cell).id).unwrap_or(&UNKNOWN))
}

macro_rules! kinds {
    (
        with_heads { $($($class_with_head:ident)|+ => $kind_with_head:expr,)* }
        without_heads { $($($class:ident)|+ => $kind:expr,)* }
    ) => {
        fn kind_of_class(class: ClassId) -> Option<&'static Kind> {
            match class {
                $($(ClassId::$class_with_head)|+ => Some($kind_with_head),)*
                $($(ClassId::$class)|+ => {
                    static KIND: Kind = $kind;
                    Some(&KIND)
                })*
                _ => None,
            }
        }

        const CLASSES_WITHOUT_HEADS: &[ClassId] = &[$([$(ClassId::$class),+][0]),*];
    };
}

kinds! {
    with_heads {
        Realm => &REALM,
        PrimitiveString | RopeString | Substring | InlineString | InlineString16 | InlineString48 | InlineString64
            | InlineString128 => &STRING,
        Symbol => &SYMBOL,
        BigInt => &BIGINT,
        GlobalEnvironment => &GLOBAL_ENVIRONMENT,
    }
    without_heads {
        Object => object_kind::<Object>(),
        Array => Kind::of::<Array>(make_array),
    }
}

pub fn find_kind(name: &str) -> Option<&'static Kind> {
    let with_heads = kinds_with_heads().iter().map(|kind| kind.kind);
    let without_heads = CLASSES_WITHOUT_HEADS.iter().filter_map(|&class| kind_of_class(class));
    with_heads.chain(without_heads).find(|kind| kind.name == name)
}

/// A cell of a class that nobody has said anything about. It is no kind that a file can have.
static UNKNOWN: Kind = Kind {
    name: "",
    fields: Vec::new,
    write: |cell, writer| {
        writer.refuse(format!("not supported: {}", class_of(header(cell)).name));
    },
    holds_weakly: false,
    make: |_| Err(Refusal::damaged("it has cells of no kind")),
    read: |_, _| Ok(()),
    after_load: |_, _| Ok(()),
};
