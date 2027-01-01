/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::wire::Field;
use crate::{Loader, Refusal, Writer};

/// The address of a cell, which is an object on the heap of the garbage collector, of any type. Whoever gets one takes
/// for granted that the cell is there.
pub type AnyCell = NonNull<c_void>;

/// A guard that keeps the heap from collecting garbage while it lives. Code that is lent one can keep the addresses of
/// cells where the collector doesn't look for them.
///
/// # Safety
///
/// Nothing may be collected while a value of the type lives.
pub unsafe trait DefersCollections {}

/// What becomes of the cells of a type when a page is saved.
#[derive(Clone, Copy)]
pub enum Rule {
    /// Each of them has a record.
    Written(&'static Kind),
    /// They are only there while something is under way. A page with one can't be saved before that is over.
    WaitedFor(&'static str),
    /// A page with one is not saved, for the reason given.
    Refused(&'static str),
}

/// What all cells of one type have in common, and the functions that save and load one.
///
/// NB: The functions have to be called with a cell of the kind, and with a loader whose `vm` is what the kind takes it
/// for.
pub struct Kind {
    /// What files call it. Most cells are defined by a standard, which has a name for them.
    pub name: &'static str,
    /// What write() writes and read() reads, in this order.
    pub fields: fn() -> Vec<Field>,
    /// Writes the record of a cell, and changes nothing. The writer calls this once more if it has to find out which
    /// field leads to another cell.
    pub write: unsafe fn(AnyCell, &mut Writer<'_>),
    /// Makes the next cell, which others can refer to from then on. It has no state yet.
    pub make: unsafe fn(&mut Loader<'_>) -> Result<AnyCell, Refusal>,
    /// Gives a cell that make() made its state. The cells that it refers to may not have theirs yet, so all that can be
    /// asked of them is what kind they are of.
    pub read: unsafe fn(AnyCell, &mut Loader<'_>) -> Result<(), Refusal>,
    /// Runs when all cells have the state that is in the file, for what can be worked out from it.
    pub after_load: unsafe fn(AnyCell, &mut Loader<'_>) -> Result<(), Refusal>,
}

/// Each kind is a static.
impl PartialEq for Kind {
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self, other)
    }
}

impl Eq for Kind {}
