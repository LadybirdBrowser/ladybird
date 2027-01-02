/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A node as a field of a record.

use core::ptr::NonNull;

use libsnapshot_rust::{Loader, Refusal, SnapshotField, Wire, Writer};

use crate::dom::node_ref::NodeRef;

/// The names of the kinds of cells of files that are nodes.
pub const KIND_OF_DOCUMENT: &str = "Document";
pub const KIND_OF_OTHER_NODES: &str = "Node";

/// NB: The file refers to the nodes by their cells, so the one that is read may have no state yet.
#[derive(Clone, Copy)]
pub struct ReferenceToNode(pub NodeRef);

impl SnapshotField for ReferenceToNode {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        // SAFETY: The node is a live cell.
        unsafe { writer.write_reference(NonNull::from(self.0.cell()).cast()) };
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let (cell, kind) = loader.read_reference()?;
        if !matches!(kind.name, KIND_OF_DOCUMENT | KIND_OF_OTHER_NODES) {
            return Err(Refusal::damaged("a reference to a node leads to something else"));
        }
        // SAFETY: The cells of these kinds are nodes, and nothing is collected before the page is loaded.
        Ok(Self(unsafe { NodeRef::from_cell_unchecked(cell.cast()) }))
    }
}
