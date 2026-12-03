/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Service Workers, https://w3c.github.io/ServiceWorker/

pub(crate) mod cache;
pub(crate) mod cache_storage;
#[allow(
    clippy::module_inception,
    reason = "the module mirrors the ServiceWorker interface file"
)]
pub(crate) mod service_worker;
pub(crate) mod service_worker_container;
pub(crate) mod service_worker_global_scope;
pub(crate) mod service_worker_registration;
