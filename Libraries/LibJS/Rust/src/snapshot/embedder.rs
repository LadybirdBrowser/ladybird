/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What an embedder adds to the state of a realm: cells of its own, and what it knows about cells that the language
//! knows nothing of.

use core::ffi::c_void;
use core::marker::PhantomData;
use core::ptr::NonNull;

use libsnapshot_rust::{Kind, Loader, Refusal, Rule, SnapshotField, Wire, Writer};

use super::kinds::{KindWithHead, header};
use super::{RealmLoader, RealmWriter, expect};
use crate::gc::foreign::ForeignCellSlot;
use crate::gc::visitor::{EdgeStores, Trace, Visitor};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::object::Object;
use crate::layout::realm::Realm;
use crate::runtime::job_callback::JobCallback;
use crate::script::Script;

pub struct Embedder {
    /// The loader makes their cells in this order, after those of the language.
    pub kinds_with_heads: &'static [KindWithHead],
    /// Finds any other kind by its name.
    pub find_kind_without_heads: fn(&str) -> Option<&'static Kind>,
    pub kinds_in_host_defined: KindsInHostDefined,
    pub hidden_objects: HiddenObjects,
    /// Whether the cell is one that the embedder allocates without a class of this library.
    pub has_no_class: fn(Gc<CellHeader>) -> bool,
    /// What becomes of a cell without a class, of an EmbedderCell, or of a host object that no realm has from the start.
    /// This is asked once about each, in the order in which the cells of a kind are in the file.
    pub rule_of: fn(&RealmWriter<'_>, Gc<CellHeader>) -> Rule,
    /// Refuses the page for what is alive and has no record. This is asked once all else has one.
    pub refuse_what_was_not_met: fn(&RealmWriter<'_>, &mut Writer<'_>),
    /// Does what has to wait until every cell has its state. Nothing after this refuses the file.
    pub finish_loading: fn(&RealmLoader<'_>) -> Result<(), Refusal>,
}

/// The kinds of cells that the embedder has in the [[HostDefined]] of a record.
pub struct KindsInHostDefined {
    pub script: &'static Kind,
    pub job_callback: &'static Kind,
}

/// Takes the name of a hidden object, the realm and the object that a new realm has under that name.
type FindObjectOfScripts = fn(&'static str, Gc<Realm>, Gc<Object>) -> Option<Gc<Object>>;

/// The objects that every realm has, but that no property of another one leads to, such as what getters return.
pub struct HiddenObjects {
    pub names: &'static [&'static str],
    /// Finds the one with the name in a realm that no script has run in, and makes it if need be.
    pub find: fn(&'static str, &Vm, Gc<Realm>) -> Option<Gc<Object>>,
    /// Finds what scripts of the realm have in place of an object that `find` has found in a new one, unless they never
    /// had it.
    pub find_of_scripts: FindObjectOfScripts,
}

/// An embedder that saves or loads a page.
#[derive(Clone, Copy)]
pub struct EmbedderWithPage {
    pub embedder: &'static Embedder,
    /// What the embedder knows about the page so far. Only its crate knows the type.
    pub page: *const c_void,
}

/// The [[HostDefined]] of an R. An embedder has cells of one kind there.
#[repr(transparent)]
pub struct HostDefined<R>(ForeignCellSlot, PhantomData<fn() -> R>);

impl<R> HostDefined<R> {
    pub const fn new(slot: ForeignCellSlot) -> Self {
        Self(slot, PhantomData)
    }

    pub fn get(&self) -> Option<NonNull<c_void>> {
        self.0.get()
    }
}

// SAFETY: Visits the slot, which is all that there is.
unsafe impl<R> Trace for HostDefined<R> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.trace(visitor);
    }

    fn edge_stores() -> EdgeStores {
        ForeignCellSlot::edge_stores()
    }
}

pub trait RecordWithHostDefined {
    fn kind_in_host_defined(kinds: &KindsInHostDefined) -> &'static Kind;
}

impl RecordWithHostDefined for Script {
    fn kind_in_host_defined(kinds: &KindsInHostDefined) -> &'static Kind {
        kinds.script
    }
}

impl RecordWithHostDefined for JobCallback {
    fn kind_in_host_defined(kinds: &KindsInHostDefined) -> &'static Kind {
        kinds.job_callback
    }
}

impl<R: RecordWithHostDefined> SnapshotField for HostDefined<R> {
    fn wire() -> Wire {
        Wire::optional(Wire::Reference)
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let cell = self.get();
        writer.write_boolean(cell.is_some());
        if let Some(cell) = cell {
            match RealmWriter::of(writer).embedder {
                // SAFETY: The slot keeps the cell alive.
                Some(_) => unsafe { writer.write_reference(cell) },
                None => writer.refuse("something that belongs to the host"),
            }
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        if !loader.read_boolean()? {
            return Ok(Self::new(ForeignCellSlot::empty()));
        }
        let (cell, kind) = loader.read_reference()?;
        let embedder = RealmLoader::of(loader).embedder;
        let kind_in_host_defined =
            embedder.map(|embedder| R::kind_in_host_defined(&embedder.embedder.kinds_in_host_defined));
        expect(
            kind_in_host_defined == Some(kind),
            "a [[HostDefined]] has a cell of another kind",
        )?;
        // SAFETY: The loader has just made the cell.
        Ok(Self::new(unsafe { ForeignCellSlot::new(Some(cell)) }))
    }
}

/// Reads a reference to a cell with a class of this library, which can be asked what it is.
pub fn read_cell_with_class(loader: &mut Loader<'_>) -> Result<Gc<CellHeader>, Refusal> {
    let cell = header(loader.read_reference()?.0);
    let embedder = RealmLoader::of(loader).embedder;
    let has_no_class = embedder.is_some_and(|embedder| (embedder.embedder.has_no_class)(cell));
    expect(!has_no_class, "a field has a cell of another type")?;
    Ok(cell)
}
