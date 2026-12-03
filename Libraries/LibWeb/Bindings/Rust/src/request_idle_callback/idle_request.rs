/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://w3c.github.io/requestidlecallback/#the-requestidlecallback-method

/// https://w3c.github.io/requestidlecallback/#dom-idlerequestoptions
pub(crate) struct IdleRequestOptions {
    pub(crate) timeout: Option<u32>,
}
