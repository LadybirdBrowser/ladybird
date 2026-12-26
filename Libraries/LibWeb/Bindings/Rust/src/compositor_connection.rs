/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::ptr::NonNull;

use libcompositing_rust::display_list::canvas_2d_recorder::{AlphaType, ColorSpace};
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::ipc_types::Core_AnonymousBuffer;
use libcore_rust::anonymous_buffer::SharedMemoryHandle;
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{NO_DESCRIPTOR, RawDescriptor};
use libweb_rust::compositor::connection::CompositorConnection;

use crate::bindings::dom_node::DomNode;

unsafe extern "C" {
    fn web_compositor_create_shared_buffer(size: usize, out: &mut FfiSharedBuffer) -> bool;
    fn web_compositor_shared_buffer_release(owner: *mut c_void);
    fn web_compositor_shared_buffer_clone_descriptor(owner: *mut c_void) -> RawDescriptor;
    fn web_compositor_shared_buffer_image_frame(
        owner: *mut c_void,
        width: i32,
        height: i32,
        alpha_type: AlphaType,
        color_space: ColorSpace,
    ) -> *mut c_void;
    #[expect(improper_ctypes, reason = "C++ holds the connection opaque, by pointer")]
    fn web_compositor_context_of_document(document: *mut c_void, context: &mut CompositorContext<'_>) -> bool;
}

/// The context that the compositor shows a document in. Laid out as CompositorContextOfDocument in Page/Pointers.h.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CompositorContext<'a> {
    /// None while no compositor is connected.
    pub(crate) connection: Option<&'a CompositorConnection>,
    pub(crate) id: CompositorContextId,
    pub(crate) device_pixels_per_css_pixel: f64,
}

impl CompositorContext<'_> {
    /// The context of `document`, if it has one. It is lent until the thread handles messages again.
    pub(crate) fn of(document: DomNode) -> Option<Self> {
        let mut context = Self {
            connection: None,
            id: CompositorContextId(0),
            device_pixels_per_css_pixel: 0.0,
        };
        // SAFETY: The document is live.
        unsafe { web_compositor_context_of_document(document.as_ptr(), &mut context) }.then_some(context)
    }
}

/// Mirrors `Web::Compositor::FfiSharedBuffer`.
#[repr(C)]
pub(crate) struct FfiSharedBuffer {
    data: *mut u8,
    size: usize,
    descriptor: RawDescriptor,
    owner: *mut c_void,
}

pub(crate) struct SharedBuffer {
    data: NonNull<u8>,
    size: usize,
    owner: NonNull<c_void>,
}

impl SharedBuffer {
    pub(crate) fn create(size: usize) -> Option<Self> {
        let mut buffer = FfiSharedBuffer {
            data: core::ptr::null_mut(),
            size: 0,
            descriptor: NO_DESCRIPTOR,
            owner: core::ptr::null_mut(),
        };
        // SAFETY: C++ fills `buffer` where it answers true.
        if size == 0 || !unsafe { web_compositor_create_shared_buffer(size, &mut buffer) } {
            return None;
        }
        drop(shared_memory_handle_of(buffer.descriptor));
        Some(Self {
            data: NonNull::new(buffer.data).expect("C++ maps the memory"),
            size: buffer.size,
            owner: NonNull::new(buffer.owner).expect("C++ passes the owner of the memory"),
        })
    }

    pub(crate) fn as_ptr(&self) -> *mut u8 {
        self.data.as_ptr()
    }

    pub(crate) fn len(&self) -> usize {
        self.size
    }

    pub(crate) fn for_message(&self) -> Core_AnonymousBuffer {
        // SAFETY: The value owns the memory.
        let descriptor = unsafe { web_compositor_shared_buffer_clone_descriptor(self.owner.as_ptr()) };
        assert!(
            descriptor != NO_DESCRIPTOR,
            "the descriptor of shared memory can be cloned"
        );
        Core_AnonymousBuffer {
            shared_memory: Some((self.size as u64, shared_memory_handle_of(descriptor))),
        }
    }

    pub(crate) fn into_image_frame(
        self,
        width: i32,
        height: i32,
        alpha_type: AlphaType,
        color_space: ColorSpace,
    ) -> Option<ImageFrameHandle> {
        // SAFETY: The value owns the memory, which the frame shares, and LibWeb hands over a frame it allocated with new,
        //         or null.
        let frame = unsafe {
            web_compositor_shared_buffer_image_frame(self.owner.as_ptr(), width, height, alpha_type, color_space)
        };
        (!frame.is_null()).then(|| unsafe { ImageFrameHandle::adopt(frame) })
    }
}

impl Drop for SharedBuffer {
    fn drop(&mut self) {
        // SAFETY: The value owns the memory, which nothing uses after this.
        unsafe { web_compositor_shared_buffer_release(self.owner.as_ptr()) };
    }
}

#[cfg(unix)]
fn shared_memory_handle_of(descriptor: RawDescriptor) -> SharedMemoryHandle {
    // SAFETY: C++ hands over a descriptor of its own.
    unsafe { <SharedMemoryHandle as std::os::fd::FromRawFd>::from_raw_fd(descriptor) }
}

#[cfg(windows)]
fn shared_memory_handle_of(descriptor: RawDescriptor) -> SharedMemoryHandle {
    // SAFETY: C++ hands over a descriptor of its own.
    unsafe { <SharedMemoryHandle as std::os::windows::io::FromRawHandle>::from_raw_handle(descriptor) }
}
