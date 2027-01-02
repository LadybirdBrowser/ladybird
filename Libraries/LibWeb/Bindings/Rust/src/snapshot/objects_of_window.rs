/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects that a window has one of, such as its navigator. The loaded page has its own, so the file only has what
//! script did to them: it gave them properties and listeners. What else they can have is in the record of the window.

use libjs_rust::api::snapshot::HiddenObjects;
use libjs_rust::api::{CellHeader, Gc, Object, PropertyKey, Realm, Vm, host_data_of, wrappable_of};

use super::window::window_of;
use super::wrappers::{ReferenceToWrapper, implementation_of};
use super::{PageLoader, PageWriter, is_cpp_cell, nodes};
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::InterfaceCell;
use crate::bindings::realm_data::wrapper_world_of;
use crate::bindings::wrapper::{main_world_wrapper, preserve_wrapper_and_allow_cached_additions};
use crate::html::storage::StorageType;

pub(super) const HIDDEN_OBJECTS: HiddenObjects = HiddenObjects {
    names: NAMES,
    find,
    find_of_scripts,
};

const WINDOW_PROXY: &str = "WindowProxy";

/// The attributes that lead from the window to the objects.
const NAMES: &[&str] = &[
    WINDOW_PROXY,
    "caches",
    "cookieStore",
    "crypto",
    "crypto.subtle",
    "document",
    "external",
    "history",
    "indexedDB",
    "localStorage",
    "location",
    "location.ancestorOrigins",
    "locationbar",
    "menubar",
    "navigation",
    "navigator",
    "navigator.clipboard",
    "navigator.credentials",
    "navigator.geolocation",
    "navigator.locks",
    "navigator.mediaCapabilities",
    "navigator.mediaSession",
    "navigator.mimeTypes",
    "navigator.mimeTypes.0",
    "navigator.mimeTypes.1",
    "navigator.permissions",
    "navigator.plugins",
    "navigator.plugins.0",
    "navigator.plugins.1",
    "navigator.plugins.2",
    "navigator.plugins.3",
    "navigator.plugins.4",
    "navigator.storage",
    "navigator.userActivation",
    "performance",
    "performance.navigation",
    "performance.timing",
    "personalbar",
    "screen",
    "screen.orientation",
    "scrollbars",
    "sessionStorage",
    "speechSynthesis",
    "statusbar",
    "toolbar",
];

/// Runs no script, as no script has changed the attributes of the realm.
fn find(name: &'static str, vm: &Vm, realm: Gc<Realm>) -> Option<Gc<Object>> {
    if name == WINDOW_PROXY {
        return Some(realm.global_environment().global_this_value());
    }
    let is_realm_to_compare_with = !wrapper_world_of(vm, realm).is_main_world();
    if is_realm_to_compare_with && is_storage_that_page_has_not_asked_for(name, realm) {
        return None;
    }
    let mut object = realm.global_object();
    for attribute in name.split('.') {
        let value = object.get(vm, &PropertyKey::from_utf8(attribute)).ok()?;
        object = value.is_object().then(|| value.as_object())?;
    }
    // NB: It gets properties without the steps of a script that adds one, which do this.
    preserve_wrapper_and_allow_cached_additions(vm, object);
    Some(object)
}

/// Asking for it would have the browser process send all that is in it.
fn is_storage_that_page_has_not_asked_for(name: &str, realm: Gc<Realm>) -> bool {
    let storage_type = match name {
        "localStorage" => StorageType::Local,
        "sessionStorage" => StorageType::Session,
        _ => return false,
    };
    let document = window_of(realm).associated_document();
    document.storage_holder(storage_type).is_none()
}

fn find_of_scripts(name: &'static str, realm: Gc<Realm>, object: Gc<Object>) -> Option<Gc<Object>> {
    if name == WINDOW_PROXY {
        return Some(realm.global_environment().global_this_value());
    }
    let implementation = implementation_of(object).expect("LibWeb implements it");
    let start = implementation.as_non_null().cast();
    // SAFETY: The implementation is live, and it is a wrappable of C++ or the cell of an interface.
    unsafe {
        match is_cpp_cell(implementation) || nodes::as_node(implementation).is_some() {
            true => main_world_wrapper(start),
            false => ReferenceToWrapper::of_interface_cell(InterfaceCell::from_raw(start.as_ptr()))
                .map(ReferenceToWrapper::object),
        }
    }
}

fn objects(page: &PageWriter<'_>) -> impl Iterator<Item = Gc<Object>> {
    let objects = NAMES.iter().filter_map(|name| find(name, page.vm, page.new_realm));
    objects.filter(|&object| implementation_of(object).is_some())
}

pub(super) fn implementations(page: &PageWriter<'_>) -> impl Iterator<Item = Gc<CellHeader>> {
    objects(page).filter_map(implementation_of)
}

pub(super) fn name_of_implementation(page: &PageWriter<'_>, implementation: Gc<CellHeader>) -> Option<&'static str> {
    let is_its_name = |name: &&&'static str| {
        let object = find(name, page.vm, page.new_realm);
        object.and_then(implementation_of) == Some(implementation)
    };
    NAMES.iter().find(is_its_name).copied()
}

/// Those that are event targets, without the document, which has its listeners as a node.
pub(super) fn event_targets(page: &PageWriter<'_>) -> impl Iterator<Item = CppEventTarget> {
    objects(page).filter_map(event_target_of)
}

pub(super) fn find_event_target(page: &PageLoader<'_>, name: &str) -> Option<CppEventTarget> {
    let name = NAMES.iter().find(|own| **own == name)?;
    event_target_of(find(name, page.vm, page.realm)?)
}

/// The EventTarget that an object of an interface owns whose wrapper this is.
fn event_target_of(wrapper: Gc<Object>) -> Option<CppEventTarget> {
    host_data_of(&wrapper)?;
    // SAFETY: The wrapper of such an object has the EventTarget as its wrappable, and keeps it alive.
    wrappable_of(&wrapper).map(|event_target| unsafe { CppEventTarget::from_raw(event_target.as_ptr()) })
}
