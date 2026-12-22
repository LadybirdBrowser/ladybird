/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The mechanism that presenting a frame drives in the C++ around the core: Skia surfaces and the painter, the backing
//! stores of each context, the surfaces the window server shows, the media that live content comes from, GPU
//! submission, and the display ticks. None of these calls comes back into the core before it returns.

use crate::backing_stores::{FfiNewStore, NewStore, Publication, SharedImageToPublish, StoreKind};
use crate::core::video_sinks::VideoSinks;
use crate::cpp_object::{CppObject, FfiCppObject};
use crate::host::WebContentClientId;
use crate::surfaces::painting_surface::{PaintingSurface, PixelRange, TargetState};
use crate::surfaces::presentable_surface::{PresentableSurface, PresentableSurfacePool};
use crate::webgl::host::{
    ContextOptions, DefaultBuffers, ImageConversion, ImageConversionOutcome, ImageCopy, PresentOutcome, WebGLHost,
};
use crate::window_server::{VideoFrameForWindowServer, frame_has_surface};
use ak::time::MonotonicTime;
use libcompositing_rust::display_list::canvas_2d_replay::{Canvas2DPixelWrite, Canvas2DState};
use libcompositing_rust::display_list::commands::VideoSinkHandle;
use libcompositing_rust::display_list::commands::{
    Canvas2DColorSpace, CanvasId, CompositorContextId, ImageFrameResourceId,
};
use libcompositing_rust::display_list::replay::{OpaqueSurface, OpaqueVideoFrame};
use libcompositing_rust::display_list::storage::{
    ListChunk, PackedChunkSize, receive_packed_chunks_from_shared_memory,
};
use libcompositing_rust::host::FfiRasterPainter;
use libcompositing_rust::ipc_types::{Core_AnonymousBuffer, Gfx_AlphaType, Web_Bindings_PredefinedColorSpace};
use libcompositing_rust::webgl::ImageSource;
use libgfx_rust::{Color, IntPoint, IntRect, IntSize};
use libmedia_rust::video_frame::VideoFrame;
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

#[repr(C)]
pub struct FfiCanvasContent {
    pub id: u64,
    pub content_generation: u64,
    /// The surface the canvas presents from, lent for the call, or null where the window server cannot show it.
    pub presentable_surface: *const PresentableSurface,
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

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct FfiImageFrameContent {
    pub id: u64,
    pub pixel_generation: u64,
    /// How many times brighter than SDR white the image gets with its gain map on a display with room for it. At most
    /// 1 for an image without a gain map.
    pub gain_map_headroom: f32,
}

/// The live content of a context that the host keeps, as it is now: the canvases asked about that have a surface, and
/// every image frame the resources of the context hold.
#[repr(C)]
pub struct FfiLiveContent<'a> {
    pub canvases: ak::Span<'a, FfiCanvasContent>,
    pub image_frames: ak::Span<'a, FfiImageFrameContent>,
}

#[derive(Clone, Debug)]
pub struct CanvasContent {
    pub content_generation: u64,
    /// The surface the canvas presents from, which the window server can show as it is where it is one the window
    /// server can show.
    pub presentable_surface: Option<Rc<PresentableSurface>>,
}

#[derive(Clone, Debug)]
pub struct VideoSinkContent {
    pub handle: u64,
    pub frame_id: u64,
    /// Whether the frame is in a surface the window server can show as it is.
    pub frame_has_surface: bool,
    pub frame: Option<Rc<VideoFrameForWindowServer>>,
}

/// The live content of a context as it is now: the canvases asked about that have a surface by ID, every video sink the
/// context draws by its handle, and the pixel generation of every image frame by ID.
#[derive(Clone, Default, Debug)]
pub struct LiveContent {
    pub canvases: HashMap<u64, CanvasContent>,
    pub video_sinks: HashMap<u64, VideoSinkContent>,
    pub image_frames: HashMap<u64, FfiImageFrameContent>,
}

/// What the display list and the visual context tree of a context draw, by their IDs: the fonts and the image frames,
/// which the host keeps for the context, the video sinks, the identities of the paths that the clips of the tree clip
/// to, and the keys of the layers of the tree that hold a filter or a backdrop filter, whose clip paths and layer
/// filters the host keeps. Lent for the call it is handed to.
#[repr(C)]
pub struct FfiDrawnResources<'a> {
    pub keep_described_fonts: bool,
    pub font_ids: ak::Span<'a, u64>,
    pub image_frame_ids: ak::Span<'a, u64>,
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

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiCanvas2DPainter {
    pub painter: FfiRasterPainter,
    pub canvas_host: *mut c_void,
    /// Answers the surface that holds the content of a canvas of the client as of what was painted so far, lent for as
    /// long as nothing is painted or presented, or null.
    pub canvas_surface: unsafe extern "C" fn(*mut c_void, CanvasId) -> *const PaintingSurface,
    pub clear: unsafe extern "C" fn(*mut c_void, Color),
    pub put_image_frame: unsafe extern "C" fn(*mut c_void, ImageFrameResourceId, IntPoint),
    pub put_pixels: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u32>, IntPoint, IntSize, Canvas2DColorSpace),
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
    /// Arguments: the context, the kind and size of the store, and where the store is written.
    pub create_store: unsafe extern "C" fn(*mut c_void, u64, StoreKind, IntSize, *mut FfiNewStore) -> bool,
    /// Arguments: the presentation, the context, whether the stores were added to those it has rather than replacing
    /// them, and the stores with their images, which it takes over.
    pub publish_stores: unsafe extern "C" fn(*mut c_void, u64, u64, bool, ak::Span<'_, i32>, ak::Span<'_, *mut c_void>),
    /// Arguments: the presentation, the context, and the stores that it no longer has.
    pub retire_published_stores: unsafe extern "C" fn(*mut c_void, u64, u64, ak::Span<'_, i32>),

    /// A new surface of the size, made like the one given, or for the GPU the compositor renders with where none is
    /// given, with one reference that the caller takes over, or null where none could be made.
    pub create_presentable_surface:
        unsafe extern "C" fn(*mut c_void, IntSize, *const PaintingSurface, PixelRange) -> *const PresentableSurface,

    pub set_iosurface_content_headroom: unsafe extern "C" fn(*mut c_void, f32),

    pub live_content: unsafe extern "C" fn(
        *mut c_void,
        u64,
        ak::Span<'_, u64>,
        *mut c_void,
        unsafe extern "C" fn(*mut c_void, *const FfiLiveContent<'_>),
    ),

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
    pub forget_images_of_image_frames: unsafe extern "C" fn(*mut c_void, u64),
    pub log_presented_frame: unsafe extern "C" fn(*mut c_void, u64, IntRect),
    /// Calls `compositor_core_presented_store_released` on a later turn.
    pub release_store_later: unsafe extern "C" fn(*mut c_void, u64, i32),

    /// Arguments: whether the display is known, the display, and its refresh rate.
    pub request_vsync: unsafe extern "C" fn(*mut c_void, bool, u64, f64),
    pub most_recent_tick_time: unsafe extern "C" fn(*mut c_void, bool, u64, i64, f64, *mut i64) -> bool,
    /// Arguments: whether the display is known, and the display.
    pub did_receive_input_that_next_frame_shows: unsafe extern "C" fn(*mut c_void, bool, u64),

    pub shared_memory_mapper: FfiSharedMemoryMapper,
    /// Arguments: the context, and the ids of the image frames that a display list or a visual context tree draws.
    /// Has the context hold those it lacks of the image frames its client registered, and answers whether it then
    /// holds all of them.
    pub take_registered_image_frames: unsafe extern "C" fn(*mut c_void, u64, ak::Span<'_, u64>) -> bool,
    /// Arguments: the context, and what it draws. The host lets go of what it kept for the context that it no longer
    /// draws.
    pub set_drawn_resources: unsafe extern "C" fn(*mut c_void, u64, *const FfiDrawnResources<'_>),
    /// Arguments: the context, and the ids of the fonts that a display list draws. Answers whether the host holds all
    /// of them for the context.
    pub context_holds_fonts: unsafe extern "C" fn(*mut c_void, u64, ak::Span<'_, u64>) -> bool,
    /// Arguments: the client, the token it staged the rasterization under, and the fonts and image frames the display
    /// list draws. Answers whether the rasterization is staged with all of them. A staged rasterization draws no video
    /// frames, so the sinks are not asked about.
    pub staged_rasterization_has_resources:
        unsafe extern "C" fn(*mut c_void, u64, u64, ak::Span<'_, u64>, ak::Span<'_, u64>) -> bool,
    /// Writes the painter that paints into the snapshot, or else into the target bitmap of the staged rasterization,
    /// with its resources, until `finish_staged_rasterization`. Answers false for a target that cannot be painted into.
    pub begin_staged_rasterization:
        unsafe extern "C" fn(*mut c_void, u64, u64, *const PaintingSurface, *mut FfiRasterPainter) -> bool,
    /// Ends the painting that began, flushes it into the target, and drops what was staged.
    pub finish_staged_rasterization: unsafe extern "C" fn(*mut c_void, u64, u64),

    /// Arguments: the client, and a canvas. Answers the surface that the canvas shows, lent for the call, or null where
    /// the client has no canvas under the ID that shows anything.
    pub canvas_surface: unsafe extern "C" fn(*mut c_void, u64, CanvasId) -> *const PaintingSurface,
    /// Arguments: the client, a canvas, and the surface with the new content that the canvas shows, or null for a canvas
    /// that shows nothing.
    pub set_canvas_surface: unsafe extern "C" fn(*mut c_void, u64, CanvasId, *const PresentableSurface),
    /// Reserves canvas IDs that name nothing else, as many as asked for, and answers the first of them.
    pub reserve_canvas_ids: unsafe extern "C" fn(*mut c_void, u64) -> u64,
    /// Arguments: the client, the canvas, the size of the context, whether it has alpha, whether it will be read
    /// frequently, and the color space of its pixels. Answers whether the context could be made.
    pub create_canvas_2d_context: unsafe extern "C" fn(
        *mut c_void,
        u64,
        CanvasId,
        IntSize,
        bool,
        bool,
        Web_Bindings_PredefinedColorSpace,
    ) -> bool,
    pub destroy_canvas_2d_context: unsafe extern "C" fn(*mut c_void, u64, CanvasId),
    /// Arguments: the client, the canvas, the rect, the alpha type and the color space of the pixels, where they go,
    /// how many bytes fit there, and where the size of what was read is written.
    pub read_back_canvas_2d_pixels: unsafe extern "C" fn(
        *mut c_void,
        u64,
        CanvasId,
        IntRect,
        u8,
        Web_Bindings_PredefinedColorSpace,
        *mut u8,
        usize,
        *mut IntSize,
    ) -> bool,
    /// Arguments: the client, the canvas of a context it made, and where the painter is written. The painting lasts
    /// until `end_canvas_2d_painting`.
    pub begin_canvas_2d_painting: unsafe extern "C" fn(*mut c_void, u64, CanvasId, *mut FfiCanvas2DPainter),
    /// Answers whether the painting read pixels on the GPU that change outside Skia: a video frame or a WebGL canvas.
    pub end_canvas_2d_painting: unsafe extern "C" fn(*mut c_void) -> bool,
    /// Arguments: the client and the canvas. Makes what the context drew the content the canvas shows, and answers
    /// whether it could.
    pub present_canvas_2d_context: unsafe extern "C" fn(*mut c_void, u64, CanvasId) -> bool,
    /// Arguments: the client and the canvas. Answers whether the canvas now shows the surface its context draws into
    /// and holds no other.
    pub stop_double_buffering_canvas_2d_context: unsafe extern "C" fn(*mut c_void, u64, CanvasId) -> bool,
    /// Arguments: the client and the canvas. Answers whether the canvas presents from surfaces of its own again.
    pub resume_double_buffering_canvas_2d_context: unsafe extern "C" fn(*mut c_void, u64, CanvasId) -> bool,
    /// Arguments: the client and canvases of its contexts. Submits the GPU work drawn into their surfaces.
    pub flush_canvas_2d_contexts: unsafe extern "C" fn(*mut c_void, u64, ak::Span<'_, CanvasId>),

    /// Answers the address of the GL function of the name, or null.
    pub gl_proc_address: unsafe extern "C" fn(*mut c_void, *const c_char) -> *const c_void,
    /// Arguments: the client, the canvas, and what its context is made with. Answers whether a GL context with a
    /// drawing buffer could be made.
    pub create_webgl_context: unsafe extern "C" fn(*mut c_void, u64, CanvasId, ContextOptions) -> bool,
    pub destroy_webgl_context: unsafe extern "C" fn(*mut c_void, u64, CanvasId),
    /// Makes the GL context of the client's canvas current, and writes its default framebuffer and renderbuffer.
    pub make_webgl_context_current: unsafe extern "C" fn(*mut c_void, u64, CanvasId, *mut DefaultBuffers),
    pub resolve_webgl_drawing_buffer: unsafe extern "C" fn(*mut c_void, u64, CanvasId),
    pub set_webgl_drawing_buffer_size: unsafe extern "C" fn(*mut c_void, u64, CanvasId, IntSize),
    pub webgl_drawing_buffer_size: unsafe extern "C" fn(*mut c_void, u64, CanvasId, *mut IntSize) -> bool,
    /// Arguments: the client, the canvas, whether the drawing buffer is preserved, and whether the frame presented last
    /// goes on being shown where there is one.
    pub present_webgl_context: unsafe extern "C" fn(*mut c_void, u64, CanvasId, bool, bool) -> PresentOutcome,
    /// Arguments: the client, the canvas, whether the frame presented last is read rather than the drawing buffer, the
    /// rect, where the pixels go, how many bytes fit there, and where the size of what was read is written.
    pub read_back_webgl_drawing_buffer:
        unsafe extern "C" fn(*mut c_void, u64, CanvasId, bool, IntRect, *mut u8, usize, *mut IntSize) -> bool,
    pub webgl_can_copy_images_into_textures: unsafe extern "C" fn(*mut c_void, u64, CanvasId) -> bool,
    /// Arguments: the client, an image frame it registered, and where the frame's size is written. Answers false where
    /// the client has registered no frame under the id.
    pub image_frame_size_for_capture:
        unsafe extern "C" fn(*mut c_void, u64, ImageFrameResourceId, *mut IntSize) -> bool,
    /// Arguments: the client, an image frame it registered, where the premultiplied sRGB pixels go, how many bytes fit
    /// there, and where the size of what was read is written.
    pub read_image_frame_for_capture:
        unsafe extern "C" fn(*mut c_void, u64, ImageFrameResourceId, *mut u8, usize, *mut IntSize) -> bool,
    /// Drops the image that the 2D canvases of the client made from a frame of the video sink, which is gone.
    pub forget_canvas_2d_image_of_video_sink: unsafe extern "C" fn(*mut c_void, u64, u64),
    /// Writes an image of the frame on the GPU, which is null where there cannot be one.
    /// Arguments: the client, and the canvas of a 2D context. Writes its content as an image, and its size.
    pub canvas_2d_image: unsafe extern "C" fn(*mut c_void, u64, CanvasId, *mut FfiCppObject, *mut IntSize) -> bool,
    pub video_frame_image: unsafe extern "C" fn(*mut c_void, *const VideoFrame, *mut FfiCppObject),
    pub copy_image_into_bound_texture: unsafe extern "C" fn(*mut c_void, u64, CanvasId, *mut c_void, ImageCopy) -> bool,
    pub convert_image_source_for_webgl: unsafe extern "C" fn(
        *mut c_void,
        u64,
        FfiImageSource,
        FfiImageConversion,
        *mut FfiConvertedPixels,
    ) -> FfiImageConversionOutcome,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiImageSource {
    pub is_held_video_frame: bool,
    pub is_canvas_2d: bool,
    pub id: u64,
    /// The held video frame, lent for the call, which is null where the client holds none.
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

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FfiImageConversionOutcome {
    Converted,
    UnknownImageFrame,
    Failed,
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
        #[cfg(unix)]
        let descriptor = std::os::fd::IntoRawFd::into_raw_fd(file);
        #[cfg(windows)]
        let descriptor = std::os::windows::io::IntoRawHandle::into_raw_handle(file);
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

    pub fn fill_with_zeros(&self) {
        // SAFETY: The mapping holds as many writable bytes.
        unsafe { self.data.write_bytes(0, self.len) };
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        // SAFETY: The mapping came from the host, and nothing uses it after this.
        unsafe { (self.unmap)(self.mapping.as_ptr()) };
    }
}

#[derive(Clone)]
pub struct RasterHost(FfiRasterHost, Rc<VideoSinks>);

impl RasterHost {
    /// # Safety
    ///
    /// `ffi.host` must outlive the `RasterHost`, and none of its entry points may call back into the core.
    pub unsafe fn new(ffi: FfiRasterHost, video_sinks: Rc<VideoSinks>) -> Self {
        Self(ffi, video_sinks)
    }

    fn host(&self) -> *mut c_void {
        self.0.host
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
        pixels: &SharedMemory,
    ) -> Option<IntSize> {
        let mut size = IntSize::default();
        // SAFETY: The surface is live, the mapping holds as many writable bytes, and the host writes the size.
        unsafe {
            (self.0.read_back_surface)(
                Rc::as_ptr(surface),
                rect,
                alpha_type as u8,
                color_space,
                pixels.as_ptr(),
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
        let mut store = FfiNewStore::default();
        // SAFETY: The host outlives this, and writes the store it made.
        if !unsafe { (self.0.create_store)(self.host(), context_id.0, kind, size, &raw mut store) } {
            return None;
        }
        // SAFETY: The host handed the store over.
        unsafe { NewStore::adopt(store) }
    }

    pub fn publish_stores(
        &self,
        presentation_id: u64,
        context_id: CompositorContextId,
        added: bool,
        publication: Publication,
    ) {
        let shared_images: Vec<*mut c_void> = publication
            .shared_images
            .into_iter()
            .map(SharedImageToPublish::into_raw)
            .collect();
        // SAFETY: The host outlives this, and takes the images over.
        unsafe {
            (self.0.publish_stores)(
                self.host(),
                presentation_id,
                context_id.0,
                added,
                ak::Span::new(&publication.bitmap_ids),
                ak::Span::new(&shared_images),
            );
        }
    }

    pub fn retire_published_stores(&self, presentation_id: u64, context_id: CompositorContextId, bitmap_ids: &[i32]) {
        // SAFETY: The host outlives this.
        unsafe {
            (self.0.retire_published_stores)(self.host(), presentation_id, context_id.0, ak::Span::new(bitmap_ids));
        }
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
        let surface = pool.surface_for_next_content(size, self.0.gpu_backend_context, || {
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
        unsafe extern "C" fn receive(receiver: *mut c_void, content: *const FfiLiveContent<'_>) {
            // SAFETY: The receiver is the content below, and the host lends what it found for the call.
            let (receiver, content) = unsafe { (&mut *receiver.cast::<LiveContent>(), &*content) };
            receiver.canvases = content
                .canvases
                .as_slice()
                .iter()
                .map(|canvas| {
                    let content = CanvasContent {
                        content_generation: canvas.content_generation,
                        // SAFETY: The host lends a live surface, of which this takes a reference of its own.
                        presentable_surface: unsafe {
                            PresentableSurface::retained_from_ffi(canvas.presentable_surface)
                        },
                    };
                    (canvas.id, content)
                })
                .collect();
            receiver.image_frames = content
                .image_frames
                .as_slice()
                .iter()
                .map(|image| (image.id, *image))
                .collect();
        }
        let mut content = LiveContent::default();
        // SAFETY: The host outlives this, and answers synchronously.
        unsafe {
            (self.0.live_content)(
                self.host(),
                context_id.0,
                ak::Span::new(canvas_ids),
                (&raw mut content).cast(),
                receive,
            );
        }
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

    /// The surface that the canvas of the client shows now, if it shows one.
    pub fn canvas_surface(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<Rc<PaintingSurface>> {
        // SAFETY: The host outlives this, and lends a live surface or null.
        unsafe {
            let surface = (self.0.canvas_surface)(self.host(), client.0, canvas_id);
            (!surface.is_null()).then(|| PaintingSurface::retained_from_ffi(surface))
        }
    }

    /// Has the canvas of the client show the new content of the surface, or nothing.
    pub fn set_canvas_surface(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
        surface: Option<&Rc<PresentableSurface>>,
    ) {
        let surface = surface.map_or(std::ptr::null(), Rc::as_ptr);
        // SAFETY: The host outlives this, and the surface is live.
        unsafe { (self.0.set_canvas_surface)(self.host(), client.0, canvas_id, surface) };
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

    pub fn forget_images_of_image_frames(&self, context_id: CompositorContextId) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.forget_images_of_image_frames)(self.host(), context_id.0) };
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

    pub fn take_registered_image_frames(&self, context_id: CompositorContextId, image_frame_ids: &[u64]) -> bool {
        // SAFETY: The host outlives this, and reads the ids during the call.
        unsafe { (self.0.take_registered_image_frames)(self.host(), context_id.0, ak::Span::new(image_frame_ids)) }
    }

    pub fn set_drawn_resources(&self, context_id: CompositorContextId, resources: &FfiDrawnResources<'_>) {
        // SAFETY: The host outlives this, and reads the IDs during the call.
        unsafe { (self.0.set_drawn_resources)(self.host(), context_id.0, resources) };
    }

    pub fn context_holds_fonts(&self, context_id: CompositorContextId, font_ids: &[u64]) -> bool {
        // SAFETY: The host outlives this, and reads the ids during the call.
        unsafe { (self.0.context_holds_fonts)(self.host(), context_id.0, ak::Span::new(font_ids)) }
    }

    pub fn staged_rasterization_has_resources(
        &self,
        client: u64,
        token: u64,
        font_ids: &[u64],
        image_frame_ids: &[u64],
    ) -> bool {
        // SAFETY: The host outlives this, and reads the IDs during the call.
        unsafe {
            (self.0.staged_rasterization_has_resources)(
                self.host(),
                client,
                token,
                ak::Span::new(font_ids),
                ak::Span::new(image_frame_ids),
            )
        }
    }

    /// Drops what the client staged under the token, without painting it.
    pub fn discard_staged_rasterization(&self, client: u64, token: u64) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.finish_staged_rasterization)(self.host(), client, token) };
    }

    /// Paints into `snapshot`, or else into the target bitmap of a staged rasterization, through a painter, which
    /// `paint` drives, and drops what was staged. Answers whether the target was painted.
    pub fn rasterize_staged(
        &self,
        client: u64,
        token: u64,
        snapshot: Option<&Rc<PaintingSurface>>,
        paint: impl FnOnce(&mut FfiRasterPainter),
    ) -> bool {
        let mut painter = std::mem::MaybeUninit::<FfiRasterPainter>::uninit();
        let snapshot = snapshot.map_or(std::ptr::null(), Rc::as_ptr);
        // SAFETY: The host outlives this, the snapshot is live, and the host writes the painter where it answers true.
        let began =
            unsafe { (self.0.begin_staged_rasterization)(self.host(), client, token, snapshot, painter.as_mut_ptr()) };
        if began {
            // SAFETY: The host wrote the painter.
            paint(unsafe { painter.assume_init_mut() });
        }
        // SAFETY: The host outlives this.
        unsafe { (self.0.finish_staged_rasterization)(self.host(), client, token) };
        began
    }

    pub fn reserve_canvas_ids(&self, count: u64) -> u64 {
        // SAFETY: The host outlives this.
        unsafe { (self.0.reserve_canvas_ids)(self.host(), count) }
    }

    pub fn create_canvas_2d_context(
        &self,
        client: u64,
        canvas_id: CanvasId,
        size: IntSize,
        alpha: bool,
        will_read_frequently: bool,
        color_space: Web_Bindings_PredefinedColorSpace,
    ) -> bool {
        // SAFETY: The host outlives this.
        unsafe {
            (self.0.create_canvas_2d_context)(
                self.host(),
                client,
                canvas_id,
                size,
                alpha,
                will_read_frequently,
                color_space,
            )
        }
    }

    pub fn destroy_canvas_2d_context(&self, client: u64, canvas_id: CanvasId) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.destroy_canvas_2d_context)(self.host(), client, canvas_id) };
    }

    pub(crate) fn webgl_drawing_buffer_size(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<IntSize> {
        let mut size = IntSize::default();
        // SAFETY: The host outlives this and writes the size during the call.
        unsafe { (self.0.webgl_drawing_buffer_size)(self.host(), client.0, canvas_id, &raw mut size) }.then_some(size)
    }

    pub(crate) fn image_frame_size_for_capture(
        &self,
        client: WebContentClientId,
        image_frame_id: ImageFrameResourceId,
    ) -> Option<IntSize> {
        let mut size = IntSize::default();
        // SAFETY: The host outlives this and writes the size during the call.
        unsafe { (self.0.image_frame_size_for_capture)(self.host(), client.0, image_frame_id, &raw mut size) }
            .then_some(size)
    }

    pub(crate) fn read_image_frame_for_capture(
        &self,
        client: WebContentClientId,
        image_frame_id: ImageFrameResourceId,
        pixels: &SharedMemory,
    ) -> Option<IntSize> {
        let mut size = IntSize::default();
        // SAFETY: The host outlives this, the mapping holds as many writable bytes, and the host writes the size.
        unsafe {
            (self.0.read_image_frame_for_capture)(
                self.host(),
                client.0,
                image_frame_id,
                pixels.as_ptr(),
                pixels.len(),
                &raw mut size,
            )
        }
        .then_some(size)
    }

    pub fn read_back_canvas_2d_pixels(
        &self,
        client: u64,
        canvas_id: CanvasId,
        rect: IntRect,
        alpha_type: Gfx_AlphaType,
        color_space: Web_Bindings_PredefinedColorSpace,
        pixels: &SharedMemory,
    ) -> Option<IntSize> {
        let mut size = IntSize::default();
        // SAFETY: The host outlives this, the mapping holds as many writable bytes, and the host writes the size.
        unsafe {
            (self.0.read_back_canvas_2d_pixels)(
                self.host(),
                client,
                canvas_id,
                rect,
                alpha_type as u8,
                color_space,
                pixels.as_ptr(),
                pixels.len(),
                &raw mut size,
            )
        }
        .then_some(size)
    }

    pub fn begin_canvas_2d_painting(&self, client: WebContentClientId, canvas_id: CanvasId) -> Canvas2DPainting<'_> {
        let mut painter = std::mem::MaybeUninit::<FfiCanvas2DPainter>::uninit();
        // SAFETY: The host outlives this, and writes the painter.
        unsafe { (self.0.begin_canvas_2d_painting)(self.host(), client.0, canvas_id, painter.as_mut_ptr()) };
        Canvas2DPainting {
            raster: self,
            client,
            // SAFETY: The host wrote the painter.
            painter: unsafe { painter.assume_init() },
        }
    }

    pub fn try_present_canvas_2d_context(&self, client: u64, canvas_id: CanvasId) -> bool {
        // SAFETY: The host outlives this.
        unsafe { (self.0.present_canvas_2d_context)(self.host(), client, canvas_id) }
    }

    pub fn try_stop_double_buffering_canvas_2d_context(&self, client: u64, canvas_id: CanvasId) -> bool {
        // SAFETY: The host outlives this.
        unsafe { (self.0.stop_double_buffering_canvas_2d_context)(self.host(), client, canvas_id) }
    }

    pub fn try_resume_double_buffering_canvas_2d_context(&self, client: u64, canvas_id: CanvasId) -> bool {
        // SAFETY: The host outlives this.
        unsafe { (self.0.resume_double_buffering_canvas_2d_context)(self.host(), client, canvas_id) }
    }

    pub fn flush_canvas_2d_contexts(&self, client: u64, canvas_ids: &[CanvasId]) {
        // SAFETY: The host outlives this, and reads the IDs during the call.
        unsafe { (self.0.flush_canvas_2d_contexts)(self.host(), client, ak::Span::new(canvas_ids)) };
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
        CanvasId(self.reserve_canvas_ids(1))
    }

    fn create_webgl_context(&self, client: WebContentClientId, canvas_id: CanvasId, options: ContextOptions) -> bool {
        // SAFETY: The host outlives this.
        unsafe { (self.0.create_webgl_context)(self.host(), client.0, canvas_id, options) }
    }

    fn destroy_webgl_context(&self, client: WebContentClientId, canvas_id: CanvasId) {
        // SAFETY: The host outlives this.
        unsafe { (self.0.destroy_webgl_context)(self.host(), client.0, canvas_id) };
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
        // SAFETY: The host outlives this.
        unsafe {
            (self.0.present_webgl_context)(
                self.host(),
                client.0,
                canvas_id,
                preserve_drawing_buffer,
                show_presented_frame,
            )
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
        let mut image = FfiCppObject::default();
        let mut size = IntSize::default();
        // SAFETY: The host outlives this, and writes the image and its size where it answers true.
        let has_image =
            unsafe { (self.0.canvas_2d_image)(self.host(), client.0, canvas_id, &raw mut image, &raw mut size) };
        if !has_image {
            return None;
        }
        // SAFETY: The host handed the image over.
        unsafe { CppObject::adopt(image) }.map(|image| (image, size))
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
        let held_video_frame;
        let source = match source {
            ImageSource::RegisteredImageFrame(id) => FfiImageSource {
                is_held_video_frame: false,
                is_canvas_2d: false,
                id: id.0,
                video_frame: std::ptr::null(),
            },
            ImageSource::Canvas2D(canvas_id) => FfiImageSource {
                is_held_video_frame: false,
                is_canvas_2d: true,
                id: canvas_id.0,
                video_frame: std::ptr::null(),
            },
            ImageSource::HeldVideoFrame {
                sink_handle,
                generation,
            } => {
                held_video_frame = self.held_video_frame(client, sink_handle, generation);
                FfiImageSource {
                    is_held_video_frame: true,
                    is_canvas_2d: false,
                    id: sink_handle.0,
                    video_frame: held_video_frame
                        .as_ref()
                        .map_or(std::ptr::null(), |(frame, _)| Arc::as_ptr(frame)),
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
        let outcome = unsafe {
            (self.0.convert_image_source_for_webgl)(self.host(), client.0, source, conversion, &raw mut converted)
        };
        match outcome {
            FfiImageConversionOutcome::Converted => {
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
            FfiImageConversionOutcome::UnknownImageFrame => ImageConversionOutcome::UnknownImageFrame,
            FfiImageConversionOutcome::Failed => ImageConversionOutcome::Failed,
        }
    }
}

pub struct Canvas2DPainting<'a> {
    raster: &'a RasterHost,
    client: WebContentClientId,
    painter: FfiCanvas2DPainter,
}

impl Canvas2DPainting<'_> {
    /// Answers whether the tape drew.
    pub fn play_tape(&mut self, tape: &[u8], state: &mut Canvas2DState) -> bool {
        let FfiCanvas2DPainter {
            painter,
            canvas_host,
            canvas_surface,
            clear,
            put_image_frame,
            put_pixels,
        } = &mut self.painter;
        let held_video_frame = |sink_handle, generation| -> Option<OpaqueVideoFrame> {
            let (frame, _) = self.raster.held_video_frame(self.client, sink_handle, generation)?;
            Some(frame)
        };
        let canvas_surface = |canvas_id| -> Option<OpaqueSurface> {
            // SAFETY: The painting has not ended, and the host lends a live surface or null.
            let surface = unsafe {
                let surface = canvas_surface(*canvas_host, canvas_id);
                (!surface.is_null()).then(|| PaintingSurface::retained_from_ffi(surface))
            }?;
            Some(surface)
        };
        // SAFETY: The painting has not ended, and the host reads the pixels during the call.
        state.play_tape(tape, painter, held_video_frame, canvas_surface, |write| unsafe {
            match write {
                Canvas2DPixelWrite::Clear(color) => clear(*canvas_host, color),
                Canvas2DPixelWrite::PutImageFrame(id, position) => put_image_frame(*canvas_host, id, position),
                Canvas2DPixelWrite::PutPixels {
                    pixels,
                    position,
                    size,
                    color_space,
                } => put_pixels(*canvas_host, ak::Span::new(pixels), position, size, color_space),
            }
        })
    }

    pub fn end_reporting_whether_it_read_gpu_pixels_that_change_outside_skia(self) -> bool {
        // SAFETY: The host outlives this.
        unsafe { (self.raster.0.end_canvas_2d_painting)(self.raster.host()) }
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
