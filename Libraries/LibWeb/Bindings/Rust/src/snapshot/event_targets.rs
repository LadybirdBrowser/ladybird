/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The event targets that are neither a node nor the window: those that script made, those that objects of interfaces
//! own, and those of the objects that the window has one of. So whatever refers to an event target just has a reference
//! to it, and an object that owns one has it as a field.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::snapshot::{KindWithHead, header, next_cell};
use libjs_rust::api::{CellHeader, Gc};
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal, Rule, Snapshot, SnapshotField, Wire, Writer};
use libweb_rust::dom::page_snapshot::{KIND_OF_EVENT_TARGETS, read_event_target};

use super::interfaces::interface_of;
use super::listeners::SavedListeners;
use super::wrappers::ReferenceToWrapper;
use super::{
    PageLoader, PageWriter, SavedCell, is_cpp_cell, kind_of, name_of_cell, objects_of_window, write_reference,
};
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::wrapper::preserve_wrapper_and_allow_cached_additions;
use crate::dom::event_target::create_event_target;

static EVENT_TARGET: Kind = kind_of::<SavedEventTarget>();

/// Where an event target comes from.
#[derive(Clone, Copy)]
enum Origin {
    Script,
    ObjectOfInterface(Gc<CellHeader>),
    ObjectOfWindow(&'static str),
}

mod choice_of_origin {
    pub(super) const SCRIPT: u8 = 0;
    pub(super) const OBJECT_OF_INTERFACE: u8 = 1;
    pub(super) const OBJECT_OF_WINDOW: u8 = 2;
}

impl Origin {
    fn of(event_target: &CppEventTarget, page: &PageWriter<'_>) -> Self {
        let Some(owner) = event_target.owner() else {
            return Self::Script;
        };
        let owner = header(owner);
        match interface_of(owner) {
            Some(_) => Self::ObjectOfInterface(owner),
            None => objects_of_window::name_of_implementation(page, owner)
                .map_or(Self::ObjectOfInterface(owner), Self::ObjectOfWindow),
        }
    }
}

pub(super) fn is_event_target(cell: Gc<CellHeader>) -> bool {
    is_cpp_cell(cell) && ["EventTarget", "RustEventTarget"].contains(&name_of_cell(cell).as_str())
}

pub(super) fn rule_of(page: &PageWriter<'_>, cell: Gc<CellHeader>) -> Rule {
    page.event_targets.add(cell);
    Rule::Written(&EVENT_TARGET)
}

pub(super) const EVENT_TARGET_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &EVENT_TARGET,
    write_head: |cell, writer, output| {
        let event_target = event_target_at(cell.as_non_null().cast());
        match Origin::of(&event_target, PageWriter::of_realm_writer(writer)) {
            Origin::Script => output.byte(choice_of_origin::SCRIPT),
            Origin::ObjectOfInterface(_) => output.byte(choice_of_origin::OBJECT_OF_INTERFACE),
            Origin::ObjectOfWindow(name) => {
                output.byte(choice_of_origin::OBJECT_OF_WINDOW);
                output.name(name);
            }
        }
    },
    make: |loader, input| {
        let page = PageLoader::of_realm_loader(loader);
        let event_target = match input.byte()? {
            choice_of_origin::SCRIPT => create_event_target(),
            choice_of_origin::OBJECT_OF_INTERFACE => CppEventTarget::new(),
            choice_of_origin::OBJECT_OF_WINDOW => objects_of_window::find_event_target(page, input.name()?)
                .ok_or_else(|| Refusal::damaged("the window has no such event target"))?,
            _ => return Err(Refusal::unknown_choice()),
        };
        let cell = header(event_target.non_null());
        page.event_targets.add(cell);
        Ok(cell)
    },
};

/// To be called when every record has been read, and so each object of an interface has its event target.
pub(super) fn refuse_event_targets_without_owner(page: &PageLoader<'_>) -> Result<(), Refusal> {
    let lacks_owner = |cell: Gc<CellHeader>| event_target_at(cell.as_non_null().cast()).lacks_owner();
    match page.event_targets.any(lacks_owner) {
        true => Err(Refusal::damaged("no object has an event target that one should have")),
        false => Ok(()),
    }
}

/// An event target that has this kind.
fn event_target_at(cell: NonNull<c_void>) -> CppEventTarget {
    // SAFETY: rule_of() and the loader give the kind to event targets only.
    unsafe { CppEventTarget::from_raw(cell.as_ptr()) }
}

#[derive(Snapshot)]
struct SavedEventTarget {
    /// What it is a part of, so that the file has that, too.
    #[snapshot("owner")]
    owner: Option<AnyReference>,
    #[snapshot("wrapper")]
    wrapper: Option<ReferenceToWrapper>,
    #[snapshot("listeners")]
    listeners: SavedListeners,
}

impl SavedCell for SavedEventTarget {
    const NAME: &'static str = KIND_OF_EVENT_TARGETS;
    type Cell = NonNull<c_void>;

    fn cell_from(cell: AnyCell) -> NonNull<c_void> {
        cell.cast()
    }

    fn refuse_what_files_lack(cell: NonNull<c_void>, _: &PageWriter<'_>, writer: &mut Writer<'_>) {
        event_target_at(cell).refuse_what_files_with_listeners_lack(writer);
    }

    fn of(cell: NonNull<c_void>, page: &PageWriter<'_>) -> Self {
        let origin = Origin::of(&event_target_at(cell), page);
        Self {
            owner: match origin {
                Origin::ObjectOfInterface(owner) => Some(AnyReference(owner)),
                Origin::Script | Origin::ObjectOfWindow(_) => None,
            },
            wrapper: match origin {
                Origin::Script => ReferenceToWrapper::of_preserving_wrappable(page, cell),
                // NB: The record of the owner has the wrapper.
                Origin::ObjectOfInterface(_) | Origin::ObjectOfWindow(_) => None,
            },
            listeners: SavedListeners::of(cell),
        }
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        next_cell(loader, &EVENT_TARGET)
    }

    fn restore(self, cell: NonNull<c_void>, page: &PageLoader<'_>) -> Result<(), Refusal> {
        if let Some(wrapper) = self.wrapper {
            preserve_wrapper_and_allow_cached_additions(page.vm, wrapper.object());
        }
        self.listeners.restore(page, cell);
        Ok(())
    }
}

/// A reference that is only there for the file to have the cell.
struct AnyReference(Gc<CellHeader>);

impl SnapshotField for AnyReference {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        write_reference(self.0, writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        loader.read_reference().map(|(cell, _)| Self(header(cell)))
    }
}

/// A reference to an event target of any kind. The object that owns it has to give it to only one field.
impl SnapshotField for CppEventTarget {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        write_reference(header(self.non_null()), writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        // SAFETY: The loader keeps the event target alive.
        read_event_target(loader).map(|cell| unsafe { Self::from_raw(cell.as_ptr().cast()) })
    }
}
