/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects that scripts know a node by. The one of the document is an object that every realm has, see
//! HIDDEN_OBJECTS.

use core::ptr::NonNull;

use libjs_rust::api::snapshot::{KindWithHead, header};
use libjs_rust::api::{CellHeader, Gc, Object};
use libsnapshot_rust::{Kind, Loader, Refusal, Rule, SnapshotField, Wire, Writer};
use libweb_rust::dom::node_ref::NodeRef;

use super::{PageLoader, PageWriter, UNKNOWN, kind_to_be_written, name_of_cell, nodes, write_reference};
use crate::bindings::wrapper::{main_world_wrapper, wrapped_cell, wrapper_is_preserved};

pub(super) fn rule_of(page: &PageWriter<'_>, object: Gc<Object>) -> Rule {
    if object.shape().realm() != page.realm {
        return Rule::Refused("an object of another window, or of a script of an extension");
    }
    match wrapped_cell(object).and_then(nodes::as_node) {
        Some(_) => Rule::Written(&WRAPPER),
        None => Rule::Written(&UNKNOWN),
    }
}

/// FIXME: Write these. The head has the interface of the object, and the record the node and what script has changed about
///        the object. The object must not go through Object::read_state() if its interface gives it members of its own.
static WRAPPER: Kind = kind_to_be_written("Wrapper", |cell, writer| {
    let node = wrapped_cell(header(cell).downcast().expect("it is an object"));
    let name = node.map(name_of_cell).unwrap_or_default();
    writer.refuse(format!("the object by which scripts know a {name}"));
});

pub(super) const WRAPPER_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &WRAPPER,
    write_head: |_, _, _| {},
    make: |_, _| Err(Refusal::damaged("no file has the object of a node")),
};

/// The object of a node, if it stays as long as the node because a script has changed it.
pub(super) struct PreservedWrapper(Option<Gc<CellHeader>>);

impl PreservedWrapper {
    pub(super) fn of(page: &PageWriter<'_>, node: NodeRef) -> Self {
        // SAFETY: A node is a live wrappable.
        let wrapper = unsafe { main_world_wrapper(NonNull::from(node.cell()).cast()) };
        let wrapper = wrapper.filter(|&wrapper| wrapper_is_preserved(page.vm, wrapper));
        Self(wrapper.map(Gc::upcast))
    }

    /// NB: The record of the object has the node find and keep it.
    pub(super) fn restore(self, _page: &PageLoader<'_>, _node: NodeRef) {}
}

impl SnapshotField for PreservedWrapper {
    fn wire() -> Wire {
        Wire::optional(Wire::Reference)
    }

    fn write(&self, writer: &mut Writer<'_>) {
        writer.write_boolean(self.0.is_some());
        if let Some(wrapper) = self.0 {
            write_reference(wrapper, writer);
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        if !loader.read_boolean()? {
            return Ok(Self(None));
        }
        let (cell, kind) = loader.read_reference()?;
        match *kind == WRAPPER {
            true => Ok(Self(Some(header(cell)))),
            false => Err(Refusal::damaged("the object of a node is of another kind")),
        }
    }
}
