/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Ref, Wrappable, allocate, with_temporary_execution_context_and_callbacks};
use crate::bindings::world::{self, BrandedCallContext, PromiseSteps, StoredPromise};
use crate::web_locks::abstract_operations::queue_web_locks_task;
use crate::web_locks::agent::{self, LockRequestId};
use crate::web_locks::lock_manager::LockMode;

#[derive(Trace)]
pub(crate) struct Lock {
    lock: LockDataRef,
}

impl Wrappable for Lock {}

impl Lock {
    pub(crate) fn create(vm: &Vm, lock: LockDataRef) -> Ref<Self> {
        allocate(vm, |_| Self { lock })
    }

    // https://w3c.github.io/web-locks/#dom-lock-name
    pub(crate) fn name(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The name getter’s steps are to return the associated lock’s name.
        Ok(self.lock.name.clone())
    }

    // https://w3c.github.io/web-locks/#dom-lock-mode
    pub(crate) fn mode(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<LockMode> {
        // The mode getter’s steps are to return the associated lock’s mode.
        Ok(self.lock.mode)
    }
}

// https://w3c.github.io/web-locks/#lock
// NB: The lock's manager, in the browser process, has the lock under its id and the id of its environment.
#[derive(Trace)]
pub(crate) struct LockData {
    #[gc(untraced)]
    pub(crate) id: LockRequestId,
    /// The client, which also determines the manager.
    pub(crate) environment: CppEnvironmentSettingsObject,
    /// The realm of the LockManager object that the lock's request came from.
    pub(crate) realm: Gc<Realm>,
    #[gc(untraced)]
    pub(crate) name: Utf16String,
    #[gc(untraced)]
    pub(crate) mode: LockMode,
    pub(crate) released_promise: StoredPromise,
    pub(crate) waiting_promise: StoredPromise,
    /// Whether the browser process was told to release the lock. It answers that even if the client goes away meanwhile.
    #[gc(untraced)]
    pub(crate) is_being_released: Cell<bool>,
}

pub(crate) static LOCK_DATA_CLASS: EmbedderClass<LockData> = EmbedderClass::new("LockData");

impl EmbedderValue for LockData {
    const CLASS: &'static EmbedderClass<Self> = &LOCK_DATA_CLASS;
}

pub(crate) type LockDataRef = Gc<EmbedderCell<LockData>>;

impl LockData {
    // https://w3c.github.io/web-locks/#release-the-lock
    pub(crate) fn release_lock(vm: &Vm, this: LockDataRef) {
        // 1. Assert: these steps are running on the lock task queue.

        // 2. Let manager be lock’s manager.
        // 3. Let queueMap be manager’s lock request queue map.
        // 4. Let name be lock’s resource name.
        // 5. Let queue be the result of getting the lock request queue from queueMap for name.
        // 6. Remove lock from the manager’s held lock set.
        // 7. Process the lock request queue queue.
        // NB: The browser process does these steps, and then tells the agent so.
        agent::release_lock(vm, this);
    }

    /// What follows the release of the lock. Until then another agent could still steal the lock, and a script that
    /// learns of the release could find the lock not available.
    pub(crate) fn lock_was_released(vm: &Vm, lock: LockDataRef) {
        with_temporary_execution_context_and_callbacks(lock.realm, || {
            // 2. Resolve lock’s released promise with lock’s waiting promise.
            lock.released_promise.resolve(vm, lock.waiting_promise);
        });
    }
}

/// When lock’s waiting promise settles, https://w3c.github.io/web-locks/#concept-lock
#[derive(Clone, Copy, Trace)]
pub(crate) struct WaitingPromiseSettled {
    pub(crate) lock: LockDataRef,
}

impl PromiseSteps for WaitingPromiseSettled {
    fn fulfilled<'p>(self, cx: &BrandedCallContext<'p>, _: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self { lock } = self;
        // When lock lock’s waiting promise settles (fulfills or rejects), enqueue the following steps on the lock task
        // queue:
        queue_web_locks_task(cx.vm(), lock.realm, lock, |vm, lock| {
            // 1. Release the lock lock.
            LockData::release_lock(vm, lock);

            // NB: lock_was_released() does step 2.
        });
        Ok(world::Value::UNDEFINED)
    }

    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        self.fulfilled(cx, reason)
    }
}
