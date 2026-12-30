/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Intersection Observer, https://w3c.github.io/IntersectionObserver/
//!
//! An IntersectionObserver holds its observation targets, each with the previous threshold index and the previous
//! is-intersecting flag of its registration, and references them weakly. The document that an observer is registered
//! with keeps the list of its intersection observers in a cell that it holds, see document_intersection_observers,
//! and each target holds the observers that observe it, see element_registrations, which keeps them alive for as long
//! as it is. The geometry of the root and the targets comes from layout through a hook of the C++ code, once for each
//! observer in each rendering update.

pub(crate) mod document_intersection_observers;
mod element_registrations;
#[allow(
    clippy::module_inception,
    reason = "the module mirrors the specification's IntersectionObserver interface, which the crate module is named after"
)]
pub(crate) mod intersection_observer;
pub(crate) mod intersection_observer_entry;
pub(crate) mod observers_of_documents;
