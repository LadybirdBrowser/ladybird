/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a WebGL context asks of the rest of LibWeb, which is C++: its canvas and the sources of texture images.
//! Libraries/LibWeb/WebGL/WebGLRenderingContextBase.cpp defines these functions.

use core::ffi::c_void;
use core::ptr::NonNull;

use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{Gc, Realm};

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Ref, cell_into_abi};
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::canvas_2d::canvas::transport_for_settings_object;
use crate::compositor_connection::CompositorConnection;
use crate::html::offscreen_canvas::OffscreenCanvas;
use crate::web_gl::web_gl_rendering_context_base::HTMLCanvasElementOrOffscreenCanvas;

/// The sources of texture images whose frame LibWeb reads, in the order of the C++ enum of the same name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum TexImageSourceKind {
    HTMLImageElement,
    HTMLCanvasElement,
}

unsafe extern "C" {
    fn web_webgl_canvas_did_change_content(canvas_host: *mut c_void);
    fn web_webgl_canvas_did_create_backing_storage(canvas_host: *mut c_void);
    fn web_webgl_canvas_event_target(canvas_host: *mut c_void) -> *mut c_void;
    fn web_webgl_canvas_bitmap_size(canvas_host: *mut c_void, out_width: *mut i32, out_height: *mut i32);
    fn web_canvas_2d_canvas_relevant_settings_object(canvas_host: *mut c_void) -> *mut c_void;
    safe fn web_webgl_expose_experimental_interfaces() -> bool;
    fn web_webgl_texture_image_frame(source: *mut c_void, source_kind: TexImageSourceKind) -> *mut c_void;
    fn web_webgl_texture_canvas_2d_source(
        source: *mut c_void,
        source_kind: TexImageSourceKind,
        out_canvas_id: *mut u64,
    ) -> bool;
}

/// The canvas of a WebGL context: an HTMLCanvasElement, which is C++, or an OffscreenCanvas.
#[derive(Clone, Copy)]
pub(crate) enum Canvas {
    Element {
        /// The cell of the canvas, which the context keeps alive through a slot of its own.
        cell: NonNull<c_void>,
        /// The canvas as a Web::HTML::CanvasHost.
        host: NonNull<c_void>,
    },
    Offscreen(Ref<OffscreenCanvas>),
}

const _: () = assert!(size_of::<Canvas>() == 2 * size_of::<usize>());

// SAFETY (of every call below): The context that holds the canvas keeps its cell alive, and the host is the same
// object.
impl Canvas {
    /// The cell of the canvas, which the context keeps alive.
    pub(crate) fn cell(self) -> NonNull<c_void> {
        match self {
            Self::Element { cell, .. } => cell,
            Self::Offscreen(canvas) => NonNull::new(cell_into_abi(canvas)).expect("a cell is not null"),
        }
    }

    pub(crate) fn did_change_content(self) {
        match self {
            Self::Element { host, .. } => unsafe { web_webgl_canvas_did_change_content(host.as_ptr()) },
            Self::Offscreen(canvas) => OffscreenCanvas::did_change_canvas_content(canvas),
        }
    }

    pub(crate) fn did_create_backing_storage(self) {
        if let Self::Element { host, .. } = self {
            unsafe { web_webgl_canvas_did_create_backing_storage(host.as_ptr()) };
        }
    }

    pub(crate) fn event_target(self) -> CppEventTarget {
        match self {
            // SAFETY: The event target of a canvas is the canvas.
            Self::Element { host, .. } => unsafe {
                CppEventTarget::from_raw(web_webgl_canvas_event_target(host.as_ptr()))
            },
            Self::Offscreen(canvas) => canvas.event_target(),
        }
    }

    /// The relevant settings object of the canvas, which only finds its page.
    fn settings_object(self) -> CppEnvironmentSettingsObject {
        match self {
            // SAFETY: LibWeb returns the live relevant settings object of the canvas.
            Self::Element { host, .. } => unsafe {
                CppEnvironmentSettingsObject::from_raw(web_canvas_2d_canvas_relevant_settings_object(host.as_ptr()))
            },
            Self::Offscreen(canvas) => canvas.environment_settings_object(),
        }
    }

    pub(crate) fn compositor_connection(self) -> Option<CompositorConnection> {
        let transport = transport_for_settings_object(&self.settings_object())?;
        let connection = NonNull::new(transport.connection).expect("LibWeb passes the connection");
        // SAFETY: The caller takes over the reference to the connection, which outlives the value.
        Some(unsafe { CompositorConnection::lent(connection) })
    }

    pub(crate) fn bitmap_size(self) -> (i32, i32) {
        match self {
            Self::Element { host, .. } => {
                let (mut width, mut height) = (0, 0);
                unsafe { web_webgl_canvas_bitmap_size(host.as_ptr(), &raw mut width, &raw mut height) };
                (width, height)
            }
            Self::Offscreen(canvas) => {
                let size = canvas.bitmap_size();
                (size.width, size.height)
            }
        }
    }

    pub(crate) fn wrapper(self, realm: Gc<Realm>) -> HTMLCanvasElementOrOffscreenCanvas {
        match self {
            Self::Element { cell, .. } => {
                // SAFETY: The realm is live.
                let vm = unsafe { vm_of_cell(realm.as_ptr().cast()) };
                // SAFETY: The canvas is a live HTMLCanvasElement.
                let wrapper = unsafe { wrap_wrappable_in_realm(vm, realm, cell) };
                // SAFETY: The wrapper is a live wrapper of an HTMLCanvasElement.
                HTMLCanvasElementOrOffscreenCanvas::HTMLCanvasElement(unsafe { CppInterface::from_wrapper(wrapper) })
            }
            Self::Offscreen(canvas) => HTMLCanvasElementOrOffscreenCanvas::OffscreenCanvas(canvas),
        }
    }

    /// The relevant realm of the canvas.
    pub(crate) fn relevant_realm(self) -> Option<Gc<Realm>> {
        match self {
            Self::Element { .. } => Some(self.settings_object().realm()),
            Self::Offscreen(canvas) => Some(canvas.realm()),
        }
    }
}

pub(crate) fn expose_experimental_interfaces() -> bool {
    web_webgl_expose_experimental_interfaces()
}

pub(crate) fn texture_canvas_2d_source(source: CppInterface, source_kind: TexImageSourceKind) -> Option<u64> {
    let mut canvas_id = 0;
    // SAFETY: The source is live and of the interface that the kind names.
    let is_2d_source =
        unsafe { web_webgl_texture_canvas_2d_source(source.cell_ptr().as_ptr(), source_kind, &raw mut canvas_id) };
    is_2d_source.then_some(canvas_id)
}

pub(crate) fn texture_image_frame(source: CppInterface, source_kind: TexImageSourceKind) -> Option<ImageFrameHandle> {
    // SAFETY: The source is live and of the interface that the kind names, and LibWeb hands over a frame that it
    //         allocated with new, or null.
    let frame = unsafe { web_webgl_texture_image_frame(source.cell_ptr().as_ptr(), source_kind) };
    (!frame.is_null()).then(|| unsafe { ImageFrameHandle::adopt(frame) })
}
