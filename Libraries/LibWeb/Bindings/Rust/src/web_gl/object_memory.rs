/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The GL objects that WebGL objects stand for, which the Compositor has the memory of. It counts towards the next
//! collection, and is freed once a collection finds that a page let go of the object without deleting it.

use core::cell::Cell;

use libgfx_rust::IntSize;
use libjs_rust::api::Vm;

use super::constants::{
    GL_ARRAY_BUFFER, GL_COPY_READ_BUFFER, GL_COPY_WRITE_BUFFER, GL_ELEMENT_ARRAY_BUFFER, GL_PIXEL_PACK_BUFFER,
    GL_PIXEL_UNPACK_BUFFER, GL_TEXTURE_CUBE_MAP, GL_TEXTURE_CUBE_MAP_NEGATIVE_Z, GL_TEXTURE_CUBE_MAP_POSITIVE_X,
    GL_TRANSFORM_FEEDBACK_BUFFER, GL_UNIFORM_BUFFER,
};
use super::context_loss::{has_contexts_on_this_thread, live_contexts_of_this_thread};
use super::host::Frame;
use super::pixel_unpacking::bytes_per_pixel;
use super::state::ContextState;
use super::web_gl_rendering_context_overloads::TexImageSource;
use super::web_gl_texture::WebGLTexture;
use crate::bindings::interface::{Inherits, Ref};
use crate::html::html_canvas_element::{self, canvas_element};

#[derive(Clone, Copy)]
pub(crate) enum ObjectKind {
    Buffer,
    Framebuffer,
    Program,
    Query,
    Renderbuffer,
    Sampler,
    Shader,
    Sync,
    Texture,
    TransformFeedback,
    VertexArray,
    VertexArrayOes,
}

/// A GL object whose WebGL object a collection found dead.
pub(crate) struct DroppedObject {
    pub(crate) kind: ObjectKind,
    pub(crate) handle: u32,
}

/// No implementation of GL has larger images. A call that asks for one fails.
const MAX_IMAGE_DIMENSION: i32 = 1 << 14;

const ESTIMATED_BYTES_PER_PIXEL: usize = 4;

/// The pixels of an image, or None if GL refuses to make it, in which case an object keeps the image that it has.
fn pixel_count(width: i32, height: i32, depth: i32) -> Option<usize> {
    [width, height, depth]
        .into_iter()
        .try_fold(1_usize, |count, dimension| match dimension {
            0..=MAX_IMAGE_DIMENSION => Some(count.saturating_mul(dimension as usize)),
            _ => None,
        })
}

thread_local! {
    static WILL_DELETE_DROPPED_OBJECTS: Cell<bool> = const { Cell::new(false) };
}

/// Has the contexts delete the GL objects that the collection in progress found no use of, once it is over.
pub(super) fn delete_dropped_objects_after_collection() {
    // NB: Without contexts, the thread is about to go away.
    if !has_contexts_on_this_thread() || WILL_DELETE_DROPPED_OBJECTS.replace(true) {
        return;
    }
    // SAFETY: The callback uses no context.
    unsafe {
        Vm::of_this_thread()
            .heap()
            .enqueue_post_gc_task(delete_dropped_objects, core::ptr::null_mut());
    }
}

unsafe extern "C" fn delete_dropped_objects(_: *mut core::ffi::c_void) {
    WILL_DELETE_DROPPED_OBJECTS.set(false);
    if !has_contexts_on_this_thread() {
        return;
    }
    let contexts = live_contexts_of_this_thread(Vm::of_this_thread());
    for index in 0..contexts.len() {
        contexts
            .get(index)
            .expect("the index is in bounds")
            .state()
            .delete_dropped_objects();
    }
}

impl ContextState {
    fn delete_dropped_objects(&self) {
        let dropped_objects = self.dropped_objects.take();
        if dropped_objects.is_empty() || self.is_context_lost() {
            return;
        }
        for DroppedObject { kind, handle } in dropped_objects {
            // NB: Nothing that GL still uses is here: the context traces the objects that are bound, and each object
            //     those that are attached to it.
            match kind {
                ObjectKind::Buffer => self.proxy.delete_buffers(1, &[handle]),
                ObjectKind::Framebuffer => self.proxy.delete_framebuffers(1, &[handle]),
                ObjectKind::Program => self.proxy.delete_program(handle),
                ObjectKind::Query => self.proxy.delete_queries(1, &[handle]),
                ObjectKind::Renderbuffer => self.proxy.delete_renderbuffers(1, &[handle]),
                ObjectKind::Sampler => self.proxy.delete_samplers(1, &[handle]),
                ObjectKind::Shader => self.proxy.delete_shader(handle),
                ObjectKind::Sync => self.proxy.delete_sync(handle),
                ObjectKind::Texture => self.proxy.delete_textures(1, &[handle]),
                ObjectKind::TransformFeedback => self.proxy.delete_transform_feedbacks(1, &[handle]),
                ObjectKind::VertexArray => self.proxy.delete_vertex_arrays(1, &[handle]),
                ObjectKind::VertexArrayOes => self.proxy.delete_vertex_arrays_oes(1, &[handle]),
            }
        }
        // NB: The page may not use the context again.
        self.proxy.flush_commands();
    }

    /// Counts the data store that the buffer bound to `target` got.
    pub(crate) fn count_buffer_memory(&self, target: u32, size: i64) {
        let buffer = match target {
            GL_ARRAY_BUFFER => self.array_buffer_binding.get(),
            GL_ELEMENT_ARRAY_BUFFER => self.element_array_buffer_binding(),
            GL_COPY_READ_BUFFER => self.copy_read_buffer_binding.get(),
            GL_COPY_WRITE_BUFFER => self.copy_write_buffer_binding.get(),
            GL_PIXEL_PACK_BUFFER => self.pixel_pack_buffer_binding.get(),
            GL_PIXEL_UNPACK_BUFFER => self.pixel_unpack_buffer_binding.get(),
            GL_TRANSFORM_FEEDBACK_BUFFER => self.transform_feedback_buffer_binding.get(),
            GL_UNIFORM_BUFFER => self.uniform_buffer_binding.get(),
            _ => None,
        };
        // NB: GL refuses a negative size, and the buffer keeps the data store that it has.
        if let Some(buffer) = buffer
            && let Ok(size) = usize::try_from(size)
        {
            buffer.parent().count_memory(size);
        }
    }

    pub(crate) fn count_renderbuffer_memory(&self, samples: i32, width: i32, height: i32) {
        if let Some(renderbuffer) = self.renderbuffer_binding.get()
            && let Some(pixel_count) = pixel_count(width, height, 1)
        {
            let samples = samples.clamp(1, 16) as usize;
            renderbuffer
                .parent()
                .count_memory(pixel_count * samples * ESTIMATED_BYTES_PER_PIXEL);
        }
    }

    fn texture_with_image_at(&self, target: u32) -> Option<Ref<WebGLTexture>> {
        let bind_target = match target {
            GL_TEXTURE_CUBE_MAP_POSITIVE_X..=GL_TEXTURE_CUBE_MAP_NEGATIVE_Z => GL_TEXTURE_CUBE_MAP,
            _ => target,
        };
        self.bound_texture(self.texture_units(bind_target)?)
    }

    /// Counts the image that a level of the texture bound for `target` got.
    pub(crate) fn count_texture_image(
        &self,
        target: u32,
        level: i32,
        (width, height, depth): (i32, i32, i32),
        format: u32,
        r#type: u32,
    ) {
        let bytes_per_pixel = bytes_per_pixel(format, r#type).unwrap_or(ESTIMATED_BYTES_PER_PIXEL);
        let size = pixel_count(width, height, depth).map(|pixel_count| pixel_count * bytes_per_pixel);
        self.count_texture_image_of_size(target, level, size);
    }

    /// Counts an image of `size` bytes, which is None if GL refuses it.
    pub(crate) fn count_texture_image_of_size(&self, target: u32, level: i32, size: Option<usize>) {
        if let Some(size) = size
            && let Some(texture) = self.texture_with_image_at(target)
        {
            texture.count_image(target, level, size);
        }
    }

    /// Counts the image that a level of the texture bound for `target` got from a frame of the source, at its size.
    pub(crate) fn count_texture_image_from_frame(
        &self,
        target: u32,
        level: i32,
        source: &TexImageSource,
        frame: &Frame,
        format: u32,
        r#type: u32,
    ) {
        let size = match (frame, source) {
            (Frame::Image(image), _) => image.size(),
            (Frame::Canvas2D(_), TexImageSource::HTMLCanvasElement(canvas)) => {
                html_canvas_element::bitmap_size(&canvas_element(*canvas))
            }
            // FIXME: Count the frames of videos, whose size only the Compositor knows.
            _ => IntSize::default(),
        };
        self.count_texture_image(target, level, (size.width, size.height, 1), format, r#type);
    }

    /// Counts the images of all levels that the texture bound to `target` got at once.
    pub(crate) fn count_texture_storage(&self, target: u32, levels: i32, (width, height, depth): (i32, i32, i32)) {
        let faces = if target == GL_TEXTURE_CUBE_MAP { 6 } else { 1 };
        let Some(pixel_count) = pixel_count(width, height, depth) else {
            return;
        };
        self.count_texture_image_of_size(target, 0, Some(pixel_count * faces * ESTIMATED_BYTES_PER_PIXEL));
        if levels > 1 {
            self.count_texture_mipmaps(target);
        }
    }

    pub(crate) fn count_texture_mipmaps(&self, target: u32) {
        if let Some(texture) = self.texture_with_image_at(target) {
            texture.count_mipmaps();
        }
    }
}
