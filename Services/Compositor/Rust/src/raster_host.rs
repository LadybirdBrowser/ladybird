/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The mechanism that presenting a frame drives in the C++ around the core: Skia surfaces and the painter, the backing
//! stores of each context, the surfaces the window server shows, the media that live content comes from, GPU
//! submission, and the display ticks. None of these calls comes back into the core before it returns.

use crate::backing_stores::{FfiNewStore, NewStore, StoreKind};
use crate::canvas_2d_contexts::Canvas2DContexts;
use crate::canvas_surfaces::CanvasSurfaces;
use crate::core::video_sinks::VideoSinks;
use crate::cpp_object::{CppObject, FfiCppObject};
use crate::host::WebContentClientId;
use crate::resources::{ContextResources, DecodedImageFrame, DrawnResources, ImageFrameContent, Resources};
use crate::surfaces::painting_surface::{PaintingSurface, PixelRange, TargetState};
use crate::surfaces::presentable_surface::{PresentableSurface, PresentableSurfacePool};
use crate::webgl::host::{
    ContextLoss, ContextOptions, DefaultBuffers, ImageConversion, ImageConversionOutcome, ImageCopy, MappedMemory,
    PresentOutcome, WebGLHost,
};
use crate::window_server::{VideoFrameForWindowServer, frame_has_surface};
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::{CanvasId, CompositorContextId, VideoSinkHandle};
use libcompositing_rust::display_list::storage::{
    ListChunk, PackedChunkSize, receive_packed_chunks_from_shared_memory,
};
use libcompositing_rust::host::FfiRasterPainter;
use libcompositing_rust::ipc_types::{
    Core_AnonymousBuffer, Gfx_AlphaType, Gfx_SharedImage, Web_Bindings_PredefinedColorSpace,
};
use libcompositing_rust::webgl::ImageSource;
use libcore_rust::anonymous_buffer::{WritableSharedMemoryMapping, into_raw_shared_memory_handle};
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{Color, IntPoint, IntRect, IntSize};
use libipc_rust::cpp_connection::RawAttachment;
use libmedia_rust::video_frame::VideoFrame;
use std::cell::{RefCell, RefMut};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

/// How a surface is drawn into another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SurfaceBlend {
    /// Replaces what the target holds.
    Source,
    SourceOver,
}

/// How a surface drawn into another is sampled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SurfaceSampling {
    /// For a surface drawn at whole pixels of the target, at its own size.
    Nearest,
    /// For a surface drawn scaled, or at a fraction of a pixel of the target.
    Linear,
}

/// Whose resources a painting draws with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PaintingResources {
    Page,
    Overlays,
}

/// When a frame can be handed to whoever shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameHandOff {
    OnceGpuWorkIsScheduled,
    OnceGpuWorkIsFinished,
}

/// SMPTE ST 2086 mastering display color volume, with chromaticities as x and y, and luminances in cd/m².
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct MasteringDisplayColorVolume {
    pub red: [f32; 2],
    pub green: [f32; 2],
    pub blue: [f32; 2],
    pub white_point: [f32; 2],
    pub maximum_luminance: f32,
    pub minimum_luminance: f32,
}

/// CTA-861.3 content light level information, in cd/m². A value of zero is unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct ContentLightLevelInformation {
    pub maximum_content_light_level: u16,
    pub maximum_frame_average_light_level: u16,
}

#[derive(Clone, Debug)]
pub struct VideoSinkContent {
    pub handle: u64,
    pub frame_id: u64,
    /// Whether the frame is in a surface the window server can show as it is.
    pub frame_has_surface: bool,
    pub frame: Option<Rc<VideoFrameForWindowServer>>,
}

/// The live content of a context as it is now: the generation of the content of every canvas asked about that shows any
/// by ID, every video sink the context draws by its handle, and the pixel generation of every image frame by ID.
#[derive(Clone, Default, Debug)]
pub struct LiveContent {
    pub canvas_generations: HashMap<u64, u64>,
    pub video_sinks: HashMap<u64, VideoSinkContent>,
    pub image_frames: HashMap<u64, ImageFrameContent>,
}

/// What the display list and the visual context tree of a context draw: the fonts, the image frames, the video sinks,
/// the identities of the paths that the clips of the tree clip to, and the keys of the layers of the tree that hold a
/// filter or a backdrop filter.
pub struct DrawnResourceIds<'a> {
    pub font_ids: &'a [u64],
    pub image_frame_ids: &'a [u64],
    pub video_sink_handles: &'a [u64],
    pub clip_path_identities: &'a [u64],
    pub layer_filter_cache_keys: &'a [u64],
}

/// The video sinks, the clip paths and the layer filters that a context draws, of which the host keeps what it made for
/// the context, and the fonts and the image frames that it no longer draws. Lent for the call it is handed to.
#[repr(C)]
pub struct FfiDrawnResources<'a> {
    pub ids_of_fonts_no_longer_drawn: ak::Span<'a, u64>,
    pub ids_of_image_frames_no_longer_drawn: ak::Span<'a, u64>,
    pub video_sink_handles: ak::Span<'a, u64>,
    pub clip_path_identities: ak::Span<'a, u64>,
    pub layer_filter_cache_keys: ak::Span<'a, u64>,
}

/// The GPU that the main thread's Skia context paints with on Direct3D 12: its `IDXGIAdapter1`, its
/// `ID3D12CommandQueue`, and the Skia backend context, which tells the surfaces it paints apart from others. Each lives
/// for as long as the process.
#[repr(C)]
pub struct FfiWindowServerGpuDevice {
    pub adapter: *mut c_void,
    pub queue: *mut c_void,
    pub backend_context: *const c_void,
}

/// The surface that a canvas shows, lent for the call. The presentable surface is null where the window server cannot
/// show the canvas from it as it is.
#[repr(C)]
pub struct FfiCanvasSurface {
    pub painting_surface: *const PaintingSurface,
    pub presentable_surface: *const PresentableSurface,
}

/// Paints into the surface of a 2D canvas for as long as it lives.
pub struct Canvas2DPainter {
    painter: FfiRasterPainter,
    _owner: CppObject,
}

impl Canvas2DPainter {
    pub fn raster_painter(&mut self) -> &mut FfiRasterPainter {
        &mut self.painter
    }
}

#[cfg(unix)]
pub type NativeHandle = std::os::fd::RawFd;
#[cfg(windows)]
pub type NativeHandle = std::os::windows::io::RawHandle;

/// The entry points of the mechanism the core drives, and the object they are called on:
/// `Compositor::RustFFI::FfiRasterHost`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiRasterHost {
    pub host: *mut c_void,
    /// What tells the surfaces of the GPU that the compositor renders with apart from others, or null without a GPU.
    pub gpu_backend_context: *const c_void,

    /// A new surface with one reference that the caller takes over, or null where it could not be made. The surface is
    /// made like the one given, or for the GPU the compositor renders with where none is given. It can also inherit
    /// LCD text for pixel-aligned copies.
    pub create_surface:
        unsafe extern "C" fn(*mut c_void, IntSize, *const PaintingSurface, bool, PixelRange) -> *const PaintingSurface,
    /// A new surface in memory with one reference that the caller takes over. Arguments: the size, the start of the
    /// premultiplied BGRA8888 pixels it draws into, and what holds the pixels, which goes to the function given once
    /// the surface is gone.
    pub create_surface_over_pixels: unsafe extern "C" fn(
        IntSize,
        *mut u8,
        *mut c_void,
        unsafe extern "C" fn(*mut c_void),
    ) -> *const PaintingSurface,
    /// Clears what the clip of the state leaves of the surface.
    pub surface_clear: unsafe extern "C" fn(*const PaintingSurface, *const TargetState, Color),
    /// Arguments: the target, the state that the draw starts with, the source, the rect of the source drawn, the rect
    /// it is drawn into, how it is blended, and how it is sampled. Answers false where no snapshot of the source could
    /// be taken, which then draws nothing.
    pub surface_draw_surface: unsafe extern "C" fn(
        *const PaintingSurface,
        *const TargetState,
        *const PaintingSurface,
        IntRect,
        IntRect,
        SurfaceBlend,
        SurfaceSampling,
    ) -> bool,
    /// Arguments: the target, and the source, whose pixels take the place of those of the target. The surfaces can be
    /// on different GPUs, or in memory.
    pub copy_surface: unsafe extern "C" fn(*const PaintingSurface, *const PaintingSurface),
    /// Arguments: the surface, the rect, the alpha type and the color space of the pixels, where they go, how many
    /// bytes fit there, and where the size of what was read is written. Unpremultiplied pixels are RGBA8888 and
    /// premultiplied ones BGRA8888. Answers false where nothing was read.
    pub read_back_surface: unsafe extern "C" fn(
        *const PaintingSurface,
        IntRect,
        u8,
        Web_Bindings_PredefinedColorSpace,
        *mut u8,
        usize,
        *mut IntSize,
    ) -> bool,
    pub flush_surface: unsafe extern "C" fn(*const PaintingSurface),
    pub submit_gpu_work_without_waiting: unsafe extern "C" fn(*mut c_void),

    /// Makes what a context is painted with, before the core has the context. Arguments: the context, and what
    /// its page and its overlays draw, which live until the function below has returned for the context.
    pub create_targets_of_context: unsafe extern "C" fn(*mut c_void, u64, *const DrawnResources, *const DrawnResources),
    /// Lets go of that again, once the core no longer has the context.
    pub destroy_targets_of_context: unsafe extern "C" fn(*mut c_void, u64),

    /// Arguments: the host, the context, the surface, the state that the painting starts with, whose resources it
    /// draws with, whether it allows LCD text, the gain map headroom (1.0 where it is disabled), and where the painter
    /// is written. The host makes the painter for this painting, which lasts until `end_painting` is handed the
    /// `context` of the painter. Paintings nest.
    pub begin_painting: unsafe extern "C" fn(
        *mut c_void,
        u64,
        *const PaintingSurface,
        *const TargetState,
        PaintingResources,
        bool,
        f32,
        *mut FfiRasterPainter,
    ),
    pub end_painting: unsafe extern "C" fn(*mut c_void),

    /// Makes a store of the context, writing what it made. Answers false where none could be made.
    /// Arguments: the context, the kind and size of the store, where the store is written, and what the function given
    /// takes the image of the store with, encoded, if the presentation imports the store.
    pub create_store: unsafe extern "C" fn(
        *mut c_void,
        u64,
        StoreKind,
        IntSize,
        *mut FfiNewStore,
        *mut c_void,
        unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>, ak::Span<'_, RawAttachment>),
    ) -> bool,

    /// A new surface of the size, made like the one given, or for the GPU the compositor renders with where none is
    /// given, with one reference that the caller takes over, or null where none could be made.
    pub create_presentable_surface:
        unsafe extern "C" fn(*mut c_void, IntSize, *const PaintingSurface, PixelRange) -> *const PresentableSurface,

    pub set_iosurface_content_headroom: unsafe extern "C" fn(*mut c_void, f32),

    /// Submits the GPU work drawn into the surface, or into the surfaces the window server shows where it is null,
    /// answering a token that `compositor_core_gpu_work_finished` hands back once it is done, on a later turn.
    pub submit_frame: unsafe extern "C" fn(*mut c_void, u64, *const PaintingSurface) -> u64,
    /// Calls `compositor_core_frame_ready_for_hand_off` with the token on a later turn, once the work is scheduled.
    pub hand_off_once_gpu_work_is_scheduled: unsafe extern "C" fn(*mut c_void, u64),
    /// Writes the GPU that the main thread's Skia context paints with, where it paints with Direct3D 12, which the
    /// window server of Windows shows the surfaces of that context on. Answers false otherwise.
    pub window_server_gpu_device: unsafe extern "C" fn(*mut c_void, *mut FfiWindowServerGpuDevice) -> bool,
    /// A surface over a buffer of a swap chain, an `ID3D12Resource` of the size, with one reference that the caller
    /// takes over, or null where it could not be made.
    pub wrap_d3d12_resource_as_surface:
        unsafe extern "C" fn(*mut c_void, *mut c_void, IntSize) -> *const PaintingSurface,
    /// Flushes what was drawn into the surface, which a swap chain then presents.
    pub flush_surface_for_presentation: unsafe extern "C" fn(*const PaintingSurface),
    /// Waits until the GPU is done with every work submitted to it.
    pub finish_gpu_work: unsafe extern "C" fn(*mut c_void),
    /// Frees the GPU resources nothing uses once no GPU work was submitted for a while.
    pub purge_unused_gpu_resources_once_idle: unsafe extern "C" fn(*mut c_void),
    /// Drops the images the context made from its image frames, which it makes again when they are next drawn.
    pub forget_images: unsafe extern "C" fn(*mut c_void, u64),
    /// Drops those that the context made from the image frame of the ID.
    pub forget_images_of_image_frame: unsafe extern "C" fn(*mut c_void, u64, u64),
    pub log_presented_frame: unsafe extern "C" fn(*mut c_void, u64, IntRect),
    /// Calls `compositor_core_presented_store_released` on a later turn.
    pub release_store_later: unsafe extern "C" fn(*mut c_void, u64, i32),

    /// Arguments: whether the display is known, the display, and its refresh rate.
    pub request_vsync: unsafe extern "C" fn(*mut c_void, bool, u64, f64),
    /// Arguments: the display, when it started a refresh, and how long it takes until the next, in nanoseconds.
    pub did_refresh_display: unsafe extern "C" fn(*mut c_void, u64, i64, i64),
    pub most_recent_tick_time: unsafe extern "C" fn(*mut c_void, bool, u64, i64, f64, *mut i64) -> bool,
    /// Arguments: whether the display is known, and the display.
    pub did_receive_input_that_next_frame_shows: unsafe extern "C" fn(*mut c_void, bool, u64),

    pub shared_memory_mapper: FfiSharedMemoryMapper,
    /// Arguments: the context, and what it draws. The host lets go of what it kept for the context that it no longer
    /// draws.
    pub set_drawn_resources: unsafe extern "C" fn(*mut c_void, u64, *const FfiDrawnResources<'_>),
    /// Arguments: the surface, what the painting of the whole of it draws, and where the painter and what keeps it
    /// until the painting ends are written.
    pub begin_rasterization:
        unsafe extern "C" fn(*const PaintingSurface, *const DrawnResources, *mut FfiRasterPainter, *mut FfiCppObject),

    /// Arguments: the size of the surface, whether it has alpha, whether it is in memory rather than on the GPU, and
    /// the color space of its pixels. Answers a new surface with one reference that the caller takes over, or null
    /// where none could be made.
    pub create_canvas_2d_surface: unsafe extern "C" fn(
        *mut c_void,
        IntSize,
        bool,
        bool,
        Web_Bindings_PredefinedColorSpace,
    ) -> *const PaintingSurface,
    /// Arguments: the client, and what its 2D canvases draw with until this is called again, or null.
    pub set_canvas_2d_resources: unsafe extern "C" fn(*mut c_void, u64, *const DrawnResources),
    /// Arguments: the client, the surface of one of its 2D canvases, and where the painter is written. The painting
    /// lasts until `end_painting` is handed the `context` of the painter.
    pub begin_canvas_2d_painting: unsafe extern "C" fn(*mut c_void, u64, *const PaintingSurface, *mut FfiRasterPainter),
    /// Answers whether the 2D canvases of the client drew video frames on the GPU since this was asked last that they
    /// had not drawn before.
    pub canvas_2d_took_up_video_frame_on_gpu: unsafe extern "C" fn(*mut c_void, u64) -> bool,
    /// Arguments: the surface, the unpremultiplied RGBA8888 pixels, where they go, and their size and color space. They
    /// replace those of the surface, without the transformation matrix, the clipping region or compositing of a painting.
    pub write_pixels: unsafe extern "C" fn(
        *const PaintingSurface,
        ak::Span<'_, u32>,
        IntPoint,
        IntSize,
        Web_Bindings_PredefinedColorSpace,
    ),
    /// Arguments: the surface, the image frame whose pixels are written as `write_pixels` writes them, and where they
    /// go.
    pub write_image_frame: unsafe extern "C" fn(*const PaintingSurface, *const DecodedImageFrame, IntPoint),

    /// Answers the address of the GL function of the name, or null.
    pub gl_proc_address: unsafe extern "C" fn(*mut c_void, *const c_char) -> *const c_void,
    /// Arguments: the client, the canvas, and what its context is made with. Answers whether a GL context with a
    /// drawing buffer could be made.
    pub create_webgl_context: unsafe extern "C" fn(*mut c_void, u64, CanvasId, ContextOptions) -> bool,
    pub destroy_webgl_context: unsafe extern "C" fn(*mut c_void, u64, CanvasId),
    /// Makes the GL context of the client's canvas current, and writes its default framebuffer and renderbuffer.
    pub make_webgl_context_current: unsafe extern "C" fn(*mut c_void, u64, CanvasId, *mut DefaultBuffers),
    pub webgl_context_loss: unsafe extern "C" fn(*mut c_void, u64, CanvasId) -> ContextLoss,
    pub idle_webgl_context_loss: unsafe extern "C" fn(*mut c_void, u64, CanvasId) -> ContextLoss,
    pub resolve_webgl_drawing_buffer: unsafe extern "C" fn(*mut c_void, u64, CanvasId),
    pub set_webgl_drawing_buffer_size: unsafe extern "C" fn(*mut c_void, u64, CanvasId, IntSize),
    pub webgl_drawing_buffer_size: unsafe extern "C" fn(*mut c_void, u64, CanvasId, *mut IntSize) -> bool,
    /// Arguments: the client, the canvas, whether the drawing buffer is preserved, and whether the frame presented last
    /// goes on being shown where there is one. Writes the surface that the canvas then shows, unless there is no
    /// drawing buffer.
    pub present_webgl_context:
        unsafe extern "C" fn(*mut c_void, u64, CanvasId, bool, bool, *mut FfiCanvasSurface) -> PresentOutcome,
    /// Arguments: the client, the canvas, whether the frame presented last is read rather than the drawing buffer, the
    /// rect, where the pixels go, how many bytes fit there, and where the size of what was read is written.
    pub read_back_webgl_drawing_buffer:
        unsafe extern "C" fn(*mut c_void, u64, CanvasId, bool, IntRect, *mut u8, usize, *mut IntSize) -> bool,
    pub webgl_can_copy_images_into_textures: unsafe extern "C" fn(*mut c_void, u64, CanvasId) -> bool,
    /// Arguments: the image frame, where its pixels go, premultiplied and in sRGB, and how many bytes fit there.
    /// Answers false where nothing was read.
    pub read_image_frame: unsafe extern "C" fn(*const DecodedImageFrame, *mut u8, usize) -> bool,
    /// Drops the image that the 2D canvases of the client made from a frame of the video sink, which is gone.
    pub forget_canvas_2d_image_of_video_sink: unsafe extern "C" fn(*mut c_void, u64, u64),
    /// Writes an image of what the surface holds now, which is null where there cannot be one.
    pub surface_image: unsafe extern "C" fn(*const PaintingSurface, *mut FfiCppObject),
    /// Writes an image of the frame on the GPU, which is null where there cannot be one.
    pub video_frame_image: unsafe extern "C" fn(*mut c_void, *const VideoFrame, *mut FfiCppObject),
    pub copy_image_into_bound_texture: unsafe extern "C" fn(*mut c_void, u64, CanvasId, *mut c_void, ImageCopy) -> bool,
    pub convert_image_source_for_webgl:
        unsafe extern "C" fn(*mut c_void, u64, FfiImageSource, FfiImageConversion, *mut FfiConvertedPixels) -> bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiImageSource {
    /// The image frame, lent for the call, or null where the source is none.
    pub image_frame: *const DecodedImageFrame,
    /// The surface that a 2D canvas draws into, lent for the call, or null where the source is not a 2D canvas.
    pub canvas_2d_surface: *const PaintingSurface,
    /// The held video frame, lent for the call. All three are null for a video frame that the client does not hold.
    pub video_frame: *const VideoFrame,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiImageConversion {
    /// A `Gfx::ExportFormat`.
    pub export_format: u8,
    pub flip_y: bool,
    pub premultiply_alpha: bool,
}

#[repr(C)]
pub struct FfiConvertedPixels {
    pub pixels: FfiCppObject,
    pub data: *const u8,
    pub size: usize,
    pub width: i32,
    pub height: i32,
}

pub struct ConvertedPixels {
    _owner: CppObject,
    data: *const u8,
    size: usize,
}

impl AsRef<[u8]> for ConvertedPixels {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: The owner keeps the bytes for as long as this lives, and nothing writes them.
        unsafe { ak::slice_from_raw_parts(self.data, self.size) }
    }
}

#[cfg(test)]
impl FfiRasterHost {
    /// A host whose entry points abort, for tests of what the core does with messages that paint nothing.
    pub(crate) fn never_called() -> Self {
        Self {
            host: std::ptr::null_mut(),
            gpu_backend_context: std::ptr::null(),
            create_surface: entry_point_never_called(),
            create_surface_over_pixels: entry_point_never_called(),
            surface_clear: entry_point_never_called(),
            surface_draw_surface: entry_point_never_called(),
            copy_surface: entry_point_never_called(),
            read_back_surface: entry_point_never_called(),
            flush_surface: entry_point_never_called(),
            submit_gpu_work_without_waiting: entry_point_never_called(),
            create_targets_of_context: entry_point_never_called(),
            destroy_targets_of_context: entry_point_never_called(),
            begin_painting: entry_point_never_called(),
            end_painting: entry_point_never_called(),
            create_store: entry_point_never_called(),
            create_presentable_surface: entry_point_never_called(),
            set_iosurface_content_headroom: entry_point_never_called(),
            submit_frame: entry_point_never_called(),
            hand_off_once_gpu_work_is_scheduled: entry_point_never_called(),
            window_server_gpu_device: entry_point_never_called(),
            wrap_d3d12_resource_as_surface: entry_point_never_called(),
            flush_surface_for_presentation: entry_point_never_called(),
            finish_gpu_work: entry_point_never_called(),
            purge_unused_gpu_resources_once_idle: entry_point_never_called(),
            forget_images: entry_point_never_called(),
            forget_images_of_image_frame: entry_point_never_called(),
            log_presented_frame: entry_point_never_called(),
            release_store_later: entry_point_never_called(),
            request_vsync: entry_point_never_called(),
            did_refresh_display: entry_point_never_called(),
            most_recent_tick_time: entry_point_never_called(),
            did_receive_input_that_next_frame_shows: entry_point_never_called(),
            shared_memory_mapper: FfiSharedMemoryMapper {
                map: entry_point_never_called(),
                unmap: entry_point_never_called(),
            },
            set_drawn_resources: entry_point_never_called(),
            begin_rasterization: entry_point_never_called(),
            create_canvas_2d_surface: entry_point_never_called(),
            set_canvas_2d_resources: entry_point_never_called(),
            begin_canvas_2d_painting: entry_point_never_called(),
            canvas_2d_took_up_video_frame_on_gpu: entry_point_never_called(),
            write_pixels: entry_point_never_called(),
            write_image_frame: entry_point_never_called(),
            gl_proc_address: entry_point_never_called(),
            create_webgl_context: entry_point_never_called(),
            destroy_webgl_context: entry_point_never_called(),
            make_webgl_context_current: entry_point_never_called(),
            webgl_context_loss: entry_point_never_called(),
            idle_webgl_context_loss: entry_point_never_called(),
            resolve_webgl_drawing_buffer: entry_point_never_called(),
            set_webgl_drawing_buffer_size: entry_point_never_called(),
            webgl_drawing_buffer_size: entry_point_never_called(),
            present_webgl_context: entry_point_never_called(),
            read_back_webgl_drawing_buffer: entry_point_never_called(),
            webgl_can_copy_images_into_textures: entry_point_never_called(),
            read_image_frame: entry_point_never_called(),
            forget_canvas_2d_image_of_video_sink: entry_point_never_called(),
            surface_image: entry_point_never_called(),
            video_frame_image: entry_point_never_called(),
            copy_image_into_bound_texture: entry_point_never_called(),
            convert_image_source_for_webgl: entry_point_never_called(),
        }
    }
}

#[cfg(test)]
fn entry_point_never_called<F: Copy>() -> F {
    extern "C" fn abort() {
        std::process::abort();
    }
    assert_eq!(size_of::<F>(), size_of::<extern "C" fn()>());
    // SAFETY: F is a function pointer, which the tests that use this never call.
    unsafe { std::mem::transmute_copy(&(abort as extern "C" fn())) }
}

/// Maps shared memory without the state of the compositor, so that any thread can. A mapping is used and dropped by the
/// thread that made it.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiSharedMemoryMapper {
    /// Takes over the descriptor and writes where its mapping is and how many bytes it holds.
    /// Returns a mapping that `unmap` drops, or null if the descriptor cannot be mapped as requested.
    map: unsafe extern "C" fn(NativeHandle, u64, *mut *mut u8, *mut usize) -> *mut c_void,
    unmap: unsafe extern "C" fn(*mut c_void),
}

impl FfiSharedMemoryMapper {
    /// Copies the chunks packed in the shared memory they were sent in, whose sizes `sizes` lists, out, checks each copy
    /// and names it by what it holds.
    pub fn receive_display_list_chunks(
        self,
        buffer: Core_AnonymousBuffer,
        sizes: &[PackedChunkSize],
    ) -> Result<Vec<ListChunk>, &'static str> {
        let memory = self.map(buffer)?;
        let (data, len) = memory.as_ref().map_or((std::ptr::null(), 0), |memory| {
            (memory.as_ptr().cast_const(), memory.len())
        });
        // SAFETY: A mapping holds as many readable bytes until it is dropped, after the chunks are copied out.
        unsafe { receive_packed_chunks_from_shared_memory(data, len, sizes) }
    }

    fn map(self, buffer: Core_AnonymousBuffer) -> Result<Option<SharedMemory>, &'static str> {
        let Some((size, file)) = buffer.shared_memory else {
            return Ok(None);
        };
        let descriptor = into_raw_shared_memory_handle(file);
        let mut data = std::ptr::null_mut();
        let mut mapped_size = 0;
        // SAFETY: The mapper takes the descriptor over and uses these out parameters only during the call.
        let mapping = unsafe { (self.map)(descriptor, size, &raw mut data, &raw mut mapped_size) };
        let mapping = NonNull::new(mapping).ok_or("Display list buffer is smaller than it claims")?;
        let mut memory = SharedMemory {
            mapping,
            data,
            len: mapped_size,
            unmap: self.unmap,
        };
        memory.len = usize::try_from(size)
            .ok()
            .filter(|&size| size <= mapped_size)
            .ok_or("Display list buffer is smaller than it claims")?;
        Ok(Some(memory))
    }
}

/// Shared memory that WebContent sent, mapped until this is dropped.
pub struct SharedMemory {
    mapping: NonNull<c_void>,
    data: *mut u8,
    len: usize,
    unmap: unsafe extern "C" fn(*mut c_void),
}

impl SharedMemory {
    pub fn as_ptr(&self) -> *mut u8 {
        self.data
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        // SAFETY: The mapping came from the host, and nothing uses it after this.
        unsafe { (self.unmap)(self.mapping.as_ptr()) };
    }
}

#[derive(Clone)]
pub struct RasterHost(
    FfiRasterHost,
    Rc<VideoSinks>,
    Rc<CanvasSurfaces>,
    Rc<RefCell<Canvas2DContexts>>,
    Rc<Resources>,
);

impl RasterHost {
    /// # Safety
    ///
    /// `ffi.host` must outlive the `RasterHost`, and none of its entry points may call back into the core.
    pub unsafe fn new(ffi: FfiRasterHost, video_sinks: Rc<VideoSinks>, resources: Rc<Resources>) -> Self {
        Self(ffi, video_sinks, Rc::default(), Rc::default(), resources)
    }

    fn host(&self) -> *mut c_void {
        self.0.host
    }

    /// The GPU that the compositor renders with, or null without one.
    pub fn gpu_backend_context(&self) -> *const c_void {
        self.0.gpu_backend_context
    }

    pub fn canvas_surfaces(&self) -> &CanvasSurfaces {
        &self.2
    }

    pub fn canvas_2d_contexts(&self) -> RefMut<'_, Canvas2DContexts> {
        self.3.borrow_mut()
    }

    pub fn resources(&self) -> &Resources {
        &self.4
    }

    pub fn create_targets_of_context(&self, context_id: CompositorContextId) {
        let ContextResources { page, overlays } = self.4.add_context(context_id);
        // SAFETY: The host outlives this, and the resources keep those of the context until the host let go of them
        // below.
        unsafe {
            (self.0.create_targets_of_context)(self.host(), context_id.0, Rc::as_ptr(&page), Rc::as_ptr(&overlays));
        }
    }

    pub fn destroy_targets_of_context(&self, context_id: CompositorContextId) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.destroy_targets_of_context)(self.host(), context_id.0) };
        self.4.forget_context(context_id);
    }

    /// Shows other pixels, or none, for the image that the client registered, and answers which contexts draw it. What
    /// the contexts made from the pixels that it had can be forgotten, where none is about to take their place.
    pub fn replace_pixels_of_image(
        &self,
        client: WebContentClientId,
        id: u64,
        frame: Option<&ImageFrameHandle>,
        forgets_images_of_old_pixels: bool,
    ) -> Vec<CompositorContextId> {
        let contexts = self.4.replace_pixels_of_image(client, id, frame);
        if forgets_images_of_old_pixels {
            for context_id in &contexts {
                // SAFETY: The host outlives this.
                unsafe { (self.0.forget_images_of_image_frame)(self.host(), context_id.0, id) };
            }
        }
        contexts
    }

    /// The surface that holds what the canvas shows now, if it shows anything.
    pub fn surface_shown_by_canvas(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
    ) -> Option<Rc<PaintingSurface>> {
        let surface = self.canvas_2d_contexts().shown_surface(client, self, canvas_id);
        surface.or_else(|| self.2.surface_of_webgl_or_placeholder_canvas(client, canvas_id))
    }

    /// The surface that holds what the canvas shows now, if the window server can show it.
    pub fn presentable_surface_shown_by_canvas(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
    ) -> Option<Rc<PresentableSurface>> {
        let surface = self.canvas_2d_contexts().presentable_surface(client, self, canvas_id);
        surface.or_else(|| self.2.presentable_surface(client, canvas_id))
    }

    /// The surface that holds everything that the 2D context of the canvas drew, whether the canvas shows it or not.
    pub fn surface_drawn_by_canvas_2d(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
    ) -> Option<Rc<PaintingSurface>> {
        self.canvas_2d_contexts().draw_surface(client, self, canvas_id)
    }

    fn generation_of_shown_canvas_content(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<u64> {
        let generation = self.canvas_2d_contexts().generation_of_shown_content(client, canvas_id);
        generation.or_else(|| self.2.generation_of_shown_content(client, canvas_id))
    }

    pub fn create_surface(
        &self,
        size: IntSize,
        like: Option<&Rc<PaintingSurface>>,
        inherits_lcd_text: bool,
        pixel_range: PixelRange,
    ) -> Option<Rc<PaintingSurface>> {
        let like = like.map_or(std::ptr::null(), Rc::as_ptr);
        // SAFETY: The host outlives this, and hands over a new surface or null.
        unsafe {
            PaintingSurface::adopted_from_ffi((self.0.create_surface)(
                self.host(),
                size,
                like,
                inherits_lcd_text,
                pixel_range,
            ))
        }
    }

    /// A surface in memory that draws into premultiplied BGRA8888 pixels, which the mapping has room for.
    pub fn create_surface_over_pixels(
        &self,
        size: IntSize,
        pixels: WritableSharedMemoryMapping,
    ) -> Rc<PaintingSurface> {
        unsafe extern "C" fn unmap(mapping: *mut c_void) {
            // SAFETY: The surface gives up the mapping below.
            drop(unsafe { Box::from_raw(mapping.cast::<WritableSharedMemoryMapping>()) });
        }
        assert!(pixels.len() >= size.width as usize * size.height as usize * size_of::<u32>());
        let start = pixels.as_mut_ptr();
        let mapping = Box::into_raw(Box::new(pixels)).cast();
        // SAFETY: The mapping has room for the pixels, and the host keeps it for as long as the surface.
        let surface = unsafe {
            PaintingSurface::adopted_from_ffi((self.0.create_surface_over_pixels)(size, start, mapping, unmap))
        };
        surface.expect("a surface over pixels needs no memory of its own")
    }

    pub fn clear(&self, surface: &Rc<PaintingSurface>, color: Color) {
        // SAFETY: The surface is live and the state is lent during the call.
        unsafe { (self.0.surface_clear)(Rc::as_ptr(surface), &surface.target_state(), color) };
    }

    pub fn draw_surface(
        &self,
        target: &Rc<PaintingSurface>,
        source: &Rc<PaintingSurface>,
        source_rect: IntRect,
        target_rect: IntRect,
        blend: SurfaceBlend,
        sampling: SurfaceSampling,
    ) -> bool {
        // SAFETY: Both surfaces are live and the state is lent during the call.
        unsafe {
            (self.0.surface_draw_surface)(
                Rc::as_ptr(target),
                &target.target_state(),
                Rc::as_ptr(source),
                source_rect,
                target_rect,
                blend,
                sampling,
            )
        }
    }

    /// Reads the part of the surface that the rect covers, and answers the size of that part.
    pub fn read_back_surface(
        &self,
        surface: &Rc<PaintingSurface>,
        rect: IntRect,
        alpha_type: Gfx_AlphaType,
        color_space: Web_Bindings_PredefinedColorSpace,
        pixels: &dyn MappedMemory,
    ) -> Option<IntSize> {
        let mut size = IntSize::default();
        // SAFETY: The surface is live, the mapping holds as many writable bytes, and the host writes the size.
        unsafe {
            (self.0.read_back_surface)(
                Rc::as_ptr(surface),
                rect,
                alpha_type as u8,
                color_space,
                pixels.as_mut_ptr(),
                pixels.len(),
                &raw mut size,
            )
        }
        .then_some(size)
    }

    pub fn flush(&self, surface: &Rc<PaintingSurface>) {
        // SAFETY: The surface is live.
        unsafe { (self.0.flush_surface)(Rc::as_ptr(surface)) };
    }

    /// Hands what was drawn into every surface of the compositor's GPU over to it.
    pub fn submit_gpu_work_without_waiting(&self) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.submit_gpu_work_without_waiting)(self.host()) };
    }

    /// Paints into the surface through a painter, which `paint` drives.
    pub fn paint(
        &self,
        context_id: CompositorContextId,
        surface: &Rc<PaintingSurface>,
        resources: PaintingResources,
        allows_lcd_text: bool,
        gain_map_headroom: Option<f32>,
        paint: impl FnOnce(&mut FfiRasterPainter),
    ) {
        let mut painter = std::mem::MaybeUninit::<FfiRasterPainter>::uninit();
        // SAFETY: The host outlives this, the surface is live, and the host writes the painter.
        let mut painter = unsafe {
            (self.0.begin_painting)(
                self.host(),
                context_id.0,
                Rc::as_ptr(surface),
                &surface.target_state(),
                resources,
                allows_lcd_text,
                gain_map_headroom.unwrap_or(1.0),
                painter.as_mut_ptr(),
            );
            painter.assume_init()
        };
        paint(&mut painter);
        // SAFETY: The painting began above, and nothing draws through the painter after this.
        unsafe { (self.0.end_painting)(painter.context) };
    }

    pub fn create_store(&self, context_id: CompositorContextId, kind: StoreKind, size: IntSize) -> Option<NewStore> {
        unsafe extern "C" fn take_shared_image(
            shared_image: *mut c_void,
            bytes: ak::Span<'_, u8>,
            attachments: ak::Span<'_, RawAttachment>,
        ) {
            // SAFETY: The host passes on the image below, and hands over each attachment.
            let (shared_image, attachments) = unsafe {
                (
                    &mut *shared_image.cast::<Option<Gfx_SharedImage>>(),
                    RawAttachment::take_all(attachments.as_slice()),
                )
            };
            *shared_image = Some(Gfx_SharedImage {
                bytes: bytes.as_slice().to_vec(),
                attachments,
            });
        }
        let mut store = FfiNewStore::default();
        let mut shared_image: Option<Gfx_SharedImage> = None;
        // SAFETY: The host outlives this, writes the store it made, and calls back during the call.
        let is_made = unsafe {
            (self.0.create_store)(
                self.host(),
                context_id.0,
                kind,
                size,
                &raw mut store,
                (&raw mut shared_image).cast(),
                take_shared_image,
            )
        };
        if !is_made {
            return None;
        }
        // SAFETY: The host handed the store over.
        unsafe { NewStore::adopt(store, shared_image) }
    }

    pub fn create_presentable_surface(
        &self,
        size: IntSize,
        like: Option<&Rc<PaintingSurface>>,
        pixel_range: PixelRange,
    ) -> Option<Rc<PresentableSurface>> {
        let like = like.map_or(std::ptr::null(), Rc::as_ptr);
        // SAFETY: The host outlives this, and hands over a new surface or null.
        unsafe {
            PresentableSurface::adopted_from_ffi((self.0.create_presentable_surface)(
                self.host(),
                size,
                like,
                pixel_range,
            ))
        }
    }

    /// Copies the content of a canvas into a surface of the pool, which keeps a surface that the window server shows, or
    /// that a frame takes to it, as it is. None where every surface is busy, or where none can be made.
    pub fn copy_into_surface_of_pool(
        &self,
        pool: &mut PresentableSurfacePool,
        content: &Rc<PaintingSurface>,
    ) -> Option<Rc<PresentableSurface>> {
        let size = content.size();
        let surface = pool.surface_for_next_content(size, self.gpu_backend_context(), || {
            self.create_presentable_surface(size, None, PixelRange::Standard)
        });
        let Some(surface) = surface else {
            ak::dbgln!(
                "Compositor: No surface to present a {}x{} canvas from",
                size.width,
                size.height
            );
            return None;
        };
        // SAFETY: Both surfaces are live.
        unsafe { (self.0.copy_surface)(Rc::as_ptr(surface.painting_surface()), Rc::as_ptr(content)) };
        Some(surface)
    }

    pub fn set_surface_content_headroom(&self, surface: &PresentableSurface, headroom: f32) {
        #[cfg(target_os = "macos")]
        if let Some(io_surface) = surface.io_surface() {
            // SAFETY: The presentable surface keeps the IOSurface alive.
            unsafe { (self.0.set_iosurface_content_headroom)(io_surface, headroom) };
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (surface, headroom);
    }

    pub fn live_content(
        &self,
        client: WebContentClientId,
        context_id: CompositorContextId,
        canvas_ids: &[u64],
        video_sink_handles: &[u64],
    ) -> LiveContent {
        let mut content = LiveContent {
            image_frames: self.4.image_frame_contents(context_id),
            ..Default::default()
        };
        content.canvas_generations = canvas_ids
            .iter()
            .filter_map(|&id| Some((id, self.generation_of_shown_canvas_content(client, CanvasId(id))?)))
            .collect();
        content.video_sinks = video_sink_handles
            .iter()
            .map(|&handle| {
                let frame = self.current_video_frame(client, VideoSinkHandle(handle));
                let content = VideoSinkContent {
                    handle,
                    frame_id: frame.as_ref().map_or(0, |frame| frame.id()),
                    frame_has_surface: frame.as_ref().is_some_and(|frame| frame_has_surface(frame)),
                    frame: frame.map(|frame| Rc::new(VideoFrameForWindowServer::new(frame))),
                };
                (handle, content)
            })
            .collect();
        content
    }

    /// The frame that the video sink of the client shows now, if it shows one.
    pub fn current_video_frame(
        &self,
        client: WebContentClientId,
        sink_handle: VideoSinkHandle,
    ) -> Option<Arc<VideoFrame>> {
        self.1.current_frame(client, sink_handle)
    }

    pub fn forget_canvas_2d_image_of_video_sink(&self, client: WebContentClientId, sink_handle: VideoSinkHandle) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.forget_canvas_2d_image_of_video_sink)(self.host(), client.0, sink_handle.0) };
    }

    /// When a frame shown through the presentation can be handed to it.
    pub fn frame_hand_off_through_presentation() -> FrameHandOff {
        if cfg!(target_os = "macos") {
            FrameHandOff::OnceGpuWorkIsScheduled
        } else {
            FrameHandOff::OnceGpuWorkIsFinished
        }
    }

    pub fn submit_frame(&self, context_id: CompositorContextId, surface: Option<&Rc<PaintingSurface>>) -> u64 {
        let surface = surface.map_or(std::ptr::null(), Rc::as_ptr);
        // SAFETY: The host outlives this, and the surface is live.
        unsafe { (self.0.submit_frame)(self.host(), context_id.0, surface) }
    }

    pub fn hand_off_once_gpu_work_is_scheduled(&self, token: u64) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.hand_off_once_gpu_work_is_scheduled)(self.host(), token) };
    }

    pub fn purge_unused_gpu_resources_once_idle(&self) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.purge_unused_gpu_resources_once_idle)(self.host()) };
    }

    pub fn forget_images(&self, context_id: CompositorContextId) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.forget_images)(self.host(), context_id.0) };
    }

    pub fn log_presented_frame(&self, page_id: u64, damage_rect: IntRect) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.log_presented_frame)(self.host(), page_id, damage_rect) };
    }

    pub fn release_store_later(&self, context_id: CompositorContextId, bitmap_id: i32) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.release_store_later)(self.host(), context_id.0, bitmap_id) };
    }

    pub fn request_vsync(&self, display_id: Option<u64>, refresh_rate: f64) {
        // SAFETY: The host outlives this.
        unsafe {
            (self.0.request_vsync)(
                self.host(),
                display_id.is_some(),
                display_id.unwrap_or_default(),
                refresh_rate,
            );
        }
    }

    pub fn did_refresh_display(&self, display_id: u64, refresh_time: MonotonicTime, refresh_interval: Duration) {
        // SAFETY: The host outlives this.
        unsafe {
            (self.0.did_refresh_display)(
                self.host(),
                display_id,
                refresh_time.nanoseconds(),
                refresh_interval.to_nanoseconds(),
            );
        }
    }

    pub fn most_recent_tick_time(
        &self,
        display_id: Option<u64>,
        now: MonotonicTime,
        refresh_rate: f64,
    ) -> Option<MonotonicTime> {
        let mut tick_time = 0;
        // SAFETY: The host outlives this.
        let has_tick = unsafe {
            (self.0.most_recent_tick_time)(
                self.host(),
                display_id.is_some(),
                display_id.unwrap_or_default(),
                now.nanoseconds(),
                refresh_rate,
                &raw mut tick_time,
            )
        };
        has_tick.then(|| MonotonicTime::from_nanoseconds(tick_time))
    }

    pub fn did_receive_input_that_next_frame_shows(&self, display_id: Option<u64>) {
        // SAFETY: The host outlives this.
        unsafe {
            (self.0.did_receive_input_that_next_frame_shows)(
                self.host(),
                display_id.is_some(),
                display_id.unwrap_or_default(),
            );
        }
    }

    /// What maps the shared memory WebContent sends, which any thread can use.
    pub fn shared_memory_mapper(&self) -> FfiSharedMemoryMapper {
        self.0.shared_memory_mapper
    }

    /// Maps shared memory that WebContent sent, which is empty where the buffer holds nothing. None where the buffer
    /// does not hold as much memory as it claims.
    pub fn map_shared_memory(&self, buffer: Core_AnonymousBuffer) -> Option<Option<SharedMemory>> {
        self.shared_memory_mapper().map(buffer).ok()
    }

    /// Lets go of what was kept for the context that it no longer draws.
    pub fn keep_only_drawn_resources(&self, context_id: CompositorContextId, ids: &DrawnResourceIds<'_>) {
        let page = self.4.page_of(context_id);
        let ids_of_fonts_no_longer_drawn = page.retain_only_fonts(ids.font_ids);
        let ids_of_image_frames_no_longer_drawn = page.retain_only_image_frames(ids.image_frame_ids);
        let resources = FfiDrawnResources {
            ids_of_fonts_no_longer_drawn: ak::Span::new(&ids_of_fonts_no_longer_drawn),
            ids_of_image_frames_no_longer_drawn: ak::Span::new(&ids_of_image_frames_no_longer_drawn),
            video_sink_handles: ak::Span::new(ids.video_sink_handles),
            clip_path_identities: ak::Span::new(ids.clip_path_identities),
            layer_filter_cache_keys: ak::Span::new(ids.layer_filter_cache_keys),
        };
        // SAFETY: The host outlives this, and reads the IDs during the call.
        unsafe { (self.0.set_drawn_resources)(self.host(), context_id.0, &raw const resources) };
    }

    /// Paints what no context shows into the surface, through a painter, which `paint` drives. A surface in memory is
    /// painted on the CPU, so its pixels match those of any other process that rasterizes the same.
    pub fn rasterize(
        &self,
        surface: &Rc<PaintingSurface>,
        resources: &DrawnResources,
        paint: impl FnOnce(&mut FfiRasterPainter),
    ) {
        let mut painter = std::mem::MaybeUninit::<FfiRasterPainter>::uninit();
        let mut painting = FfiCppObject::default();
        // SAFETY: The surface and the resources outlive the painting, which the host hands over with its painter.
        let painting = unsafe {
            (self.0.begin_rasterization)(Rc::as_ptr(surface), resources, painter.as_mut_ptr(), &raw mut painting);
            paint(painter.assume_init_mut());
            CppObject::adopt(painting)
        };
        drop(painting);
        self.flush(surface);
    }

    pub fn create_canvas_2d_surface(
        &self,
        size: IntSize,
        alpha: bool,
        in_memory: bool,
        color_space: Web_Bindings_PredefinedColorSpace,
    ) -> Option<Rc<PaintingSurface>> {
        // SAFETY: The host outlives this, and hands over a new surface or null.
        unsafe {
            PaintingSurface::adopted_from_ffi((self.0.create_canvas_2d_surface)(
                self.host(),
                size,
                alpha,
                in_memory,
                color_space,
            ))
        }
    }

    pub fn with_canvas_2d_resources(
        &self,
        client: WebContentClientId,
        resources: Option<&DrawnResources>,
        draw: impl FnOnce(),
    ) {
        let Some(resources) = resources else {
            return draw();
        };
        // SAFETY: The host outlives this, and the resources outlive the drawing with them.
        unsafe { (self.0.set_canvas_2d_resources)(self.host(), client.0, resources) };
        draw();
        // SAFETY: The host outlives this.
        unsafe { (self.0.set_canvas_2d_resources)(self.host(), client.0, std::ptr::null()) };
    }

    pub fn begin_canvas_2d_painting(
        &self,
        client: WebContentClientId,
        surface: &Rc<PaintingSurface>,
    ) -> Canvas2DPainter {
        let mut painter = std::mem::MaybeUninit::<FfiRasterPainter>::uninit();
        // SAFETY: The host outlives this, the surface is live, and the host writes the painter, whose painting it ends
        // when handed its context.
        unsafe {
            (self.0.begin_canvas_2d_painting)(self.host(), client.0, Rc::as_ptr(surface), painter.as_mut_ptr());
            let painter = painter.assume_init();
            let owner = CppObject::adopt(FfiCppObject {
                object: painter.context,
                destroy: Some(self.0.end_painting),
            });
            Canvas2DPainter {
                painter,
                _owner: owner.expect("the host made a painter"),
            }
        }
    }

    pub fn canvas_2d_took_up_video_frame_on_gpu(&self, client: WebContentClientId) -> bool {
        // SAFETY: The host outlives this.
        unsafe { (self.0.canvas_2d_took_up_video_frame_on_gpu)(self.host(), client.0) }
    }

    pub fn write_pixels(
        &self,
        surface: &Rc<PaintingSurface>,
        pixels: &[u32],
        position: IntPoint,
        size: IntSize,
        color_space: Web_Bindings_PredefinedColorSpace,
    ) {
        assert_eq!(pixels.len(), size.width as usize * size.height as usize);
        // SAFETY: The surface is live, and the host reads the pixels during the call.
        unsafe {
            (self.0.write_pixels)(Rc::as_ptr(surface), ak::Span::new(pixels), position, size, color_space);
        }
    }

    pub fn write_image_frame(&self, surface: &Rc<PaintingSurface>, frame: &ImageFrameHandle, position: IntPoint) {
        // SAFETY: The surface and the frame are live.
        unsafe { (self.0.write_image_frame)(Rc::as_ptr(surface), frame.as_raw().cast(), position) };
    }

    /// Answers the size of the frame, unless its pixels could not be read, or there is no room for them.
    pub(crate) fn read_image_frame(&self, frame: &ImageFrameHandle, pixels: &dyn MappedMemory) -> Option<IntSize> {
        // SAFETY: The frame is live, and the mapping holds as many writable bytes.
        unsafe { (self.0.read_image_frame)(frame.as_raw().cast(), pixels.as_mut_ptr(), pixels.len()) }
            .then(|| frame.size())
    }

    pub(crate) fn webgl_drawing_buffer_size(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<IntSize> {
        let mut size = IntSize::default();
        // SAFETY: The host outlives this and writes the size during the call.
        unsafe { (self.0.webgl_drawing_buffer_size)(self.host(), client.0, canvas_id, &raw mut size) }.then_some(size)
    }
}

impl WebGLHost for RasterHost {
    type Pixels = ConvertedPixels;
    type VideoFrame = Arc<VideoFrame>;
    type Image = CppObject;

    fn gl_proc_address(&self, name: &CStr) -> *const c_void {
        // SAFETY: The host outlives this, and reads the name during the call.
        unsafe { (self.0.gl_proc_address)(self.host(), name.as_ptr()) }
    }

    fn allocate_canvas_id(&self) -> CanvasId {
        CanvasId(self.2.reserve_ids(1))
    }

    fn create_webgl_context(&self, client: WebContentClientId, canvas_id: CanvasId, options: ContextOptions) -> bool {
        // SAFETY: The host outlives this.
        unsafe { (self.0.create_webgl_context)(self.host(), client.0, canvas_id, options) }
    }

    fn destroy_webgl_context(&self, client: WebContentClientId, canvas_id: CanvasId) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.destroy_webgl_context)(self.host(), client.0, canvas_id) };
        self.2.remove(client, canvas_id);
    }

    fn make_webgl_context_current(&self, client: WebContentClientId, canvas_id: CanvasId) -> DefaultBuffers {
        let mut defaults = DefaultBuffers::default();
        // SAFETY: The host outlives this, and writes the default buffers.
        unsafe { (self.0.make_webgl_context_current)(self.host(), client.0, canvas_id, &raw mut defaults) };
        defaults
    }

    fn resolve_webgl_drawing_buffer(&self, client: WebContentClientId, canvas_id: CanvasId) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.resolve_webgl_drawing_buffer)(self.host(), client.0, canvas_id) };
    }

    fn set_webgl_drawing_buffer_size(&self, client: WebContentClientId, canvas_id: CanvasId, size: IntSize) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.set_webgl_drawing_buffer_size)(self.host(), client.0, canvas_id, size) };
    }

    fn present_webgl_context(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
        preserve_drawing_buffer: bool,
        show_presented_frame: bool,
    ) -> PresentOutcome {
        let mut shown = FfiCanvasSurface {
            painting_surface: std::ptr::null(),
            presentable_surface: std::ptr::null(),
        };
        // SAFETY: The host outlives this, and lends the live surface it writes unless there is no drawing buffer.
        unsafe {
            let outcome = (self.0.present_webgl_context)(
                self.host(),
                client.0,
                canvas_id,
                preserve_drawing_buffer,
                show_presented_frame,
                &raw mut shown,
            );
            if outcome == PresentOutcome::NoDrawingBuffer {
                return outcome;
            }
            if let Some(surface) = PresentableSurface::retained_from_ffi(shown.presentable_surface) {
                self.2.show(client, canvas_id, &surface);
            } else {
                let surface = PaintingSurface::retained_from_ffi(shown.painting_surface);
                self.2.show(client, canvas_id, &surface);
            }
            outcome
        }
    }

    unsafe fn read_back_webgl_drawing_buffer(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
        from_presented_frame: bool,
        rect: IntRect,
        pixels: *mut u8,
        pixels_size: usize,
    ) -> Option<IntSize> {
        let mut size = IntSize::default();
        // SAFETY: The host outlives this, the caller passes as many writable bytes, and the host writes the size.
        unsafe {
            (self.0.read_back_webgl_drawing_buffer)(
                self.host(),
                client.0,
                canvas_id,
                from_presented_frame,
                rect,
                pixels,
                pixels_size,
                &raw mut size,
            )
        }
        .then_some(size)
    }

    fn webgl_context_loss(&self, client: WebContentClientId, canvas_id: CanvasId) -> ContextLoss {
        // SAFETY: The host outlives this.
        unsafe { (self.0.webgl_context_loss)(self.host(), client.0, canvas_id) }
    }

    fn idle_webgl_context_loss(&self, client: WebContentClientId, canvas_id: CanvasId) -> ContextLoss {
        // SAFETY: The host outlives this.
        unsafe { (self.0.idle_webgl_context_loss)(self.host(), client.0, canvas_id) }
    }

    fn webgl_can_copy_images_into_textures(&self, client: WebContentClientId, canvas_id: CanvasId) -> bool {
        // SAFETY: The host outlives this.
        unsafe { (self.0.webgl_can_copy_images_into_textures)(self.host(), client.0, canvas_id) }
    }

    fn held_video_frame(
        &self,
        client: WebContentClientId,
        sink_handle: VideoSinkHandle,
        generation: u64,
    ) -> Option<(Arc<VideoFrame>, IntSize)> {
        let frame = self.1.held_frame(client, sink_handle, generation)?;
        let size = IntSize {
            width: frame.width() as i32,
            height: frame.height() as i32,
        };
        Some((frame, size))
    }

    fn canvas_2d_image(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<(CppObject, IntSize)> {
        let surface = self.surface_drawn_by_canvas_2d(client, canvas_id)?;
        let mut image = FfiCppObject::default();
        // SAFETY: The surface is live, and the host writes an image or null.
        unsafe { (self.0.surface_image)(Rc::as_ptr(&surface), &raw mut image) };
        // SAFETY: The host handed the image over, if there is one.
        unsafe { CppObject::adopt(image) }.map(|image| (image, surface.size()))
    }

    fn video_frame_image(&self, frame: &Arc<VideoFrame>) -> Option<CppObject> {
        let mut image = FfiCppObject::default();
        // SAFETY: The host outlives this, `frame` borrows an `Arc` of the frame, and the host writes an image or null.
        unsafe { (self.0.video_frame_image)(self.host(), Arc::as_ptr(frame), &raw mut image) };
        // SAFETY: The host handed the image over, if there is one.
        unsafe { CppObject::adopt(image) }
    }

    fn copy_image_into_bound_texture(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
        image: &CppObject,
        copy: ImageCopy,
    ) -> bool {
        // SAFETY: The host outlives this, and the image is one it made.
        unsafe { (self.0.copy_image_into_bound_texture)(self.host(), client.0, canvas_id, image.as_ptr(), copy) }
    }

    fn convert_image_source(
        &self,
        client: WebContentClientId,
        source: ImageSource,
        conversion: ImageConversion,
    ) -> ImageConversionOutcome<ConvertedPixels> {
        let image_frame;
        let held_video_frame;
        let canvas_2d_surface;
        let no_source = FfiImageSource {
            image_frame: std::ptr::null(),
            canvas_2d_surface: std::ptr::null(),
            video_frame: std::ptr::null(),
        };
        let source = match source {
            ImageSource::RegisteredImageFrame(id) => {
                image_frame = self.4.image_frame(client, id.0);
                let Some(image_frame) = &image_frame else {
                    return ImageConversionOutcome::UnknownImageFrame;
                };
                FfiImageSource {
                    image_frame: image_frame.as_raw().cast(),
                    ..no_source
                }
            }
            ImageSource::Canvas2D(canvas_id) => {
                canvas_2d_surface = self.surface_drawn_by_canvas_2d(client, canvas_id);
                let Some(surface) = &canvas_2d_surface else {
                    return ImageConversionOutcome::Failed;
                };
                FfiImageSource {
                    canvas_2d_surface: Rc::as_ptr(surface),
                    ..no_source
                }
            }
            ImageSource::HeldVideoFrame {
                sink_handle,
                generation,
            } => {
                held_video_frame = self.held_video_frame(client, sink_handle, generation);
                FfiImageSource {
                    video_frame: held_video_frame
                        .as_ref()
                        .map_or(std::ptr::null(), |(frame, _)| Arc::as_ptr(frame)),
                    ..no_source
                }
            }
        };
        let conversion = FfiImageConversion {
            export_format: conversion.export_format as u8,
            flip_y: conversion.flip_y,
            premultiply_alpha: conversion.premultiply_alpha,
        };
        let mut converted = FfiConvertedPixels {
            pixels: FfiCppObject::default(),
            data: std::ptr::null(),
            size: 0,
            width: 0,
            height: 0,
        };
        // SAFETY: The host outlives this, and writes the converted pixels where it answers that it converted them.
        let is_converted = unsafe {
            (self.0.convert_image_source_for_webgl)(self.host(), client.0, source, conversion, &raw mut converted)
        };
        if !is_converted {
            return ImageConversionOutcome::Failed;
        }
        // SAFETY: The host handed the pixels over.
        let owner = unsafe { CppObject::adopt(converted.pixels) }.expect("converted pixels have an owner");
        ImageConversionOutcome::Converted {
            pixels: ConvertedPixels {
                _owner: owner,
                data: converted.data,
                size: converted.size,
            },
            width: converted.width,
            height: converted.height,
        }
    }
}

impl RasterHost {
    /// The GPU that the main thread's Skia context paints with on Direct3D 12, where it does.
    pub fn window_server_gpu_device(&self) -> Option<FfiWindowServerGpuDevice> {
        let mut device = FfiWindowServerGpuDevice {
            adapter: std::ptr::null_mut(),
            queue: std::ptr::null_mut(),
            backend_context: std::ptr::null(),
        };
        // SAFETY: The host outlives this, and writes the device where it answers true.
        unsafe { (self.0.window_server_gpu_device)(self.host(), &raw mut device) }.then_some(device)
    }

    /// A surface over a buffer of a swap chain, which the surface holds a reference to.
    ///
    /// # Safety
    ///
    /// `resource` must be a live `ID3D12Resource` of the size.
    pub unsafe fn wrap_d3d12_resource_as_surface(
        &self,
        resource: *mut c_void,
        size: IntSize,
    ) -> Option<Rc<PaintingSurface>> {
        // SAFETY: The host outlives this, the caller passes a live resource, and the host hands over a new surface or
        // null.
        unsafe {
            PaintingSurface::adopted_from_ffi((self.0.wrap_d3d12_resource_as_surface)(self.host(), resource, size))
        }
    }

    pub fn flush_surface_for_presentation(&self, surface: &Rc<PaintingSurface>) {
        // SAFETY: The surface is live.
        unsafe { (self.0.flush_surface_for_presentation)(Rc::as_ptr(surface)) };
    }

    pub fn finish_gpu_work(&self) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.finish_gpu_work)(self.host()) };
    }
}
