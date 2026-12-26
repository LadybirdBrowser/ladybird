/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HostEnqueueFinalizationRegistryCleanupJob,
//! https://html.spec.whatwg.org/multipage/webappapis.html#hostenqueuefinalizationregistrycleanupjob, which the VM of
//! every agent calls.

use libjs_rust::api::{FinalizationRegistry, Gc, Value, Vm, get_function_realm};

use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{report_an_exception_to_global_object, with_temporary_execution_context};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::html::environments::{clean_up_after_running_script, prepare_to_run_script};

// https://html.spec.whatwg.org/multipage/webappapis.html#hostenqueuefinalizationregistrycleanupjob
pub(crate) fn host_enqueue_finalization_registry_cleanup_job(vm: &Vm, finalization_registry: Gc<FinalizationRegistry>) {
    // 1. Let global be finalizationRegistry.[[Realm]]'s global object.
    let global = finalization_registry.realm().global_object();

    // 2. Queue a global task on the JavaScript engine task source given global to perform the following steps:
    queue_a_global_task(
        vm,
        global,
        TaskSource::JavaScriptEngine,
        finalization_registry,
        perform_finalization_registry_cleanup,
    );
}

/// The steps of the task that HostEnqueueFinalizationRegistryCleanupJob queues.
/// https://html.spec.whatwg.org/multipage/webappapis.html#hostenqueuefinalizationregistrycleanupjob
fn perform_finalization_registry_cleanup(vm: &Vm, finalization_registry: Gc<FinalizationRegistry>) {
    let registry_realm = finalization_registry.realm();

    // 1. Let entry be finalizationRegistry.[[CleanupCallback]].[[Callback]].[[Realm]]'s environment settings object.
    // AD-HOC: The spec assumes [[Callback]] has a [[Realm]] internal slot, but Proxy and BoundFunction exotic objects do
    //         not. Use GetFunctionRealm to unwrap these exotic objects, falling back to the FinalizationRegistry's own
    //         realm on failure.
    //         Spec issue: https://github.com/whatwg/html/issues/12326
    with_temporary_execution_context(registry_realm, || {
        let callback = finalization_registry.cleanup_callback().callback();
        let realm = get_function_realm(vm, callback).unwrap_or(registry_realm);
        let entry = settings_object_of_realm(vm, realm);

        // 2. Prepare to run script with entry.
        prepare_to_run_script(vm, &entry);

        // 3. Let result be the result of performing CleanupFinalizationRegistry(finalizationRegistry).
        let result = finalization_registry.cleanup(vm, None);

        // 4. Clean up after running script with entry.
        clean_up_after_running_script(vm, &entry);

        // 5. If result is an abrupt completion, then report the exception given by result.[[Value]] for global.
        if let Err(exception) = result {
            let exception: Value = exception.value();
            report_an_exception_to_global_object(registry_realm, exception);
        }
    });
}
