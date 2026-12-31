/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Selection, and the caret movements that change it.

pub mod caret_navigation;
pub(crate) mod changes;
pub mod core;
pub mod modifier;
pub(crate) mod user_selection;
