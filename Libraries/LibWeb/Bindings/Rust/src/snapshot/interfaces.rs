/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects of interfaces that LibWeb implements in Rust. Those that only show something of a node are not among them,
//! see `wrappers`.
//!
//! For files to have the objects of an interface, its implementation derives Snapshot, and it gets a line in INTERFACES.
//! The record of an object is that of its implementation, and leads to the wrapper that scripts know it by.

use core::cell::RefCell;
use std::collections::HashMap;

use libjs_rust::api::snapshot::{RealmLoader, header};
use libjs_rust::api::{CellHeader, Class, Gc, Realm, Vm, class_of};
use libsnapshot_rust::stream::{ByteReader, ByteWriter};
use libsnapshot_rust::{AnyCell, Field, Kind, Loader, Refusal, Rule, SnapshotField};

use super::wrappers::ReferenceToWrapper;
use super::{PageLoader, PageWriter};
use crate::bindings::interface::{
    Interface, InterfaceCell, Ref, Wrapped, fill_object_without_value, wrap_object_without_value,
};
use crate::dom::abort_controller::AbortController;
use crate::dom::abort_signal::AbortSignal;
use crate::domurl::url::URL;
use crate::domurl::url_search_params::URLSearchParams;

static INTERFACES: &[SavedInterface] = &[
    interface::<AbortController>(),
    interface::<AbortSignal>(),
    interface::<URL>(),
    interface::<URLSearchParams>(),
];

pub(super) struct SavedInterface {
    kind: Kind,
    class: &'static Class,
    /// Makes an object that others can refer to. It may have no value yet, so nothing can be asked of it.
    allocate: fn(&RealmLoader<'_>) -> Gc<CellHeader>,
    /// Makes the object that scripts know it by.
    pub(super) wrap: fn(&Vm, Gc<Realm>, Gc<CellHeader>) -> Gc<CellHeader>,
}

const fn interface<T: Interface + SnapshotField>() -> SavedInterface {
    const STATE: &str = "state";
    const WRAPPER: &str = "wrapper";
    SavedInterface {
        kind: Kind {
            name: T::NAME,
            fields: || {
                vec![
                    Field::new(STATE, T::wire()),
                    Field::new(WRAPPER, Option::<ReferenceToWrapper>::wire()),
                ]
            },
            write: |cell, writer| {
                writer.enter_field(STATE);
                T::write(&object_at::<T>(header(cell)), writer);
                writer.enter_field(WRAPPER);
                // SAFETY: The cell is a live object of the interface.
                ReferenceToWrapper::of_interface_cell(unsafe { InterfaceCell::from_raw(cell.as_ptr()) }).write(writer);
            },
            holds_weakly: false,
            make: |loader| Ok(next_object(loader, T::CELL_CLASS.class())),
            read: |cell, loader| {
                PageLoader::of(loader).object_being_read.set(Some(header(cell)));
                let implementation = T::read(loader)?;
                // NB: The wrapper comes with a head, from which it was made. This only had the writer come to it.
                Option::<ReferenceToWrapper>::read(loader)?;
                // SAFETY: The loader reads the record of each cell once.
                unsafe { fill_object_without_value(object_at(header(cell)), implementation) };
                Ok(())
            },
            after_load: |_, _| Ok(()),
        },
        class: T::CELL_CLASS.class(),
        allocate: |loader| loader.allocate_embedder_cell::<Wrapped<T>>().upcast(),
        wrap: |vm, realm, cell| wrap_object_without_value(vm, realm, object_at::<T>(cell)).upcast(),
    }
}

impl PageLoader<'_> {
    /// For the read() of an implementation, if something of the object has to wait for a stage.
    pub(super) fn object_being_read<T: Interface>(&self) -> Ref<T> {
        object_at(self.object_being_read.get().expect("an object of an interface is read"))
    }
}

fn object_at<T: Interface>(cell: Gc<CellHeader>) -> Ref<T> {
    cell.downcast().expect("the kind has objects of the interface")
}

/// The interface of an object, if files can have it. NB: The cell has to be of a class of Rust.
pub(super) fn interface_of(cell: Gc<CellHeader>) -> Option<&'static SavedInterface> {
    interface_with_class(class_of(cell))
}

fn interface_with_class(class: &'static Class) -> Option<&'static SavedInterface> {
    let mut interfaces = INTERFACES.iter();
    interfaces.find(|interface| core::ptr::eq(interface.class, class))
}

pub(super) fn find_kind(name: &str) -> Option<&'static Kind> {
    let mut kinds = INTERFACES.iter().map(|interface| &interface.kind);
    kinds.find(|kind| kind.name == name)
}

/// The objects of each interface by the number of their record among those of the interface. The heads of wrappers come
/// before all records, so the loader makes an object with a wrapper before its turn.
#[derive(Default)]
pub(super) struct ObjectsOfInterfaces {
    numbers: RefCell<HashMap<Gc<CellHeader>, u64>>,
    made_before_their_turn: RefCell<HashMap<(&'static str, u64), Gc<CellHeader>>>,
    /// How many have had their turn.
    counts: RefCell<HashMap<&'static str, u64>>,
}

impl ObjectsOfInterfaces {
    fn next_number(&self, interface: &SavedInterface) -> u64 {
        let mut counts = self.counts.borrow_mut();
        let count = counts.entry(interface.kind.name).or_default();
        *count += 1;
        *count - 1
    }

    pub(super) fn write(&self, cell: Gc<CellHeader>, output: &mut ByteWriter) {
        let interface = interface_of(cell).expect("rule_of() refuses any other");
        output.name(interface.kind.name);
        output.unsigned(self.numbers.borrow()[&cell]);
    }

    pub(super) fn read(&self, loader: &RealmLoader<'_>, input: &mut ByteReader<'_>) -> Result<Gc<CellHeader>, Refusal> {
        let name = input.name()?;
        let interface = INTERFACES.iter().find(|interface| interface.kind.name == name);
        let interface = interface.ok_or_else(|| Refusal::damaged("there is no such interface"))?;
        let mut made = self.made_before_their_turn.borrow_mut();
        let object = made.entry((interface.kind.name, input.unsigned()?));
        Ok(*object.or_insert_with(|| (interface.allocate)(loader)))
    }

    /// To be called when every record has been read.
    pub(super) fn refuse_objects_without_record(&self) -> Result<(), Refusal> {
        match self.made_before_their_turn.borrow().is_empty() {
            true => Ok(()),
            false => Err(Refusal::damaged(
                "an object is of something that the file does not have",
            )),
        }
    }
}

pub(super) fn rule_of(page: &PageWriter<'_>, cell: Gc<CellHeader>) -> Option<Rule> {
    let interface = interface_of(cell)?;
    let number = page.objects_of_interfaces.next_number(interface);
    page.objects_of_interfaces.numbers.borrow_mut().insert(cell, number);
    Some(Rule::Written(&interface.kind))
}

/// Kind::make() for the objects of the interface with the class.
fn next_object(loader: &mut Loader<'_>, class: &'static Class) -> AnyCell {
    let interface = interface_with_class(class).expect("the kind is that of an interface");
    let objects = &PageLoader::of(loader).objects_of_interfaces;
    let place = (interface.kind.name, objects.next_number(interface));
    let object = objects.made_before_their_turn.borrow_mut().remove(&place);
    let object = object.unwrap_or_else(|| (interface.allocate)(RealmLoader::of(loader)));
    object.as_non_null().cast()
}
