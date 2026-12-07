/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/canvas.html#imagebitmaprenderingcontextsettings

/// https://html.spec.whatwg.org/multipage/canvas.html#imagebitmaprenderingcontextsettings
#[derive(Clone, Copy, Debug)]
pub(crate) struct ImageBitmapRenderingContextSettings {
    pub(crate) alpha: bool,
}
