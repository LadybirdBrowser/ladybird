/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The interfaces that tests reach through window.internals.

pub(crate) mod byte_stream;
mod input;
pub(crate) mod internal_animation_timeline;
pub(crate) mod internal_gamepad;
#[allow(clippy::module_inception, reason = "the module mirrors the Internals interface file")]
pub(crate) mod internals;
mod session_history;
pub(crate) mod web_ui;
