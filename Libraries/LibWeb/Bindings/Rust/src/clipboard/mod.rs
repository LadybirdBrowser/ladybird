/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[allow(clippy::module_inception, reason = "the module mirrors the Clipboard interface file")]
pub(crate) mod clipboard;
pub(crate) mod clipboard_actions;
pub(crate) mod clipboard_event;
pub(crate) mod clipboard_item;
pub(crate) mod system_clipboard;
