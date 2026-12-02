/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Resize Observer, https://drafts.csswg.org/resize-observer-1/
//!
//! A ResizeObserver holds its observations, which are plain Rust values that reference their targets weakly. The
//! document keeps the list of its resize observers, [[resizeObservers]], in a cell that it holds, see
//! document_resize_observers, and each target holds the observers that observe it, see element_registrations, which
//! keeps them alive for as long as it is. The box sizes and the content rect of a target come from layout through
//! hooks of the C++ code.

pub(crate) mod document_resize_observers;
mod element_registrations;
pub(crate) mod resize_observation;
#[allow(
    clippy::module_inception,
    reason = "the module mirrors the specification's ResizeObserver interface, which the crate module is named after"
)]
pub(crate) mod resize_observer;
pub(crate) mod resize_observer_entry;
pub(crate) mod resize_observer_size;
