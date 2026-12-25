/*
 * Copyright (c) 2022, Ben Abraham <ben.d.abraham@gmail.com>
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2024, Tim Ledbetter <timledbetter@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The algorithms of the environment settings object of a WorkerGlobalScope, https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers

use liburl_rust::Url;
use liburl_rust::origin::Origin;
use libweb_rust::html::environments::WorkerEnvironmentSettingsObjectAlgorithms;
use libwebcommon_rust::high_resolution_time::clocks::coarsen_time;

use crate::html::worker_global_scope::WorkerGlobalScope;

/// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:api-base-url
pub(crate) fn api_base_url(worker_global_scope: &WorkerGlobalScope) -> Url {
    // Return worker global scope's url.
    worker_global_scope.url()
}

/// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:concept-settings-object-origin-2
pub(crate) fn origin(algorithms: &WorkerEnvironmentSettingsObjectAlgorithms) -> Origin {
    // Return origin.
    algorithms.origin.clone()
}

/// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:concept-settings-object-has-cross-site-ancestor
pub(crate) fn has_cross_site_ancestor(
    worker_global_scope: &WorkerGlobalScope,
    algorithms: &WorkerEnvironmentSettingsObjectAlgorithms,
) -> bool {
    // 1. If outside settings's has cross-site ancestor is true, then return true.
    if algorithms.outside_settings_has_cross_site_ancestor {
        return true;
    }

    // 2. If worker global scope's url's scheme is "data", then return true.
    if worker_global_scope.url().scheme() == "data" {
        return true;
    }

    // 3. Return false.
    false
}

/// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:concept-settings-object-cross-origin-isolated-capability
pub(crate) fn cross_origin_isolated_capability(worker_global_scope: &WorkerGlobalScope) -> bool {
    // Return worker global scope's cross-origin isolated capability.
    worker_global_scope.cross_origin_isolated_capability()
}

/// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:concept-settings-object-time-origin
pub(crate) fn time_origin(
    worker_global_scope: &WorkerGlobalScope,
    algorithms: &WorkerEnvironmentSettingsObjectAlgorithms,
) -> f64 {
    // Return the result of coarsening unsafeWorkerCreationTime with worker global scope's cross-origin isolated
    // capability.
    coarsen_time(
        algorithms.unsafe_worker_creation_time,
        cross_origin_isolated_capability(worker_global_scope),
    )
}
