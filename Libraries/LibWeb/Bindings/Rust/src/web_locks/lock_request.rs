/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, Realm, Trace, Vm};

use crate::bindings::callback::PromiseCallbackFunction;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::Ref;
use crate::bindings::world::StoredPromise;
use crate::dom::abort_signal::AbortSignal;
use crate::web_locks::abstract_operations::queue_web_locks_task;
use crate::web_locks::agent::{self, LockRequestId};
use crate::web_locks::lock_manager::LockMode;

// https://w3c.github.io/web-locks/#lock-request
// NB: The request's manager, in the browser process, has the request under its id and the id of its environment.
#[derive(Trace)]
pub(crate) struct LockRequest {
    #[gc(untraced)]
    pub(crate) id: LockRequestId,
    /// The client, which also determines the manager.
    pub(crate) environment: CppEnvironmentSettingsObject,
    /// The realm of the LockManager object that the request came from, which the objects for the request are made in.
    pub(crate) realm: Gc<Realm>,
    #[gc(untraced)]
    pub(crate) name: Utf16String,
    #[gc(untraced)]
    pub(crate) mode: LockMode,
    pub(crate) callback: PromiseCallbackFunction,
    pub(crate) promise: StoredPromise,
    pub(crate) signal: Option<Ref<AbortSignal>>,
    pub(crate) abort_algorithm_id: Cell<Option<u64>>,
}

pub(crate) static LOCK_REQUEST_CLASS: EmbedderClass<LockRequest> = EmbedderClass::new("LockRequest");

impl EmbedderValue for LockRequest {
    const CLASS: &'static EmbedderClass<Self> = &LOCK_REQUEST_CLASS;
}

pub(crate) type LockRequestRef = Gc<EmbedderCell<LockRequest>>;

impl LockRequest {
    // https://w3c.github.io/web-locks/#abort-the-request
    pub(crate) fn abort_request(this: LockRequestRef, vm: &Vm) {
        // 1. Assert: these steps are running on the lock task queue.

        // 2. Let manager be request’s manager.
        // 3. Let name be request’s name.
        // 4. Let queueMap be manager’s lock request queue map.
        // 5. Let queue be the result of getting the lock request queue from queueMap for name.
        // 6. Remove request from queue.
        // 7. Process the lock request queue queue.
        // NB: The browser process does these steps.
        agent::abort_request(vm, this);
    }

    // https://w3c.github.io/web-locks/#signal-to-abort-the-request
    pub(crate) fn signal_to_abort_request(this: LockRequestRef, vm: &Vm, signal: &AbortSignal) {
        // 1. Enqueue the steps to abort the request request to the lock task queue.
        queue_web_locks_task(vm, this.realm, this, |vm, request| {
            Self::abort_request(request, vm);
        });

        // 2. Reject request’s promise with signal’s abort reason.
        this.promise.reject(vm, signal.reason());
    }
}
