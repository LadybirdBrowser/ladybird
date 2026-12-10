/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/canvas.html#offscreencanvasrenderingcontext2d

use super::offscreen_canvas::OffscreenCanvas;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::canvas_2d::context::{Offscreen, RenderingContext2D};

pub(crate) type OffscreenCanvasRenderingContext2D = RenderingContext2D<Offscreen>;

impl RenderingContext2D<Offscreen> {
    /// https://html.spec.whatwg.org/multipage/canvas.html#offscreencontext2d-canvas
    pub(crate) fn canvas(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<OffscreenCanvas>> {
        Ok(self.canvas_handle().offscreen_canvas())
    }
}
