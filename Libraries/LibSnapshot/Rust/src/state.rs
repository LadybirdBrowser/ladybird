/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::wire::Field;
use crate::{AnyCell, Kind, Loader, Refusal, Writer};

/// The state of a kind of cell. `#[derive(Snapshot)]` implements this, where each field says what becomes of it.
///
/// # Safety
///
/// read_state() has to give every field a value but those that a cell has from the start, which it has to leave alone:
/// the header, and what is `made_with_cell`.
pub unsafe trait Snapshot: Sized {
    /// What files call the kind.
    const KIND: &'static str;

    /// Adds the fields that files have, in the order in which the other functions write and read them.
    fn fields(fields: &mut Vec<Field>);

    fn write_state(&self, writer: &mut Writer<'_>);

    /// # Safety
    ///
    /// `this` has to point to storage of the type that nothing else uses, in which the header and each field that is
    /// `made_with_cell` have their values, and no other field has one.
    unsafe fn read_state(this: *mut Self, loader: &mut Loader<'_>) -> Result<(), Refusal>;

    /// Runs when every cell of the page has its state.
    fn after_load(&self, loader: &mut Loader<'_>) -> Result<(), Refusal>;
}

/// What the function that a type names as its `after` gives back: nothing, if nothing can be wrong with a cell.
pub trait Outcome {
    fn into_result(self) -> Result<(), Refusal>;
}

impl Outcome for () {
    fn into_result(self) -> Result<(), Refusal> {
        Ok(())
    }
}

impl Outcome for Result<(), Refusal> {
    fn into_result(self) -> Self {
        self
    }
}

impl Kind {
    /// The kind of the cells that are values of T. `make` has to give what Snapshot::read_state() takes: storage in which
    /// the header and each field that is `made_with_cell` have their values, and no other field has one.
    pub const fn of<T: Snapshot>(make: unsafe fn(&mut Loader<'_>) -> Result<AnyCell, Refusal>) -> Self {
        Self {
            name: T::KIND,
            fields: || {
                let mut fields = Vec::new();
                T::fields(&mut fields);
                fields
            },
            // SAFETY: The caller passes a cell of the kind.
            write: |cell, writer| unsafe { cell.cast::<T>().as_ref() }.write_state(writer),
            holds_weakly: false,
            make,
            // SAFETY: The caller passes a cell that make() made, which has no state yet.
            read: |cell, loader| unsafe { T::read_state(cell.cast().as_ptr(), loader) },
            // SAFETY: The caller passes a cell of the kind, which has its state by now.
            after_load: |cell, loader| unsafe { cell.cast::<T>().as_ref() }.after_load(loader),
        }
    }
}
