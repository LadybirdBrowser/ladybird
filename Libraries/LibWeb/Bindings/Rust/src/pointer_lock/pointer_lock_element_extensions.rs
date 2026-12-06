/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The extensions of Pointer Lock to the Element interface,
//! https://w3c.github.io/pointerlock/#extensions-to-the-element-interface

/// https://w3c.github.io/pointerlock/#dom-pointerlockoptions
pub(crate) struct PointerLockOptions {
    pub(crate) unadjusted_movement: bool,
}
