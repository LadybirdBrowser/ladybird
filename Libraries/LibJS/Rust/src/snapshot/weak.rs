/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What WeakMaps, WeakSets, WeakRefs and FinalizationRegistries hold weakly. A file only has it if something else leads
//! to it too. All else is garbage that was not collected yet.

use libsnapshot_rust::{Loader, Refusal, SnapshotField, Writer};

use super::{RealmWriter, expect};
use crate::gc::defer_gc::Deferred;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::can_be_held_weakly;
use crate::runtime::symbol::Symbol;

/// The place of a cell among those that something other than weak references leads to. Every realm has its built-in
/// objects, and every VM its well-known symbols, whether the file refers to them or not.
fn place_of(cell: Gc<CellHeader>, writer: &Writer<'_>) -> Option<(u32, u32)> {
    let builtins = &RealmWriter::of(writer).builtins;
    let in_file = writer.place_of(cell.as_non_null().cast());
    in_file
        .or_else(|| Some((u32::MAX, builtins.borrow_mut().find(cell)?)))
        .or_else(|| {
            Some((
                u32::MAX,
                u32::MAX - cell.downcast::<Symbol>()?.well_known_symbol()? as u32,
            ))
        })
}

/// The entries whose keys the file has for another reason.
pub fn entries_to_keep<'a>(
    entries: impl Iterator<Item = (Gc<CellHeader>, Value)>,
    writer: &mut Writer<'a>,
) -> Deferred<'a, Vec<(Gc<CellHeader>, Value)>> {
    let defer_gc = RealmWriter::of(writer).defer_gc;
    let mut placed = defer_gc.cover(Vec::new());
    for (key, value) in entries {
        if let Some(place) = place_of(key, writer) {
            placed.push((place, (key, value)));
        } else if value.is_cell() {
            let [key, value] = [key, value.as_cell()].map(|cell| cell.as_non_null().cast());
            // SAFETY: Both are cells, and nothing is collected meanwhile.
            unsafe { writer.hold_while_key_lives(key, value) };
        }
    }
    // NB: A hash table has them in an order that is another one each time.
    placed.sort_unstable_by_key(|&(place, _)| place);
    defer_gc.cover(placed.into_inner().into_iter().map(|(_, entry)| entry).collect())
}

pub fn value_of(key: Gc<CellHeader>) -> Value {
    let object = key.downcast::<Object>().map(Value::from_object);
    let value = object.or_else(|| key.downcast::<Symbol>().map(Value::from_symbol));
    value.expect("only objects and symbols are held weakly")
}

pub fn write_key(key: Gc<CellHeader>, writer: &mut Writer<'_>) {
    value_of(key).write(writer);
}

pub fn read_key(loader: &mut Loader<'_>) -> Result<Gc<CellHeader>, Refusal> {
    let value = Value::read(loader)?;
    expect(can_be_held_weakly(value), "a value that can't be held weakly is")?;
    Ok(value.as_cell())
}

/// What something holds weakly, if the file has it for another reason.
pub fn write_held(held: Option<Gc<CellHeader>>, writer: &mut Writer<'_>) {
    let held = held.filter(|&held| place_of(held, writer).is_some());
    writer.write_boolean(held.is_some());
    if let Some(held) = held {
        write_key(held, writer);
    }
}

pub fn read_held(loader: &mut Loader<'_>) -> Result<Option<Gc<CellHeader>>, Refusal> {
    loader.read_boolean()?.then(|| read_key(loader)).transpose()
}
