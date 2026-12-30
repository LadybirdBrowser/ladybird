/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The commands and the synchronous calls whose structs GLFunctions.json spells out, which the replayer handles by
//! hand: those of the strings that GL takes as arrays, of the drawing buffer, and of the images that a texture upload
//! takes its pixels from.

use core::ffi::{CStr, c_char, c_void};

use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::webgl::ImageSource;
use libcompositing_rust::webgl::texture_upload::texture_export_format;
use libcompositing_rust::webgl::vocabulary::{commands, sync_calls};
use libcompositing_rust::webgl::wire::{encode_reply, reply_data_spans};
use libgfx_rust::IntSize;

use super::gl::GlFunctions;
use super::gl_constants::*;
use super::host::{DefaultBuffers, ImageConversion, ImageConversionOutcome, ImageCopy, WebGLHost};
use super::replay::{ReplayError, Replayer, bytes_of_slice, data_span, decode, split_packed_strings, string_data};
use crate::host::WebContentClientId;

const MAX_DRAWING_BUFFER_DIMENSION: i32 = 16384;
const GL_FLOAT: u32 = 0x1406;
const GL_HALF_FLOAT_OES: u32 = 0x8D61;

fn copy_can_write_internal_format(internalformat: i32) -> bool {
    u32::try_from(internalformat).is_ok_and(|internalformat| {
        matches!(
            internalformat,
            GL_ALPHA
                | GL_LUMINANCE
                | GL_LUMINANCE_ALPHA
                | GL_RGB
                | GL_RGBA
                | GL_SRGB_EXT
                | GL_SRGB_ALPHA_EXT
                | GL_R8
                | GL_RG8
                | GL_RGB8
                | GL_RGBA8
                | GL_SRGB8
                | GL_SRGB8_ALPHA8
                | GL_RGB565
                | GL_RGBA4
                | GL_RGB5_A1
                | GL_RGB10_A2
                | GL_RGB9_E5
                | GL_R11F_G11F_B10F
                | GL_R16F
                | GL_RG16F
                | GL_RGB16F
                | GL_RGBA16F
                | GL_R32F
                | GL_RG32F
                | GL_RGB32F
                | GL_RGBA32F
        )
    })
}

/// The size of an upload: An explicit size selects that much of the image, and otherwise the whole image is uploaded.
fn upload_size_in<P>(image: &ConvertedImage<P>, upload: &ImageUpload) -> (i32, i32) {
    if upload.has_explicit_destination_size {
        (upload.destination_width, upload.destination_height)
    } else {
        (image.width, image.height)
    }
}

/// The image height to upload the slices of a 3D texture with. One slice can be anywhere in the image. More than one
/// are as far apart as the page says, so None leaves its image height as it is.
fn slice_height_in<P>(image: &ConvertedImage<P>, depth: i32) -> Option<i32> {
    (depth == 1).then_some(image.height)
}

fn format_is_integer(format: u32) -> bool {
    matches!(
        format,
        GL_RED_INTEGER | GL_RG_INTEGER | GL_RGB_INTEGER | GL_RGBA_INTEGER
    )
}

/// The extensions that GL has enabled, or that ANGLE can enable on request.
pub fn supported_extensions(gl: &GlFunctions) -> Vec<String> {
    let mut extensions = Vec::new();
    for list in [GL_EXTENSIONS, GL_REQUESTABLE_EXTENSIONS_ANGLE] {
        // SAFETY: A context is current, and GL answers a string or null.
        let names = unsafe { (gl.get_string)(list) };
        if names.is_null() {
            continue;
        }
        // SAFETY: GL answers a NUL-terminated string.
        let names = unsafe { CStr::from_ptr(names.cast()) }.to_string_lossy();
        extensions.extend(names.split(' ').filter(|name| !name.is_empty()).map(String::from));
    }
    extensions
}

fn extension_is_enabled(gl: &GlFunctions, extension: &[u8]) -> bool {
    // SAFETY: A context is current, and GL answers a string or null.
    let names = unsafe { (gl.get_string)(GL_EXTENSIONS) };
    // SAFETY: GL answers a NUL-terminated string.
    !names.is_null()
        && unsafe { CStr::from_ptr(names.cast()) }
            .to_bytes()
            .split(|&byte| byte == b' ')
            .any(|name| name == extension)
}

/// Runs `read`, which reads from the read framebuffer. GL can't read a multisampled default framebuffer, so where the
/// page reads that, `read` reads the framebuffer that the host resolves it into.
pub fn reading_the_resolved_drawing_buffer<H: WebGLHost, R>(
    host: &H,
    client: WebContentClientId,
    canvas_id: CanvasId,
    gl: &GlFunctions,
    defaults: DefaultBuffers,
    read: impl FnOnce() -> R,
) -> R {
    if defaults.resolve_framebuffer == 0 {
        return read();
    }
    let mut read_framebuffer = 0;
    // SAFETY: A context is current, and the pointer is room for what GL writes.
    unsafe { (gl.get_integerv)(GL_READ_FRAMEBUFFER_BINDING, &raw mut read_framebuffer) };
    if read_framebuffer as u32 != defaults.framebuffer {
        return read();
    }
    // A read with no read buffer has to fail as it does on the default framebuffer, so it isn't redirected.
    let mut read_buffer = 0;
    // SAFETY: As above.
    unsafe { (gl.get_integerv)(GL_READ_BUFFER, &raw mut read_buffer) };
    if read_buffer as u32 == GL_NONE {
        return read();
    }
    host.resolve_webgl_drawing_buffer(client, canvas_id);
    // SAFETY: A context is current, and both framebuffers belong to it.
    unsafe { (gl.bind_framebuffer)(GL_READ_FRAMEBUFFER, defaults.resolve_framebuffer) };
    let result = read();
    // SAFETY: As above.
    unsafe { (gl.bind_framebuffer)(GL_READ_FRAMEBUFFER, defaults.framebuffer) };
    result
}

fn framebuffer_target_and_binding(webgl2: bool) -> (u32, u32) {
    if webgl2 {
        (GL_DRAW_FRAMEBUFFER, GL_DRAW_FRAMEBUFFER_BINDING)
    } else {
        (GL_FRAMEBUFFER, GL_FRAMEBUFFER_BINDING)
    }
}

pub fn default_framebuffer_is_bound_for_drawing(gl: &GlFunctions, webgl2: bool, defaults: DefaultBuffers) -> bool {
    let (_, framebuffer_binding) = framebuffer_target_and_binding(webgl2);
    let mut framebuffer = 0;
    // SAFETY: A context is current, and the pointer is room for what GL writes.
    unsafe { (gl.get_integerv)(framebuffer_binding, &raw mut framebuffer) };
    framebuffer as u32 == defaults.framebuffer
}

/// GL binds its own default framebuffer, which has no surface, in place of a bound framebuffer that's deleted. WebGL binds
/// the drawing buffer instead.
pub fn bind_drawing_buffer_in_place_of_a_deleted_framebuffer(gl: &GlFunctions, webgl2: bool, defaults: DefaultBuffers) {
    let targets: &[(u32, u32)] = if webgl2 {
        &[
            (GL_DRAW_FRAMEBUFFER, GL_DRAW_FRAMEBUFFER_BINDING),
            (GL_READ_FRAMEBUFFER, GL_READ_FRAMEBUFFER_BINDING),
        ]
    } else {
        &[(GL_FRAMEBUFFER, GL_FRAMEBUFFER_BINDING)]
    };
    for &(target, binding) in targets {
        let mut framebuffer = 0;
        // SAFETY: A context is current, and the pointer is room for what GL writes.
        unsafe { (gl.get_integerv)(binding, &raw mut framebuffer) };
        if framebuffer == 0 {
            // SAFETY: A context is current, and the framebuffer belongs to it.
            unsafe { (gl.bind_framebuffer)(target, defaults.framebuffer) };
        }
    }
}

/// Clears the bound draw framebuffer with the given color mask, whatever the scissor test and rasterizer discard of the
/// page, and restores the state of the page that it changed.
fn clear_whole_framebuffer(gl: &GlFunctions, webgl2: bool, color_mask: [u8; 4], clear_bits: u32) {
    let mut original_color_mask = [0_u8; 4];
    // SAFETY: A context is current, and every pointer is room for what GL writes.
    unsafe {
        (gl.get_booleanv_robust_angle)(
            GL_COLOR_WRITEMASK,
            4,
            core::ptr::null_mut(),
            original_color_mask.as_mut_ptr(),
        );
        let scissor_test_was_enabled = (gl.is_enabled)(GL_SCISSOR_TEST) != 0;
        let rasterizer_discard_was_enabled = webgl2 && (gl.is_enabled)(GL_RASTERIZER_DISCARD) != 0;
        (gl.color_mask)(color_mask[0], color_mask[1], color_mask[2], color_mask[3]);
        if scissor_test_was_enabled {
            (gl.disable)(GL_SCISSOR_TEST);
        }
        if rasterizer_discard_was_enabled {
            (gl.disable)(GL_RASTERIZER_DISCARD);
        }
        (gl.clear)(clear_bits);
        if scissor_test_was_enabled {
            (gl.enable)(GL_SCISSOR_TEST);
        }
        if rasterizer_discard_was_enabled {
            (gl.enable)(GL_RASTERIZER_DISCARD);
        }
        let [red, green, blue, alpha] = original_color_mask;
        (gl.color_mask)(red, green, blue, alpha);
    }
}

/// Sets the alpha of the drawing buffer, which is bound for drawing, back to one.
pub fn clear_alpha_of_drawing_buffer_to_one(gl: &GlFunctions, webgl2: bool) {
    let mut clear_color = [0.0_f32; 4];
    // SAFETY: A context is current, and the pointer is room for what GL writes.
    unsafe {
        (gl.get_floatv)(GL_COLOR_CLEAR_VALUE, clear_color.as_mut_ptr());
        (gl.clear_color)(0.0, 0.0, 0.0, 1.0);
    }
    clear_whole_framebuffer(gl, webgl2, [0, 0, 0, 1], GL_COLOR_BUFFER_BIT);
    // SAFETY: As above.
    unsafe { (gl.clear_color)(clear_color[0], clear_color[1], clear_color[2], clear_color[3]) };
}

/// Clears the drawing buffer to the values that WebGL clears it to between frames, and restores the clear values and the
/// bindings of the page. A drawing buffer without an alpha channel keeps its alpha at one.
pub fn clear_buffer_to_default_values(gl: &GlFunctions, webgl2: bool, alpha: bool, defaults: DefaultBuffers) {
    let (framebuffer_target, framebuffer_binding) = framebuffer_target_and_binding(webgl2);
    let mut original_framebuffer = 0;
    let mut original_renderbuffer = 0;
    let mut clear_color = [0.0_f32; 4];
    let mut clear_depth = 0.0_f32;
    let mut clear_stencil = 0;
    // SAFETY: A context is current, and every pointer is room for what GL writes.
    unsafe {
        (gl.get_integerv)(framebuffer_binding, &raw mut original_framebuffer);
        (gl.get_integerv)(GL_RENDERBUFFER_BINDING, &raw mut original_renderbuffer);
        (gl.bind_framebuffer)(framebuffer_target, defaults.framebuffer);
        (gl.bind_renderbuffer)(GL_RENDERBUFFER, defaults.renderbuffer);
        (gl.get_floatv)(GL_COLOR_CLEAR_VALUE, clear_color.as_mut_ptr());
        (gl.get_floatv)(GL_DEPTH_CLEAR_VALUE, &raw mut clear_depth);
        (gl.get_integerv)(GL_STENCIL_CLEAR_VALUE, &raw mut clear_stencil);
        (gl.clear_color)(0.0, 0.0, 0.0, if alpha { 0.0 } else { 1.0 });
        (gl.clear_depthf)(1.0);
        (gl.clear_stencil)(0);
    }
    clear_whole_framebuffer(
        gl,
        webgl2,
        [1, 1, 1, 1],
        GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT,
    );
    // SAFETY: As above.
    unsafe {
        (gl.clear_color)(clear_color[0], clear_color[1], clear_color[2], clear_color[3]);
        (gl.clear_depthf)(clear_depth);
        (gl.clear_stencil)(clear_stencil);
        (gl.bind_framebuffer)(framebuffer_target, original_framebuffer as u32);
        (gl.bind_renderbuffer)(GL_RENDERBUFFER, original_renderbuffer as u32);
    }
}

/// A source that a texture upload can copy on the GPU: a video frame, whose image is only made once the copy is known to
/// be possible, or an image.
enum GpuCopySource<H: WebGLHost> {
    VideoFrame(H::VideoFrame),
    Image(H::Image),
}

/// The pixels of an image as a texture upload takes them, or the negative size that GL is to reject.
struct ConvertedImage<P> {
    pixels: Option<P>,
    width: i32,
    height: i32,
}

/// What an upload from an image asks for, whatever kind of upload it is.
struct ImageUpload {
    bitmap_index: u32,
    format: u32,
    r#type: u32,
    has_explicit_destination_size: bool,
    destination_width: i32,
    destination_height: i32,
    flip_y: bool,
    premultiply_alpha: bool,
}

macro_rules! image_upload {
    ($command:expr) => {
        ImageUpload {
            bitmap_index: $command.bitmap_index,
            format: $command.format,
            r#type: $command.r#type,
            has_explicit_destination_size: $command.has_explicit_destination_size,
            destination_width: $command.destination_width,
            destination_height: $command.destination_height,
            flip_y: $command.flip_y,
            premultiply_alpha: $command.premultiply_alpha,
        }
    };
}

fn pixels_of<P: AsRef<[u8]>>(image: &ConvertedImage<P>) -> Result<(i32, *const c_void), ReplayError> {
    let bytes = image.pixels.as_ref().map_or(&[][..], AsRef::as_ref);
    let size = i32::try_from(bytes.len()).map_err(|_| ReplayError("WebGL image upload is too big"))?;
    Ok((size, bytes.as_ptr().cast()))
}

impl<H: WebGLHost> Replayer<'_, H> {
    pub(super) fn shader_source(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::ShaderSource = decode(payload)?;
        let source = string_data(payload, command.source)?;
        let shader = self.objects.lookup(command.shader);
        let length =
            i32::try_from(command.source.size - 1).map_err(|_| ReplayError("WebGL shader source is too long"))?;
        // SAFETY: The context of the replayer is current, and the source has the length.
        unsafe { (self.gl.shader_source)(shader, 1, &raw const source, &raw const length) };
        Ok(())
    }

    pub(super) fn transform_feedback_varyings(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::TransformFeedbackVaryings = decode(payload)?;
        let varyings = split_packed_strings(data_span(payload, command.varyings)?, command.count)?;
        let program = self.objects.lookup(command.program);
        // SAFETY: The context of the replayer is current, and every string is NUL-terminated.
        unsafe {
            (self.gl.transform_feedback_varyings)(program, command.count, varyings.as_ptr(), command.buffer_mode);
        }
        Ok(())
    }

    pub(super) fn set_drawing_buffer_size(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::SetDrawingBufferSize = decode(payload)?;
        let dimensions = 1..=MAX_DRAWING_BUFFER_DIMENSION;
        if !dimensions.contains(&command.width) || !dimensions.contains(&command.height) {
            return Err(ReplayError("WebGL drawing buffer size is out of range"));
        }
        let size = IntSize {
            width: command.width,
            height: command.height,
        };
        self.host
            .set_webgl_drawing_buffer_size(self.client, self.canvas_id, size);
        self.defaults = self.host.make_webgl_context_current(self.client, self.canvas_id);
        // NB: A drawing buffer of another size is a new one, which starts out cleared. That matters to one without an
        //     alpha channel, which a buffer that GL zeroed would show as transparent.
        if !self.alpha {
            clear_buffer_to_default_values(self.gl, self.webgl2, self.alpha, self.defaults);
            self.keep_drawing_buffer_opaque();
        }
        Ok(())
    }

    pub(super) fn replay_reading_the_resolved_drawing_buffer(
        &mut self,
        replay: impl FnOnce(&mut Self) -> Result<(), ReplayError>,
    ) -> Result<(), ReplayError> {
        let (host, client, canvas_id, gl, defaults) = (self.host, self.client, self.canvas_id, self.gl, self.defaults);
        reading_the_resolved_drawing_buffer(host, client, canvas_id, gl, defaults, || replay(self))
    }

    pub(super) fn read_pixels_into_pixel_pack_buffer(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::ReadPixelsIntoPixelPackBuffer = decode(payload)?;
        let (host, client, canvas_id, gl, defaults) = (self.host, self.client, self.canvas_id, self.gl, self.defaults);
        // SAFETY: The context of the replayer is current, and GL writes into the bound pixel pack buffer at the offset.
        reading_the_resolved_drawing_buffer(host, client, canvas_id, gl, defaults, || unsafe {
            (gl.read_pixels_robust_angle)(
                command.x,
                command.y,
                command.width,
                command.height,
                command.format,
                command.r#type,
                0,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                command.offset as isize as *mut c_void,
            );
        });
        Ok(())
    }

    // The uncompressed uploads from the pixel unpack buffer give GL a buffer size of 0, so that GL rejects one made while
    // no pixel unpack buffer is bound, rather than reading client memory at the offset.

    pub(super) fn tex_image2d_from_pixel_unpack_buffer(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::TexImage2DFromPixelUnpackBuffer = decode(payload)?;
        // SAFETY: The context of the replayer is current.
        unsafe {
            (self.gl.tex_image2d_robust_angle)(
                command.target,
                command.level,
                command.internalformat,
                command.width,
                command.height,
                command.border,
                command.format,
                command.r#type,
                0,
                command.offset as isize as *const c_void,
            );
        }
        Ok(())
    }

    pub(super) fn tex_sub_image2d_from_pixel_unpack_buffer(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::TexSubImage2DFromPixelUnpackBuffer = decode(payload)?;
        // SAFETY: The context of the replayer is current.
        unsafe {
            (self.gl.tex_sub_image2d_robust_angle)(
                command.target,
                command.level,
                command.xoffset,
                command.yoffset,
                command.width,
                command.height,
                command.format,
                command.r#type,
                0,
                command.offset as isize as *const c_void,
            );
        }
        Ok(())
    }

    pub(super) fn tex_image3d_from_pixel_unpack_buffer(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::TexImage3DFromPixelUnpackBuffer = decode(payload)?;
        // SAFETY: The context of the replayer is current.
        unsafe {
            (self.gl.tex_image3d_robust_angle)(
                command.target,
                command.level,
                command.internalformat,
                command.width,
                command.height,
                command.depth,
                command.border,
                command.format,
                command.r#type,
                0,
                command.offset as isize as *const c_void,
            );
        }
        Ok(())
    }

    pub(super) fn tex_sub_image3d_from_pixel_unpack_buffer(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::TexSubImage3DFromPixelUnpackBuffer = decode(payload)?;
        // SAFETY: The context of the replayer is current.
        unsafe {
            (self.gl.tex_sub_image3d_robust_angle)(
                command.target,
                command.level,
                command.xoffset,
                command.yoffset,
                command.zoffset,
                command.width,
                command.height,
                command.depth,
                command.format,
                command.r#type,
                0,
                command.offset as isize as *const c_void,
            );
        }
        Ok(())
    }

    pub(super) fn compressed_tex_image2d_from_pixel_unpack_buffer(
        &mut self,
        payload: &[u8],
    ) -> Result<(), ReplayError> {
        let command: commands::CompressedTexImage2DFromPixelUnpackBuffer = decode(payload)?;
        if self.refuse_offset_without_pixel_unpack_buffer() {
            return Ok(());
        }
        // SAFETY: The context of the replayer is current, and GL takes the pointer as an offset into the bound buffer.
        unsafe {
            (self.gl.compressed_tex_image2d)(
                command.target,
                command.level,
                command.internalformat,
                command.width,
                command.height,
                command.border,
                command.image_size,
                command.offset as isize as *const c_void,
            );
        }
        Ok(())
    }

    pub(super) fn compressed_tex_sub_image2d_from_pixel_unpack_buffer(
        &mut self,
        payload: &[u8],
    ) -> Result<(), ReplayError> {
        let command: commands::CompressedTexSubImage2DFromPixelUnpackBuffer = decode(payload)?;
        if self.refuse_offset_without_pixel_unpack_buffer() {
            return Ok(());
        }
        // SAFETY: The context of the replayer is current, and GL takes the pointer as an offset into the bound buffer.
        unsafe {
            (self.gl.compressed_tex_sub_image2d)(
                command.target,
                command.level,
                command.xoffset,
                command.yoffset,
                command.width,
                command.height,
                command.format,
                command.image_size,
                command.offset as isize as *const c_void,
            );
        }
        Ok(())
    }

    pub(super) fn compressed_tex_image3d_from_pixel_unpack_buffer(
        &mut self,
        payload: &[u8],
    ) -> Result<(), ReplayError> {
        let command: commands::CompressedTexImage3DFromPixelUnpackBuffer = decode(payload)?;
        if self.refuse_offset_without_pixel_unpack_buffer() {
            return Ok(());
        }
        // SAFETY: The context of the replayer is current, and GL takes the pointer as an offset into the bound buffer.
        unsafe {
            (self.gl.compressed_tex_image3d)(
                command.target,
                command.level,
                command.internalformat,
                command.width,
                command.height,
                command.depth,
                command.border,
                command.image_size,
                command.offset as isize as *const c_void,
            );
        }
        Ok(())
    }

    pub(super) fn compressed_tex_sub_image3d_from_pixel_unpack_buffer(
        &mut self,
        payload: &[u8],
    ) -> Result<(), ReplayError> {
        let command: commands::CompressedTexSubImage3DFromPixelUnpackBuffer = decode(payload)?;
        if self.refuse_offset_without_pixel_unpack_buffer() {
            return Ok(());
        }
        // SAFETY: The context of the replayer is current, and GL takes the pointer as an offset into the bound buffer.
        unsafe {
            (self.gl.compressed_tex_sub_image3d)(
                command.target,
                command.level,
                command.xoffset,
                command.yoffset,
                command.zoffset,
                command.width,
                command.height,
                command.depth,
                command.format,
                command.image_size,
                command.offset as isize as *const c_void,
            );
        }
        Ok(())
    }

    fn image_source_at(&self, bitmap_index: u32) -> Result<ImageSource, ReplayError> {
        self.image_sources
            .get(bitmap_index as usize)
            .copied()
            .ok_or(ReplayError("WebGL image upload references an out-of-range bitmap"))
    }

    /// None where the image could not be converted, which leaves the texture as it is. The whole image is converted,
    /// whatever size the upload gives: That size selects a part of it.
    fn converted_image(&self, upload: &ImageUpload) -> Result<Option<ConvertedImage<H::Pixels>>, ReplayError> {
        let source = self.image_source_at(upload.bitmap_index)?;
        let export_format = texture_export_format(upload.format, upload.r#type).ok_or(ReplayError(
            "WebGL image upload has an unsupported format and type combination",
        ))?;
        if upload.has_explicit_destination_size && (upload.destination_width < 0 || upload.destination_height < 0) {
            return Ok(Some(ConvertedImage {
                pixels: None,
                width: upload.destination_width,
                height: upload.destination_height,
            }));
        }
        let conversion = ImageConversion {
            export_format,
            flip_y: upload.flip_y,
            premultiply_alpha: upload.premultiply_alpha,
        };
        match self.host.convert_image_source(self.client, source, conversion) {
            ImageConversionOutcome::Converted { pixels, width, height } => Ok(Some(ConvertedImage {
                pixels: Some(pixels),
                width,
                height,
            })),
            ImageConversionOutcome::UnknownImageFrame => Err(ReplayError(
                "WebGL image upload names an image frame that is not registered",
            )),
            ImageConversionOutcome::Failed => {
                ak::warnln!("Compositor: Could not convert an image for a WebGL texture upload");
                Ok(None)
            }
        }
    }

    fn supports_pixel_buffer_objects(&self) -> bool {
        self.webgl2 || extension_is_enabled(self.gl, b"GL_NV_pixel_buffer_object")
    }

    fn supports_unpack_subimage_parameters(&self) -> bool {
        self.webgl2 || extension_is_enabled(self.gl, b"GL_EXT_unpack_subimage")
    }

    /// None if the context has no pixel unpack buffer binding, and 0 if nothing is bound to it.
    fn bound_pixel_unpack_buffer(&self) -> Option<i32> {
        if !self.supports_pixel_buffer_objects() {
            return None;
        }
        let mut bound_buffer = 0;
        // SAFETY: The context of the replayer is current, and the binding is room for one value.
        unsafe {
            (self.gl.get_integerv_robust_angle)(
                GL_PIXEL_UNPACK_BUFFER_BINDING,
                1,
                core::ptr::null_mut(),
                &raw mut bound_buffer,
            );
        }
        Some(bound_buffer)
    }

    /// GL reads compressed data at the address that it's passed, unless a pixel unpack buffer is bound. So an offset
    /// must never reach it without one.
    fn refuse_offset_without_pixel_unpack_buffer(&mut self) -> bool {
        if self.bound_pixel_unpack_buffer().is_some_and(|buffer| buffer != 0) {
            return false;
        }
        self.stash_error(GL_INVALID_OPERATION);
        true
    }

    fn with_pixel_unpack_buffer_unbound(&self, upload: impl FnOnce()) {
        let bound_buffer = self.bound_pixel_unpack_buffer();
        if bound_buffer.is_some() {
            // SAFETY: The context of the replayer is current.
            unsafe { (self.gl.bind_buffer)(GL_PIXEL_UNPACK_BUFFER, 0) };
        }
        upload();
        if let Some(bound_buffer) = bound_buffer {
            // SAFETY: The context of the replayer is current.
            unsafe { (self.gl.bind_buffer)(GL_PIXEL_UNPACK_BUFFER, bound_buffer as u32) };
        }
    }

    /// The pixels of a converted image are tightly packed, row after row, so the alignment and the row length that the
    /// page set for its own data are replaced for the upload, and restored after it. An upload selects a part of the
    /// image by its size and the page's skip parameters, so those stay, but for the images to skip, which is not for
    /// uploads from an image. The image height is that of the page where none is given.
    fn with_packed_unpack_state(&self, row_length: i32, image_height: Option<i32>, upload: impl FnOnce()) {
        let mut saved_parameters = Vec::with_capacity(4);
        let mut reset = |parameter: u32, value: i32| {
            let mut saved_value = 0;
            // SAFETY: The context of the replayer is current, and the saved value is room for one value.
            unsafe {
                (self.gl.get_integerv)(parameter, &raw mut saved_value);
                (self.gl.pixel_storei)(parameter, value);
            }
            saved_parameters.push((parameter, saved_value));
        };
        reset(GL_UNPACK_ALIGNMENT, 1);
        if self.supports_unpack_subimage_parameters() {
            reset(GL_UNPACK_ROW_LENGTH, row_length);
        }
        if self.webgl2 {
            if let Some(image_height) = image_height {
                reset(GL_UNPACK_IMAGE_HEIGHT, image_height);
            }
            reset(GL_UNPACK_SKIP_IMAGES, 0);
        }
        upload();
        for (parameter, saved_value) in saved_parameters {
            // SAFETY: The context of the replayer is current.
            unsafe { (self.gl.pixel_storei)(parameter, saved_value) };
        }
    }

    /// Whether a 2D upload takes the whole source, which is all that a copy on the GPU does: An explicit size or a skip
    /// parameter selects a part of it.
    fn uploads_the_whole_source(&self, has_explicit_destination_size: bool) -> bool {
        if has_explicit_destination_size {
            return false;
        }
        if !self.supports_unpack_subimage_parameters() {
            return true;
        }
        [GL_UNPACK_SKIP_PIXELS, GL_UNPACK_SKIP_ROWS]
            .into_iter()
            .all(|parameter| {
                let mut value = 0;
                // SAFETY: The context of the replayer is current, and the value is room for one value.
                unsafe { (self.gl.get_integerv)(parameter, &raw mut value) };
                value == 0
            })
    }

    /// Defines the level of the texture with the call that an upload of pixels would make, so that WebGL sees the same
    /// errors, and copies the source into it on the GPU. False where the source has to be uploaded as pixels instead.
    fn define_texture_image_on_the_gpu(
        &mut self,
        command: &commands::TexImage2DFromBitmap,
        source: GpuCopySource<H>,
        source_size: IntSize,
    ) -> bool {
        if !self
            .host
            .webgl_can_copy_images_into_textures(self.client, self.canvas_id)
            || !copy_can_write_internal_format(command.internalformat)
            || matches!(command.r#type, GL_FLOAT | GL_HALF_FLOAT_OES)
        {
            return false;
        }
        if !self.uploads_the_whole_source(command.has_explicit_destination_size) {
            return false;
        }
        let size = source_size;
        let Some((image, _frame)) = self.image_of(source) else {
            return false;
        };

        self.stash_errors();
        self.with_pixel_unpack_buffer_unbound(|| {
            // SAFETY: The context of the replayer is current, and GL reads no pixels.
            unsafe {
                (self.gl.tex_image2d_robust_angle)(
                    command.target,
                    command.level,
                    command.internalformat,
                    size.width,
                    size.height,
                    0,
                    command.format,
                    command.r#type,
                    0,
                    core::ptr::null(),
                );
            }
        });
        if self.stash_errors() || size.is_empty() {
            return true;
        }
        let copy = ImageCopy {
            source_size,
            size,
            target: command.target,
            level: command.level,
            xoffset: 0,
            yoffset: 0,
            flip_y: command.flip_y,
            premultiply_alpha: command.premultiply_alpha,
        };
        if !self
            .host
            .copy_image_into_bound_texture(self.client, self.canvas_id, &image, copy)
        {
            return false;
        }
        self.discard_errors();
        true
    }

    fn update_texture_image_on_the_gpu(
        &mut self,
        command: &commands::TexSubImage2DFromBitmap,
        source: GpuCopySource<H>,
        source_size: IntSize,
    ) -> bool {
        if !self
            .host
            .webgl_can_copy_images_into_textures(self.client, self.canvas_id)
            || format_is_integer(command.format)
            || matches!(command.r#type, GL_FLOAT | GL_HALF_FLOAT_OES)
        {
            return false;
        }
        if !self.uploads_the_whole_source(command.has_explicit_destination_size) {
            return false;
        }
        let size = source_size;
        let Some((image, _frame)) = self.image_of(source) else {
            return false;
        };

        self.stash_errors();
        self.with_pixel_unpack_buffer_unbound(|| {
            // SAFETY: The context of the replayer is current, and GL reads no pixels.
            unsafe {
                (self.gl.tex_sub_image2d_robust_angle)(
                    command.target,
                    command.level,
                    command.xoffset,
                    command.yoffset,
                    0,
                    0,
                    command.format,
                    command.r#type,
                    0,
                    core::ptr::null(),
                );
            }
        });
        if self.stash_errors() || size.is_empty() {
            return true;
        }
        let copy = ImageCopy {
            source_size,
            size,
            target: command.target,
            level: command.level,
            xoffset: command.xoffset,
            yoffset: command.yoffset,
            flip_y: command.flip_y,
            premultiply_alpha: command.premultiply_alpha,
        };
        if !self
            .host
            .copy_image_into_bound_texture(self.client, self.canvas_id, &image, copy)
        {
            return false;
        }
        // NB: A region beyond the level is the caller's error, as it would be for an upload of pixels.
        self.stash_errors();
        true
    }

    fn gpu_copy_source_of(&self, source: ImageSource) -> Option<(GpuCopySource<H>, IntSize)> {
        match source {
            ImageSource::RegisteredImageFrame(_) => None,
            ImageSource::HeldVideoFrame {
                sink_handle,
                generation,
            } => self
                .host
                .held_video_frame(self.client, sink_handle, generation)
                .map(|(frame, size)| (GpuCopySource::VideoFrame(frame), size)),
            ImageSource::Canvas2D(canvas_id) => self
                .host
                .canvas_2d_image(self.client, canvas_id)
                .map(|(image, size)| (GpuCopySource::Image(image), size)),
        }
    }

    /// The image to copy, and the video frame that it shows, which has to stay held until the copy is made.
    fn image_of(&self, source: GpuCopySource<H>) -> Option<(H::Image, Option<H::VideoFrame>)> {
        match source {
            GpuCopySource::VideoFrame(frame) => Some((self.host.video_frame_image(&frame)?, Some(frame))),
            GpuCopySource::Image(image) => Some((image, None)),
        }
    }

    pub(super) fn tex_image2d_from_bitmap(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::TexImage2DFromBitmap = decode(payload)?;
        let source = self.image_source_at(command.bitmap_index)?;
        if let Some((copy_source, source_size)) = self.gpu_copy_source_of(source)
            && self.define_texture_image_on_the_gpu(&command, copy_source, source_size)
        {
            return Ok(());
        }
        let Some(image) = self.converted_image(&image_upload!(command))? else {
            return Ok(());
        };
        let (width, height) = upload_size_in(&image, &image_upload!(command));
        let (pixels_size, pixels) = pixels_of(&image)?;
        self.with_packed_unpack_state(image.width, Some(0), || {
            // SAFETY: The context of the replayer is current, and the pixels have the size.
            unsafe {
                (self.gl.tex_image2d_robust_angle)(
                    command.target,
                    command.level,
                    command.internalformat,
                    width,
                    height,
                    0,
                    command.format,
                    command.r#type,
                    pixels_size,
                    pixels,
                );
            }
        });
        Ok(())
    }

    pub(super) fn tex_sub_image2d_from_bitmap(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::TexSubImage2DFromBitmap = decode(payload)?;
        let source = self.image_source_at(command.bitmap_index)?;
        if let Some((copy_source, source_size)) = self.gpu_copy_source_of(source)
            && self.update_texture_image_on_the_gpu(&command, copy_source, source_size)
        {
            return Ok(());
        }
        let Some(image) = self.converted_image(&image_upload!(command))? else {
            return Ok(());
        };
        let (width, height) = upload_size_in(&image, &image_upload!(command));
        let (pixels_size, pixels) = pixels_of(&image)?;
        self.with_packed_unpack_state(image.width, Some(0), || {
            // SAFETY: The context of the replayer is current, and the pixels have the size.
            unsafe {
                (self.gl.tex_sub_image2d_robust_angle)(
                    command.target,
                    command.level,
                    command.xoffset,
                    command.yoffset,
                    width,
                    height,
                    command.format,
                    command.r#type,
                    pixels_size,
                    pixels,
                );
            }
        });
        Ok(())
    }

    pub(super) fn tex_image3d_from_bitmap(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::TexImage3DFromBitmap = decode(payload)?;
        let Some(image) = self.converted_image(&image_upload!(command))? else {
            return Ok(());
        };
        let (width, height) = upload_size_in(&image, &image_upload!(command));
        let (pixels_size, pixels) = pixels_of(&image)?;
        self.with_packed_unpack_state(image.width, slice_height_in(&image, command.depth), || {
            // SAFETY: The context of the replayer is current, and the pixels have the size.
            unsafe {
                (self.gl.tex_image3d_robust_angle)(
                    command.target,
                    command.level,
                    command.internalformat,
                    width,
                    height,
                    command.depth,
                    0,
                    command.format,
                    command.r#type,
                    pixels_size,
                    pixels,
                );
            }
        });
        Ok(())
    }

    pub(super) fn tex_sub_image3d_from_bitmap(&mut self, payload: &[u8]) -> Result<(), ReplayError> {
        let command: commands::TexSubImage3DFromBitmap = decode(payload)?;
        let Some(image) = self.converted_image(&image_upload!(command))? else {
            return Ok(());
        };
        let (width, height) = upload_size_in(&image, &image_upload!(command));
        let (pixels_size, pixels) = pixels_of(&image)?;
        self.with_packed_unpack_state(image.width, slice_height_in(&image, command.depth), || {
            // SAFETY: The context of the replayer is current, and the pixels have the size.
            unsafe {
                (self.gl.tex_sub_image3d_robust_angle)(
                    command.target,
                    command.level,
                    command.xoffset,
                    command.yoffset,
                    command.zoffset,
                    width,
                    height,
                    command.depth,
                    command.format,
                    command.r#type,
                    pixels_size,
                    pixels,
                );
            }
        });
        Ok(())
    }

    pub(super) fn get_string(&mut self, payload: &[u8]) -> Result<Vec<u8>, ReplayError> {
        let request: sync_calls::GetStringRequest = decode(payload)?;
        // SAFETY: The context of the replayer is current, and GL answers a string or null.
        let value = unsafe { (self.gl.get_string)(request.name) };
        let value: &[u8] = if value.is_null() {
            b"\0"
        } else {
            // SAFETY: GL answers a NUL-terminated string.
            unsafe { CStr::from_ptr(value.cast::<c_char>()) }.to_bytes_with_nul()
        };
        let [value_span] = reply_data_spans::<sync_calls::GetStringReply, 1>([value.len()]);
        let reply = sync_calls::GetStringReply { value: value_span };
        Ok(encode_reply(&reply, &[value]))
    }

    pub(super) fn get_vertex_attrib_pointerv_robust_angle(&mut self, payload: &[u8]) -> Result<Vec<u8>, ReplayError> {
        let request: sync_calls::GetVertexAttribPointervRobustANGLERequest = decode(payload)?;
        let mut pointer = core::ptr::null_mut();
        let mut length = 0;
        // SAFETY: The context of the replayer is current, and the pointer is room for one.
        unsafe {
            (self.gl.get_vertex_attrib_pointerv_robust_angle)(
                request.index,
                request.pname,
                1,
                &raw mut length,
                &raw mut pointer,
            );
        }
        let reply = sync_calls::GetVertexAttribPointervRobustANGLEReply {
            pointer: pointer as usize as i64,
        };
        Ok(encode_reply(&reply, &[]))
    }

    pub(super) fn get_uniform_indices(&mut self, payload: &[u8]) -> Result<Vec<u8>, ReplayError> {
        let request: sync_calls::GetUniformIndicesRequest = decode(payload)?;
        let names = split_packed_strings(data_span(payload, request.uniform_names)?, request.uniform_count)?;
        let program = self.objects.lookup(request.program);
        let mut indices = vec![0_u32; names.len()];
        // SAFETY: The context of the replayer is current, every name is NUL-terminated, and there is room for an index
        //         of each.
        unsafe {
            (self.gl.get_uniform_indices)(program, request.uniform_count, names.as_ptr(), indices.as_mut_ptr());
        }
        let indices = bytes_of_slice(&indices);
        let [indices_span] = reply_data_spans::<sync_calls::GetUniformIndicesReply, 1>([indices.len()]);
        let reply = sync_calls::GetUniformIndicesReply {
            uniform_indices: indices_span,
        };
        Ok(encode_reply(&reply, &[indices]))
    }
}
