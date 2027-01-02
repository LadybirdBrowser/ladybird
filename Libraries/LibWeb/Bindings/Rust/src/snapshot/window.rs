/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The window of a page. The navigation has made the one that the page is loaded into.

use libjs_rust::api::snapshot::MayBeMade;
use libjs_rust::api::{CellHeader, Gc, Object, Realm, Vm};
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal, Snapshot, SnapshotInParts, Writer};
use libweb_rust::html::window::WindowPrefix;

use super::listeners::SavedListeners;
use super::timers::SavedTimers;
use super::{PageLoader, PageWriter, SavedCell, kind_of};
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::interface::wrap_in_realm;
use crate::bindings::realm_data::realm_data;
use crate::html::location::Location;
use crate::html::window_or_worker_global_scope::global_scope_objects_if_any;

pub(super) fn window_of(realm: Gc<Realm>) -> CppWindow {
    window_from_global_object(realm.global_object()).expect("the realm of a page has a window")
}

pub(super) fn cell_of(realm: Gc<Realm>) -> Gc<CellHeader> {
    // SAFETY: The window is a live cell.
    unsafe { Gc::from_non_null(window_of(realm).non_null().cast()) }
}

pub(super) fn find_location(vm: &Vm, realm: Gc<Realm>, may_be_made: MayBeMade) -> Option<Gc<Object>> {
    let window = window_of(realm);
    let objects = global_scope_objects_if_any(vm, window.realm());
    let is_made = objects.is_some_and(|objects| objects.location.get().is_some());
    (is_made || may_be_made == MayBeMade::Yes).then(|| wrap_in_realm(vm, realm, Location::of_window(vm, window)))
}

pub(super) static WINDOW: Kind = kind_of::<SavedWindow>();

#[derive(Snapshot)]
struct SavedWindow {
    #[snapshot("timers")]
    timers: SavedTimers,
    #[snapshot("listeners")]
    listeners: SavedListeners,
}

impl SavedCell for SavedWindow {
    const NAME: &'static str = "Window";
    /// NB: The page has only one window.
    type Cell = ();

    fn cell_from(_: AnyCell) {}

    /// FIXME: The environment settings object of the window says nothing of itself.
    fn refuse_what_files_lack((): (), page: &PageWriter<'_>, writer: &mut Writer<'_>) {
        let window = window_of(page.realm);
        // SAFETY: The window is live.
        unsafe { WindowPrefix::of(window.non_null()) }.refuse_what_files_lack(writer);
        window.state().refuse_what_files_lack(writer);
        realm_data(page.vm, page.realm).refuse_what_files_lack(writer);
    }

    fn of((): (), page: &PageWriter<'_>) -> Self {
        Self {
            timers: SavedTimers::of(page),
            listeners: SavedListeners::of(window_of(page.realm).non_null()),
        }
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        Ok(cell_of(PageLoader::of(loader).realm).as_non_null().cast())
    }

    fn restore(self, (): (), page: &PageLoader<'_>) -> Result<(), Refusal> {
        self.timers.restore(page);
        self.listeners.restore(page, window_of(page.realm).non_null());
        Ok(())
    }
}
