/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The window of a page. The navigation has made the one that the page is loaded into.

use ak::Utf16String;
use libjs_rust::api::{CellHeader, Gc, Realm, Value};
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal, Snapshot, SnapshotInParts, Writer};
use libweb_rust::dom::page_snapshot::KIND_OF_WINDOW;
use libweb_rust::html::environments::refuse_what_files_lack_of_settings_object;
use libweb_rust::html::window::WindowPrefix;

use super::listeners::SavedListeners;
use super::objects_of_window::event_targets;
use super::timers::SavedTimers;
use super::{PageLoader, PageWriter, SavedCell, kind_of};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::interface::Ref;
use crate::bindings::realm_data::realm_data;
use crate::bindings::world::StoredValue;
use crate::html::navigator::Navigator;
use crate::html::navigator_mixins::SavedLanguages;
use crate::html::window_or_worker_global_scope::{global_scope_objects, global_scope_objects_if_any};
use crate::navigation_timing::performance_navigation_timing::{SavedNavigationTiming, restore_navigation_timing_entry};
use crate::performance_timeline::performance_timeline::PerformanceTimeline;
use crate::resource_timing::performance_resource_timing::SavedResourceTiming;
use crate::trusted_types::trusted_type_policy_factory::TrustedTypePolicyFactory;

pub(super) fn window_of(realm: Gc<Realm>) -> CppWindow {
    window_from_global_object(realm.global_object()).expect("the realm of a page has a window")
}

pub(super) fn cell_of(realm: Gc<Realm>) -> Gc<CellHeader> {
    // SAFETY: The window is a live cell.
    unsafe { Gc::from_non_null(window_of(realm).non_null().cast()) }
}

pub(super) static WINDOW: Kind = kind_of::<SavedWindow>();

#[derive(Snapshot)]
pub(crate) struct SavedWindow {
    #[snapshot("timers")]
    timers: SavedTimers,
    #[snapshot("navigation timing")]
    navigation_timing: Option<SavedNavigationTiming>,
    #[snapshot("resource timings")]
    resource_timings: Vec<SavedResourceTiming>,
    #[snapshot("listeners")]
    listeners: SavedListeners,
    /// Those objects of the window that have listeners.
    #[snapshot("event targets")]
    pub(crate) event_targets: Vec<CppEventTarget>,
    #[snapshot("window.status")]
    pub(crate) status: Utf16String,
    #[snapshot("navigator.languages")]
    pub(crate) languages: Option<SavedLanguages>,
    #[snapshot("PerformanceObserver.supportedEntryTypes")]
    pub(crate) supported_entry_types: StoredValue,
    #[snapshot("trustedTypes")]
    pub(crate) trusted_types: Option<Ref<TrustedTypePolicyFactory>>,
}

impl SavedCell for SavedWindow {
    const NAME: &'static str = KIND_OF_WINDOW;
    /// NB: The page has only one window.
    type Cell = ();

    fn cell_from(_: AnyCell) {}

    fn refuse_what_files_lack((): (), page: &PageWriter<'_>, writer: &mut Writer<'_>) {
        let window = window_of(page.realm);
        // SAFETY: The window is live.
        unsafe { WindowPrefix::of(window.non_null()) }.refuse_what_files_lack(writer);
        window.state().refuse_what_files_lack(writer);
        if !window.state().opener().is_null() {
            writer.refuse("a window with an opener");
        }
        if page.document.navigation_timing_entry().is_none() {
            writer.refuse("a document that no navigation has loaded");
        }
        realm_data(page.vm, page.realm).refuse_what_files_lack(writer);
        refuse_what_files_lack_of_settings_object(settings_object_of_realm(page.vm, page.realm).core(), writer);
    }

    fn of((): (), page: &PageWriter<'_>) -> Self {
        let realm_data = realm_data(page.vm, page.realm);
        let performance_timeline = realm_data.performance_timeline.get();
        let objects = global_scope_objects_if_any(page.vm, page.realm);
        Self {
            timers: SavedTimers::of(page),
            navigation_timing: page.document.navigation_timing_entry().map(|entry| entry.saved()),
            resource_timings: performance_timeline.map_or_else(Vec::new, |timeline| timeline.saved_resource_timings()),
            listeners: SavedListeners::of(window_of(page.realm).non_null()),
            event_targets: event_targets(page)
                .filter(CppEventTarget::has_event_listeners)
                .collect(),
            status: objects.map_or_else(Utf16String::default, |objects| objects.status.borrow().clone()),
            languages: objects.and_then(|objects| objects.navigator.get()?.languages_for_file().saved()),
            supported_entry_types: realm_data
                .performance_observer_supported_entry_types
                .get()
                .map_or(StoredValue::NULL, |types| Value::from_object(types).into()),
            trusted_types: objects.and_then(|objects| objects.trusted_types.get()),
        }
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        Ok(cell_of(PageLoader::of(loader).realm).as_non_null().cast())
    }

    fn restore(self, (): (), page: &PageLoader<'_>) -> Result<(), Refusal> {
        self.timers.restore(page);
        if let Some(navigation_timing) = self.navigation_timing {
            restore_navigation_timing_entry(page.vm, &page.document, navigation_timing);
        }
        if !self.resource_timings.is_empty() {
            PerformanceTimeline::of(page.vm, page.realm).restore_resource_timings(page.vm, self.resource_timings);
        }
        let window = window_of(page.realm);
        self.listeners.restore(page, window.non_null());
        if !self.status.is_empty() {
            global_scope_objects(page.vm, page.realm).status.replace(self.status);
        }
        if let Some(languages) = self.languages {
            Navigator::of_window(page.vm, &window)
                .languages_for_file()
                .restore(page.vm, page.realm, languages);
        }
        let supported_entry_types = &realm_data(page.vm, page.realm).performance_observer_supported_entry_types;
        let value = self.supported_entry_types.raw();
        supported_entry_types.set(value.is_object().then(|| value.as_object()));
        if self.trusted_types.is_some() {
            global_scope_objects(page.vm, page.realm)
                .trusted_types
                .set(self.trusted_types);
        }
        Ok(())
    }
}
