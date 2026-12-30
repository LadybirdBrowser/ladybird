/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The creation of WebGL contexts, and the C ABI that loses and restores the contexts of a thread.

use libjs_rust::api::Vm;

use super::context_loss::{
    fire_webgl_context_event, lose_context_of_canvas, lose_contexts_of_this_thread, register_context,
    restore_contexts_of_this_thread,
};
use super::host::{ContextCreation, RemoteContext};
use super::proxy::recorder::Proxy;
use super::state::{
    ContextParameters, ContextRef, ContextState, RenderingContext, WebGL1, WebGL2, WebGLVersion,
    drawing_buffer_dimension,
};
use super::web_gl_rendering_context_base::WebGLContextAttributes;
use crate::bindings::interface::allocate;
use crate::canvas_2d::canvas::Canvas;

pub(super) fn create_remote_context(
    canvas: Canvas,
    webgl2: bool,
    context_attributes: &WebGLContextAttributes,
) -> Option<(RemoteContext, Vec<Vec<u8>>)> {
    let size = canvas.bitmap_size();
    let creation = ContextCreation {
        webgl2,
        size: libgfx_rust::IntSize {
            width: drawing_buffer_dimension(size.width),
            height: drawing_buffer_dimension(size.height),
        },
        alpha: context_attributes.alpha,
        premultiplied_alpha: context_attributes.premultiplied_alpha,
        depth: context_attributes.depth,
        stencil: context_attributes.stencil,
        antialias: context_attributes.antialias,
    };
    let connection = canvas.compositor_connection()?;
    RemoteContext::create(connection, &creation)
}

/// Creates the WebGL context of the version for the canvas, or fires a "webglcontextcreationerror" event at the canvas
/// and returns None if the context cannot be created.
pub(crate) fn create_context(
    vm: &Vm,
    canvas: Canvas,
    version: WebGLVersion,
    context_attributes: WebGLContextAttributes,
) -> Option<ContextRef> {
    // NB: The context is of the relevant realm of its canvas.
    let realm = canvas.relevant_realm().expect("the canvas has a relevant realm");
    let created = create_remote_context(canvas, version == WebGLVersion::WebGL2, &context_attributes)
        .map(|(remote_context, extensions)| (Proxy::new(remote_context), extensions))
        .filter(|(proxy, _)| !proxy.is_lost());
    let Some((proxy, supported_opengl_extensions)) = created else {
        // https://www.khronos.org/registry/webgl/specs/latest/1.0/#fire-a-webgl-context-creation-error
        // 1. Fire a WebGL context event named "webglcontextcreationerror" at canvas, optionally with its statusMessage attribute set to a platform dependent string about the nature of the failure.
        fire_webgl_context_event(vm, canvas, "webglcontextcreationerror");
        return None;
    };
    let parameters = ContextParameters {
        proxy,
        version,
        realm,
        canvas,
        context_attributes,
        supported_opengl_extensions,
    };
    // NB: The display list must be re-recorded so its DrawCanvas command refers to the new remote context's
    //     canvas id. Content updates alone don't invalidate the display list, so do it here.
    canvas.did_create_backing_storage();
    let context = match version {
        WebGLVersion::WebGL1 => ContextRef::WebGL1(allocate(vm, |defer_gc| {
            RenderingContext::<WebGL1>::new(defer_gc, ContextState::new(defer_gc, parameters))
        })),
        WebGLVersion::WebGL2 => ContextRef::WebGL2(allocate(vm, |defer_gc| {
            RenderingContext::<WebGL2>::new(defer_gc, ContextState::new(defer_gc, parameters))
        })),
    };
    context.state().set_context_ref(context);
    context.state().count_drawing_buffer(canvas.bitmap_size());
    register_context(vm, context);
    Some(context)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_webgl_lose_contexts_of_this_thread() {
    let vm = Vm::of_this_thread();
    lose_contexts_of_this_thread(vm);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_webgl_lose_context_of_canvas(canvas_id: u64) {
    lose_context_of_canvas(canvas_id);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_webgl_restore_contexts_of_this_thread() {
    let vm = Vm::of_this_thread();
    restore_contexts_of_this_thread(vm);
}
