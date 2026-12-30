/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub(crate) mod document_view_transitions;
mod services;
#[allow(
    clippy::module_inception,
    reason = "the module mirrors the specification's ViewTransition interface, which the crate module is named after"
)]
pub(crate) mod view_transition;
pub(crate) mod view_transition_type_set;
