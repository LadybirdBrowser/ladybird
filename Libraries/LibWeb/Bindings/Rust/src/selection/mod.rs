/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Selection API, https://w3c.github.io/selection-api/

#[allow(
    clippy::module_inception,
    reason = "the module mirrors the specification's Selection interface, which the crate module is named after"
)]
pub(crate) mod selection;
