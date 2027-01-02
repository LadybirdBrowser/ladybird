/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// A guard that keeps the heap from collecting garbage while it lives. Code that is lent one can keep the addresses of
/// cells where the collector doesn't look for them.
///
/// NB: The Rust GC lints (Meta/RustLints) find such guards by this trait.
///
/// # Safety
///
/// Nothing may be collected while a value of the type lives.
pub unsafe trait DefersCollections {}
