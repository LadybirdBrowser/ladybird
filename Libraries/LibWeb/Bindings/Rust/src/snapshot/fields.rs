/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What files have in place of fields whose types do not say what they can hold, for `#[snapshot("name", with = ...)]`.

use core::ptr::NonNull;

use libjs_rust::api::snapshot::header;
use libjs_rust::api::{ForeignCellSlot, Gc, Object};
use libsnapshot_rust::{Loader, Refusal, SnapshotField, StandsFor, Wire, Writer};
use libweb_rust::dom::node_ref::NodeRef;
use libweb_rust::dom::page_snapshot::reference_to_node::ReferenceToNode;

use super::{PageLoader, nodes};
use crate::bindings::conversions::{CppInterface, window_proxy_cell, window_proxy_from_object, window_proxy_object};
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};

/// An element, in place of its cell.
pub(crate) struct SavedElement(NodeRef);

impl SnapshotField for SavedElement {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        ReferenceToNode(self.0).write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let ReferenceToNode(node) = ReferenceToNode::read(loader)?;
        match node.is_element() {
            true => Ok(Self(node)),
            false => Err(Refusal::damaged("a field has something else than an element")),
        }
    }
}

impl StandsFor<CppCell> for SavedElement {
    fn of(cell: &CppCell, _: &mut Writer<'_>) -> Self {
        Self(nodes::as_node(header(cell.non_null())).expect("the field has an element"))
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<CppCell, Refusal> {
        Ok(CppCell::of_node(self.0.cell()))
    }
}

/// Any node. No other cell of C++ is in a file by itself.
impl SnapshotField for CppCell {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        match nodes::as_node(header(self.non_null())) {
            Some(node) => ReferenceToNode(node).write(writer),
            None => writer.refuse("an object that refers to something else than a node"),
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let ReferenceToNode(node) = ReferenceToNode::read(loader)?;
        Ok(Self::of_node(node.cell()))
    }
}

/// A node that may be gone.
impl StandsFor<WeakCppCell> for Option<CppCell> {
    fn of(cell: &WeakCppCell, _: &mut Writer<'_>) -> Self {
        cell.get()
    }

    fn into_field(self, loader: &mut Loader<'_>) -> Result<WeakCppCell, Refusal> {
        let vm = PageLoader::of(loader).vm;
        Ok(self.map_or_else(WeakCppCell::of_nothing, |cell| WeakCppCell::new(vm, &cell)))
    }
}

/// A WindowProxy or none, as the object that the scripts of the page know it by.
pub(crate) struct SavedWindowProxy(Option<CppInterface>);

impl SnapshotField for SavedWindowProxy {
    fn wire() -> Wire {
        Option::<Gc<Object>>::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.0.map(CppInterface::wrapper).write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let Some(object) = Option::<Gc<Object>>::read(loader)? else {
            return Ok(Self(None));
        };
        let window_proxy = window_proxy_from_object(object);
        match window_proxy.is_some() {
            true => Ok(Self(window_proxy)),
            false => Err(Refusal::damaged("a field has something else than a WindowProxy")),
        }
    }
}

impl StandsFor<CppInterface> for SavedWindowProxy {
    fn of(window_proxy: &CppInterface, _: &mut Writer<'_>) -> Self {
        Self(Some(*window_proxy))
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<CppInterface, Refusal> {
        self.0.ok_or_else(|| Refusal::damaged("a field has no WindowProxy"))
    }
}

impl StandsFor<ForeignCellSlot> for SavedWindowProxy {
    fn of(slot: &ForeignCellSlot, _: &mut Writer<'_>) -> Self {
        // SAFETY: The slot keeps its WindowProxy alive, which scripts of the page know.
        Self(unsafe { window_proxy_object(slot.as_ptr()) })
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<ForeignCellSlot, Refusal> {
        let slot = ForeignCellSlot::empty();
        let window_proxy = self.0.map(window_proxy_cell);
        // SAFETY: The object of the WindowProxy keeps it alive.
        unsafe { slot.set(window_proxy.and_then(NonNull::new)) };
        Ok(slot)
    }
}
