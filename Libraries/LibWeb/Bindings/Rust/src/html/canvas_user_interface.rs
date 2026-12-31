/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/canvas.html#canvasuserinterface

use libgfx_rust::path::Path;

use super::canvas_draw_path::path_of;
use super::path2d::Path2D;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::canvas_2d::context::{OnScreen, RenderingContext2D};

impl RenderingContext2D<OnScreen> {
    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-drawfocusifneeded
    pub(crate) fn draw_focus_if_needed(&self, _: &BrandedCallContext<'_>, element: CppInterface) -> WebIdlResult<()> {
        // NB: The draw reads the current default path where it is: nothing it does changes the path.
        let path = self.path();
        self.draw_focus_if_needed_internal(&path, &element);
        Ok(())
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-drawfocusifneeded-path-element
    pub(crate) fn draw_focus_if_needed_path2d(
        &self,
        _: &BrandedCallContext<'_>,
        path: Ref<Path2D>,
        element: CppInterface,
    ) -> WebIdlResult<()> {
        self.draw_focus_if_needed_internal(path_of(&path), &element);
        Ok(())
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#draw-focus-if-needed
    fn draw_focus_if_needed_internal(&self, path: &Path, element: &CppInterface) {
        // 1. If element is not focused or is not a descendant of context's canvas element, then return.
        if !self.canvas_handle().has_focused_descendant(element) {
            return;
        }

        // 2. Draw a focus ring of the appropriate style along path, following platform conventions.
        self.stroke_focus_ring(path);

        // FIXME: 3. Inform the user that the focus is at the location given by the intended path.
    }
}
