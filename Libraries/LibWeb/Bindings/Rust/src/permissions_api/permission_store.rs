/*
 * Copyright (c) 2026, Niccolo Antonelli-Dziri <niccolo.antonelli-dziri@protonmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The permission store, https://w3c.github.io/permissions/#dfn-permission-store

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use ak::{Span, Utf16String};
use libjs_rust::api::{EmbedderCell, GcWeak, MarkedVec, Trace, Vm};
use liburl_rust::origin::Origin;

use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Ref, Wrapped};
use crate::permissions::permissions::PermissionName;
use crate::permissions_api::permission_status::{PermissionState, PermissionStatus};

unsafe extern "C" {
    /// Has the UI process tell this process the states of the site of the settings object.
    fn web_permissions_api_request_snapshot(settings_object: *mut c_void);
}

/// The states of permissions, by permission name.
type StatesByName<T> = [T; 4];

/// Web::Permissions::PermissionSnapshotEntry, with its origin serialized.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiPermissionSnapshotEntry<'a> {
    top_level_origin: Span<'a, u8>,
    name: PermissionName,
    state: PermissionState,
}

/// Web::Permissions::PermissionSnapshot, with its origins serialized.
#[repr(C)]
pub struct FfiPermissionSnapshot<'a> {
    revision: u64,
    origins: Span<'a, Span<'a, u8>>,
    entries: Span<'a, FfiPermissionSnapshotEntry<'a>>,
    defaults: StatesByName<PermissionState>,
}

// https://w3c.github.io/permissions/#dfn-permission-store-entry
#[derive(Clone, Trace)]
pub(crate) struct PermissionStoreEntry {
    #[gc(untraced)]
    pub(crate) name: PermissionName,
    // https://w3c.github.io/permissions/#dfn-permission-key
    #[gc(untraced)]
    pub(crate) permission_key: Origin,
    #[gc(untraced)]
    pub(crate) state: PermissionState,
}

struct CachedSite {
    revision: u64,
    states: StatesByName<Option<PermissionState>>,
}

// https://w3c.github.io/permissions/#dfn-permission-store
// NB: The decisions are the process's and any thread may read them. The statuses that show them are cells, so each agent
//     keeps its own.
// FIXME: This should be stored at the user-agent level (IPC to the browser process)
struct PermissionStore {
    entries: Vec<PermissionStoreEntry>,

    // The UI process owns the user agent's permission decisions. It tells this process the states of the sites it
    // shows: the first time the process reads one, through the page reading it, and again whenever one changes. Of
    // each site, the newest state wins.
    sites: BTreeMap<String, CachedSite>,
    defaults_revision: Option<u64>,
    defaults: StatesByName<PermissionState>,
}

static PERMISSION_STORE: Mutex<PermissionStore> = Mutex::new(PermissionStore {
    entries: Vec::new(),
    sites: BTreeMap::new(),
    defaults_revision: None,
    defaults: [PermissionState::Prompt; 4],
});

fn permission_store() -> MutexGuard<'static, PermissionStore> {
    PERMISSION_STORE.lock().unwrap_or_else(PoisonError::into_inner)
}

// https://w3c.github.io/permissions/#dfn-permission-key-comparison-algorithm
fn permission_key_comparison_algorithm(key1: &Origin, key2: &Origin) -> bool {
    // 1. Return key1 is same origin with key2.
    key1.is_same_origin(key2)
}

fn permission_key_is_equal_to(key1: &Origin, key2: &Origin) -> bool {
    // FIXME: 1. If key1 is not of descriptor's permission key type or key2 is not of descriptor's permission key type, return false.

    // 2. Return the result of running the permission key comparison algorithm for the feature named by descriptor's name, passing key1 and key2.
    permission_key_comparison_algorithm(key1, key2)
}

// https://w3c.github.io/permissions/#dfn-permission-key-generation-algorithm
pub(crate) fn permission_key_generation_algorithm(settings: &CppEnvironmentSettingsObject) -> Origin {
    // Takes an origin origin and an origin embedded origin, and returns a new permission key.
    // If unspecified, this defaults to the default permission key generation algorithm.
    // A feature that specifies a custom permission key generation algorithm MUST also specify a permission key comparison algorithm.

    // 1. Return origin.
    // NB: The origin is settings's top-level origin, and the embedded origin, which goes unused, is settings's origin.
    settings
        .top_level_origin()
        .expect("the settings object that reads a permission has a top-level origin")

    // Note: Permission Delegation
    // Most powerful features grant permission to the top-level origin and delegate access to the requesting document via Permissions Policy.
    // This is known as permission delegation.
}

// https://w3c.github.io/permissions/#dfn-get-a-permission-store-entry
pub(crate) fn get_permission_store_entry(name: PermissionName, key: &Origin) -> Option<PermissionStoreEntry> {
    // 1. If the user agent's permission store contains an entry whose descriptor is descriptor, and whose key is equal to key given descriptor, return that entry.
    // 2. Return null.
    permission_store()
        .entries
        .iter()
        .find(|entry| entry.name == name && permission_key_is_equal_to(&entry.permission_key, key))
        .cloned()
}

// https://w3c.github.io/permissions/#dfn-set-a-permission-store-entry
pub(crate) fn set_permission_store_entry(new_entry: PermissionStoreEntry) {
    // 1. Let newEntry be a new permission store entry whose descriptor is descriptor, and whose key is key, and whose state is state.
    // NB: The caller made it.

    // 2. If the user agent's permission store contains an entry whose descriptor is descriptor, and whose key is equal to key given descriptor, replace that entry with newEntry and abort these steps.
    let mut store = permission_store();
    if let Some(entry) = store.entries.iter_mut().find(|entry| {
        entry.name == new_entry.name && permission_key_is_equal_to(&entry.permission_key, &new_entry.permission_key)
    }) {
        *entry = new_entry;
        return;
    }

    // 3. Append newEntry to the user agent's permission store.
    store.entries.push(new_entry);
}

/// The state that the UI process gives the permission for the key, which is the permission key of the settings object.
pub(crate) fn state_for(
    name: PermissionName,
    key: &Origin,
    settings: &CppEnvironmentSettingsObject,
) -> PermissionState {
    if key.is_opaque() {
        return permission_store().defaults[name as usize];
    }

    let site = key.serialize();
    let is_cached = permission_store().sites.contains_key(&site);
    if !is_cached {
        // No status has seen this site's state yet, so there's nothing to tell them about.
        // SAFETY: The settings object is live.
        unsafe { web_permissions_api_request_snapshot(settings.as_ptr()) };
    }

    let store = permission_store();
    store
        .sites
        .get(&site)
        .and_then(|site| site.states[name as usize])
        .unwrap_or(store.defaults[name as usize])
}

/// The sites this process holds decisions for.
pub(crate) fn cached_origins_for_testing() -> Vec<Utf16String> {
    permission_store()
        .sites
        .iter()
        .filter(|(_, site)| site.states.iter().any(Option::is_some))
        .map(|(origin, _)| Utf16String::from_utf8(origin))
        .collect()
}

/// Returns whether the snapshot changed the store.
pub(crate) fn store_snapshot(snapshot: &FfiPermissionSnapshot<'_>) -> bool {
    let store = &mut *permission_store();
    let mut changed = false;

    if store
        .defaults_revision
        .is_none_or(|revision| snapshot.revision > revision)
    {
        store.defaults_revision = Some(snapshot.revision);
        store.defaults = snapshot.defaults;
        changed = true;
    }

    for origin in snapshot.origins.as_slice() {
        let key = str::from_utf8(origin.as_slice()).expect("C++ serializes an origin as UTF-8");
        if store
            .sites
            .get(key)
            .is_some_and(|cached| snapshot.revision <= cached.revision)
        {
            continue;
        }

        let mut states = [None; 4];
        for entry in snapshot.entries.as_slice() {
            if entry.top_level_origin.as_slice() == origin.as_slice() {
                states[entry.name as usize] = Some(entry.state);
            }
        }
        let revision = snapshot.revision;
        store.sites.insert(key.to_owned(), CachedSite { revision, states });
        changed = true;
    }

    changed
}

/// Stores the snapshot and updates the statuses of the calling agent. Another agent gets the same snapshot from its own
/// connection to the UI process, and the revision tells it that it has more to do than this store. Returns whether the
/// statuses heard of a change.
pub(crate) fn apply_snapshot(vm: &Vm, snapshot: &FfiPermissionSnapshot<'_>) -> bool {
    let store_changed = store_snapshot(snapshot);
    update_statuses_of_this_agent(vm, snapshot.revision, store_changed)
}

thread_local! {
    static PERMISSION_STATUSES: RefCell<Vec<GcWeak<EmbedderCell<Wrapped<PermissionStatus>>>>> =
        const { RefCell::new(Vec::new()) };

    // The newest snapshot that the statuses of this agent have seen.
    static REVISION: Cell<Option<u64>> = const { Cell::new(None) };
}

pub(crate) fn register_status(vm: &Vm, status: Ref<PermissionStatus>) {
    PERMISSION_STATUSES.with_borrow_mut(|statuses| {
        // Pruning only when the vector would grow, and leaving it at most half full, keeps a registration amortized
        // constant time.
        if statuses.len() == statuses.capacity() {
            statuses.retain(|status| status.get().is_some());
            statuses.reserve(statuses.len());
        }
        statuses.push(GcWeak::new(vm.heap(), status));
    });
}

/// Reads the state of every status of the thread's agent again from the permission store, once the store has applied
/// the snapshot of the revision. Returns whether the statuses heard of a change.
fn update_statuses_of_this_agent(vm: &Vm, revision: u64, store_changed: bool) -> bool {
    // NB: The agent that got here first made the change, and the others still have to hear of it. An agent has heard of a
    //     revision only once its statuses have, which is not the case for one that it fetched without telling them.
    let is_unseen = REVISION.get().is_none_or(|seen| revision > seen);
    if is_unseen {
        REVISION.set(Some(revision));
    }
    if !store_changed && !is_unseen {
        return false;
    }

    // NB: Updating a status allocates, and a collection then could clear another status's weak reference, so every
    //     live status is rooted first.
    let statuses = MarkedVec::new(vm);
    PERMISSION_STATUSES.with_borrow_mut(|weak_statuses| {
        weak_statuses.retain(|status| status.get().is_some());
        for status in weak_statuses.iter().filter_map(GcWeak::get) {
            statuses.push(status);
        }
    });
    for status in statuses.values().iter() {
        PermissionStatus::update_from_store(*status, vm);
    }
    true
}

/// For an agent that goes away, whose statuses have to go with its heap.
pub(crate) fn forget_statuses_of_this_agent() {
    PERMISSION_STATUSES.with_borrow_mut(Vec::clear);
    REVISION.set(None);
}
