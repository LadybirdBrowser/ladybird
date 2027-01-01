/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Creates the 2D context of a canvas.

use libgfx_rust::IntSize;
use libjs_rust::api::Vm;

use super::canvas::Canvas;
use super::context::{ContextParameters, ContextState, Offscreen, OnScreen, RenderingContext2D};
use super::context_loss::{ContextRef, register_context};
use crate::bindings::interface::{Ref, allocate};
use crate::html::canvas_rendering_context2d_settings::CanvasRenderingContext2DSettings;

/// Creates the CanvasRenderingContext2D of a canvas element, whose bitmap has the size.
pub(crate) fn create_on_screen_context(
    vm: &Vm,
    canvas: Canvas,
    context_attributes: CanvasRenderingContext2DSettings,
    size: IntSize,
) -> Ref<RenderingContext2D<OnScreen>> {
    let parameters = ContextParameters {
        canvas,
        context_attributes,
        size,
    };
    let context = allocate(vm, |defer_gc| {
        RenderingContext2D::<OnScreen>::new(defer_gc, ContextState::new(defer_gc, parameters))
    });
    register_context(vm, ContextRef::OnScreen(context));
    context
}

/// Creates the OffscreenCanvasRenderingContext2D of an OffscreenCanvas, whose bitmap has the size.
pub(crate) fn create_offscreen_context(
    vm: &Vm,
    canvas: Canvas,
    context_attributes: CanvasRenderingContext2DSettings,
    size: IntSize,
) -> Ref<RenderingContext2D<Offscreen>> {
    let parameters = ContextParameters {
        canvas,
        context_attributes,
        size,
    };
    let context = allocate(vm, |defer_gc| {
        RenderingContext2D::<Offscreen>::new(defer_gc, ContextState::new(defer_gc, parameters))
    });
    register_context(vm, ContextRef::Offscreen(context));
    context
}
