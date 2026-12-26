/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! OffscreenCanvas, https://html.spec.whatwg.org/multipage/canvas.html#the-offscreencanvas-interface

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16String;
use libgfx_rust::IntSize;
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{Gc, Realm, RecordedCell, Trace, Vm};

use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::global_object::{dedicated_worker_global_scope_from_global_object, global_object_is_window};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::promise::{TaskSource, deferred_invoke, queue_a_global_task};
use crate::bindings::structured_data::{TransferDataReader, TransferDataWriter, Transferable};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::canvas_2d::canvas::Canvas;
use crate::canvas_2d::context::BackingStorage;
use crate::canvas_2d::exports::create_offscreen_context;
use crate::file_api::blob::Blob;
use crate::html::canvas_bitmap::{
    CanvasBitmap, ReadIn, bitmap_size_for_dimensions, read_in_for_serialization, type_is_jpeg,
};
use crate::html::dedicated_worker_global_scope::DedicatedWorkerGlobalScope;
use crate::html::html_canvas_element::{RenderingContextSettingsType, convert_rendering_context_options};
use crate::html::image_bitmap::ImageBitmap;
use crate::html::image_bitmap_rendering_context::ImageBitmapRenderingContext;
use crate::html::offscreen_canvas_base::OffscreenRenderingContext;
use crate::html::offscreen_canvas_rendering_context2d::OffscreenCanvasRenderingContext2D;
use crate::web_gl::exports::create_context;
use crate::web_gl::state::{ContextRef, WebGLVersion, drawing_buffer_dimension};

unsafe extern "C" {
    /// Has the page of the settings object commit the frame of the OffscreenCanvas to its placeholder canvas element
    /// in its next rendering update, which this requests if the global object of the settings object is a Window.
    fn web_offscreen_canvas_enqueue_placeholder_commit(settings_object: *mut c_void, offscreen_canvas: *mut c_void);
    /// Commits the frame of the canvas with the source canvas id, if it has one, to the placeholder canvas that the
    /// link names, in the Compositor of the page of the settings object, after flushing the stream of the commands of
    /// 2D canvases if asked to.
    fn web_offscreen_canvas_commit_to_placeholder_canvas(
        settings_object: *mut c_void,
        link: PlaceholderLink,
        flush_canvas_2d_stream: bool,
        has_source_canvas_id: bool,
        source_canvas_id: u64,
        width: i32,
        height: i32,
        origin_clean: bool,
    );
    /// The bitmap of the Gfx::DecodedImageFrame encoded as a JPEG file, with the quality if it has one, or as a PNG
    /// file, which includes the color profile of the frame. Lends the bytes of the file to the receiver for one call
    /// of receive, or returns false if the encoding failed.
    fn web_canvas_encode_bitmap(
        frame: *const c_void,
        as_jpeg: bool,
        has_jpeg_quality: bool,
        jpeg_quality: i32,
        receiver: *mut c_void,
        receive: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    ) -> bool;
}

/// https://html.spec.whatwg.org/multipage/canvas.html#a-serialisation-of-the-bitmap-as-a-file
/// What read_file returns for the bytes of the file, which it borrows from the encoder, and the MIME type of the file,
/// or None if the serialization failed.
pub(crate) fn serialize_bitmap<R, F: FnOnce(&[u8]) -> R>(
    frame: &ImageFrameHandle,
    r#type: &Utf16String,
    quality: Option<f64>,
    read_file: F,
) -> Option<(R, &'static str)> {
    struct Receiver<R, F> {
        read_file: Option<F>,
        result: Option<R>,
    }

    unsafe extern "C" fn receive<R, F: FnOnce(&[u8]) -> R>(receiver: *mut c_void, data: *const u8, length: usize) {
        // SAFETY: The receiver is the one below, and the data is lent for the call.
        let (receiver, file) = unsafe {
            (
                &mut *receiver.cast::<Receiver<R, F>>(),
                ak::slice_from_raw_parts(data, length),
            )
        };
        if let Some(read_file) = receiver.read_file.take() {
            receiver.result = Some(read_file(file));
        }
    }

    // If type is an image format that supports variable quality (such as "image/jpeg"), quality is given, and type is
    // not "image/png", then, if quality is a Number in the range 0.0 to 1.0 inclusive, the user agent must treat
    // quality as the desired quality level. Otherwise, the user agent must use its default quality value, as if the
    // quality argument had not been given.
    let jpeg_quality = quality
        .filter(|quality| (0.0..=1.0).contains(quality))
        .map(|quality| (quality * 100.0) as i32);

    // For image types that support color profiles, the serialized image must include a color profile indicating the
    // color space of the underlying bitmap. For image types that do not support color profiles, the serialized image
    // must be converted to the 'srgb' color space using 'relative-colorimetric' rendering intent.
    // NB: The bitmap is already in sRGB for a type that cannot describe its color space.

    // User agents must support PNG ("image/png"). User agents may support other types. If the user agent does not
    // support the requested type, then it must create the file using the PNG format. [PNG]
    let as_jpeg = type_is_jpeg(r#type);

    let mut receiver = Receiver {
        read_file: Some(read_file),
        result: None,
    };
    // SAFETY: The frame is lent for the call, and the receiver outlives it.
    let encoded = unsafe {
        web_canvas_encode_bitmap(
            frame.as_raw(),
            as_jpeg,
            jpeg_quality.is_some(),
            jpeg_quality.unwrap_or(0),
            (&raw mut receiver).cast(),
            receive::<R, F>,
        )
    };
    if !encoded {
        return None;
    }
    receiver
        .result
        .map(|result| (result, if as_jpeg { "image/jpeg" } else { "image/png" }))
}

/// https://html.spec.whatwg.org/multipage/canvas.html#offscreenrenderingcontextid
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OffscreenRenderingContextId {
    _2d,
    Bitmaprenderer,
    Webgl,
    Webgl2,
    Webgpu,
}

/// https://html.spec.whatwg.org/multipage/canvas.html#imageencodeoptions
pub(crate) struct ImageEncodeOptions {
    pub(crate) r#type: Utf16String,
    pub(crate) quality: Option<f64>,
}

/// The link of an OffscreenCanvas to its placeholder canvas element, which is a canvas in the Compositor: its id, and
/// the secret that commits to it. Web::Compositor::PlaceholderCanvasLink of C++.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct PlaceholderLink {
    pub(crate) canvas_id: u64,
    pub(crate) secret: u64,
}

/// The rendering context of an OffscreenCanvas, which its context mode names.
#[derive(Clone, Copy, Trace)]
enum Context {
    TwoD(Ref<OffscreenCanvasRenderingContext2D>),
    WebGL(ContextRef),
    BitmapRenderer(Ref<ImageBitmapRenderingContext>),
}

/// https://html.spec.whatwg.org/multipage/canvas.html#offscreencanvas
#[derive(Trace)]
pub(crate) struct OffscreenCanvas {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    /// The realm whose settings object the OffscreenCanvas renders with: it finds the page, the fonts of the global
    /// object and the task queue. This is the realm of the document of the placeholder canvas element of an
    /// OffscreenCanvas that transferControlToOffscreen() returns, and the realm of the OffscreenCanvas otherwise.
    environment_realm: Gc<Realm>,
    /// The rendering context, which is the context mode of the OffscreenCanvas unless it is none or detached.
    context: RecordedCell<Option<Context>>,
    /// The dimensions of the bitmap.
    #[gc(untraced)]
    width: Cell<u64>,
    #[gc(untraced)]
    height: Cell<u64>,
    /// The placeholder canvas element, a weak reference that the link to it in the Compositor stands for.
    #[gc(untraced)]
    placeholder_link: Cell<Option<PlaceholderLink>>,
    #[gc(untraced)]
    placeholder_commit_is_pending: Cell<bool>,
    /// The [[Detached]] internal slot, which is the detached context mode.
    #[gc(untraced)]
    detached: Cell<bool>,
}

impl Wrappable for OffscreenCanvas {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for OffscreenCanvas {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

fn invalid_state_error(message: &str) -> Exception {
    Exception::Dom("InvalidStateError", Utf16String::from_utf8(message))
}

impl OffscreenCanvas {
    /// A new OffscreenCanvas of the realm with a bitmap of the dimensions, which renders with the settings object of
    /// the environment realm.
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        environment_realm: Gc<Realm>,
        width: u64,
        height: u64,
    ) -> Ref<Self> {
        let object = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            realm,
            environment_realm,
            context: RecordedCell::new(None),
            width: Cell::new(width),
            height: Cell::new(height),
            placeholder_link: Cell::new(None),
            placeholder_commit_is_pending: Cell::new(false),
            detached: Cell::new(false),
        });
        object.event_target.set_owner(object);
        object
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-offscreencanvas
    pub(crate) fn construct(cx: &BrandedCallContext<'_>, width: u64, height: u64) -> WebIdlResult<Ref<Self>> {
        // The new OffscreenCanvas(width, height) constructor steps are:

        // 1. Initialize the bitmap of this to a rectangular array of transparent black pixels of the dimensions
        //    specified by width and height.
        // 2. Initialize the width of this to width.
        // 3. Initialize the height of this to height.
        // FIXME: 4. Set this's inherited language to explicitly unknown.
        // FIXME: 5. Set this's inherited direction to "ltr".
        // FIXME: 6. Let global be the relevant global object of this.
        // FIXME: 7. If global is a Window object, set this's inherited language and inherited direction to those of
        //           the document element of global's associated Document, if it has one.
        Ok(Self::create(cx.vm(), cx.realm(), cx.realm(), width, height))
    }

    pub(crate) fn realm(&self) -> Gc<Realm> {
        self.realm
    }

    /// The settings object that the OffscreenCanvas renders with, which only finds its page, the fonts of its global
    /// object and its task queue.
    pub(crate) fn environment_settings_object(&self) -> CppEnvironmentSettingsObject {
        settings_object_of_realm(Vm::of_this_thread(), self.environment_realm)
    }

    pub(crate) fn event_target(&self) -> CppEventTarget {
        self.event_target.clone()
    }

    pub(crate) fn set_placeholder_link(&self, link: PlaceholderLink) {
        self.placeholder_link.set(Some(link));
    }

    /// The size of the bitmap, which is empty if it is too large to be a canvas.
    pub(crate) fn bitmap_size(&self) -> IntSize {
        match self.valid_output_bitmap() {
            Some(frame) => frame.map_or(IntSize::default(), |frame| frame.size()),
            None => bitmap_size_for_dimensions(self.width.get(), self.height.get()),
        }
    }

    pub(crate) fn has_zero_dimension(&self) -> bool {
        // NB: An OffscreenCanvas with a zero dimension has no pixels, even if its output bitmap has bitmap data.
        self.width.get() == 0
            || self.height.get() == 0
            || self.valid_output_bitmap().is_some_and(|frame| frame.is_none())
    }

    fn throw_if_detached(&self) -> WebIdlResult<()> {
        if self.detached.get() {
            return Err(invalid_state_error("OffscreenCanvas is detached"));
        }
        Ok(())
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-offscreencanvas-width
    pub(crate) fn width(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(self.width.get())
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-offscreencanvas-width
    pub(crate) fn set_width(this: &Ref<Self>, _: &BrandedCallContext<'_>, value: u64) -> WebIdlResult<()> {
        this.throw_if_detached()?;
        this.width.set(value);
        Self::replace_bitmap(*this);
        Ok(())
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-offscreencanvas-height
    pub(crate) fn height(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(self.height.get())
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-offscreencanvas-height
    pub(crate) fn set_height(this: &Ref<Self>, _: &BrandedCallContext<'_>, value: u64) -> WebIdlResult<()> {
        this.throw_if_detached()?;
        this.height.set(value);
        Self::replace_bitmap(*this);
        Ok(())
    }

    /// Gives the context a bitmap of the dimensions of the OffscreenCanvas, in its default state, unless its output bitmap
    /// refers to transferred bitmap data.
    fn replace_bitmap(this: Ref<Self>) {
        let size = this.bitmap_size();
        match this.context.get() {
            Some(Context::TwoD(context)) => {
                context.set_size(size);
                context.reset_to_default_state();
            }
            Some(Context::WebGL(context)) => context.state().proxy.set_drawing_buffer_size(
                drawing_buffer_dimension(size.width),
                drawing_buffer_dimension(size.height),
            ),
            // NB: A blank output bitmap has the dimensions that the OffscreenCanvas has when something reads it, and a valid
            //     one keeps its bitmap data.
            Some(Context::BitmapRenderer(_)) => {}
            None => return,
        }
        Self::did_change_canvas_content(this);
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-offscreencanvas-getcontext
    pub(crate) fn get_context<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        context_id: OffscreenRenderingContextId,
        options: world::Value<'w>,
    ) -> WebIdlResult<Option<OffscreenRenderingContext>> {
        let settings_type = match context_id {
            OffscreenRenderingContextId::_2d => RenderingContextSettingsType::CanvasRenderingContext2DSettings,
            OffscreenRenderingContextId::Bitmaprenderer => {
                RenderingContextSettingsType::ImageBitmapRenderingContextSettings
            }
            OffscreenRenderingContextId::Webgl | OffscreenRenderingContextId::Webgl2 => {
                RenderingContextSettingsType::WebGLContextAttributes
            }
            OffscreenRenderingContextId::Webgpu => RenderingContextSettingsType::None,
        };

        // 1. Let settings be the result of converting rendering context options given contextId and options.
        let settings = convert_rendering_context_options(cx.vm(), settings_type, options.raw())?;

        // 2. Run the steps in the cell of the following table whose column header matches this's context mode and whose
        //    row header matches contextId:
        // NB: See the spec for the full table.
        this.throw_if_detached()?;
        let vm = cx.vm();
        let context = match (this.context.get(), context_id) {
            (None, OffscreenRenderingContextId::_2d) => {
                let context = create_offscreen_context(
                    vm,
                    Canvas::Offscreen(*this),
                    settings.canvas_2d_settings(),
                    this.bitmap_size(),
                );
                this.context.set(Some(Context::TwoD(context)));
                Context::TwoD(context)
            }
            (None, OffscreenRenderingContextId::Webgl | OffscreenRenderingContextId::Webgl2) => {
                let version = if context_id == OffscreenRenderingContextId::Webgl {
                    WebGLVersion::WebGL1
                } else {
                    WebGLVersion::WebGL2
                };
                let Some(context) = create_context(vm, Canvas::Offscreen(*this), version, settings.webgl_attributes())
                else {
                    return Ok(None);
                };
                this.context.set(Some(Context::WebGL(context)));
                Context::WebGL(context)
            }
            (None, OffscreenRenderingContextId::Bitmaprenderer) => {
                // 1. Let context be the result of running the ImageBitmapRenderingContext creation algorithm given this
                //    and settings.
                let alpha = settings.bitmap_renderer_settings().alpha;
                let context = allocate(vm, |defer_gc| {
                    ImageBitmapRenderingContext::new(defer_gc, Canvas::Offscreen(*this), alpha)
                });

                // 2. Set this's rendering context to context and its context mode to bitmaprenderer.
                this.context.set(Some(Context::BitmapRenderer(context)));

                // 3. Return context.
                Context::BitmapRenderer(context)
            }
            (Some(context), _) => context,
            (None, OffscreenRenderingContextId::Webgpu) => return Ok(None),
        };
        Ok(match (context, context_id) {
            (Context::TwoD(context), OffscreenRenderingContextId::_2d) => {
                Some(OffscreenRenderingContext::OffscreenCanvasRenderingContext2D(context))
            }
            (Context::WebGL(ContextRef::WebGL1(context)), OffscreenRenderingContextId::Webgl) => {
                Some(OffscreenRenderingContext::WebGLRenderingContext(context))
            }
            (Context::WebGL(ContextRef::WebGL2(context)), OffscreenRenderingContextId::Webgl2) => {
                Some(OffscreenRenderingContext::WebGL2RenderingContext(context))
            }
            (Context::BitmapRenderer(context), OffscreenRenderingContextId::Bitmaprenderer) => {
                Some(OffscreenRenderingContext::ImageBitmapRenderingContext(context))
            }
            _ => None,
        })
    }

    /// The 2D context of the OffscreenCanvas, if its context mode is 2d.
    fn context_2d(&self) -> Option<Ref<OffscreenCanvasRenderingContext2D>> {
        match self.context.get() {
            Some(Context::TwoD(context)) => Some(context),
            _ => None,
        }
    }

    /// The frame of the output bitmap of an ImageBitmapRenderingContext in valid mode, which is None for an output bitmap
    /// without bitmap data, or None if the OffscreenCanvas has no such output bitmap.
    fn valid_output_bitmap(&self) -> Option<Option<ImageFrameHandle>> {
        match self.context.get() {
            Some(Context::BitmapRenderer(context)) => context.valid_output_bitmap(),
            _ => None,
        }
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-origin-clean
    pub(crate) fn is_origin_clean(&self) -> bool {
        match self.context.get() {
            Some(Context::TwoD(context)) => context.origin_clean(),
            Some(Context::BitmapRenderer(context)) => context.origin_clean(),
            // NB: The texture uploads of a WebGL context throw a "SecurityError" DOMException for a source that is not
            //     origin-clean, so its bitmap stays origin-clean.
            Some(Context::WebGL(_)) | None => true,
        }
    }

    /// The id of the canvas that the 2D context of the OffscreenCanvas draws into, readied to be drawn, if it has one.
    pub(crate) fn canvas_id_of_2d_context(&self) -> Option<u64> {
        let context = self.context_2d()?;
        context.ensure_backing_storage();
        context.canvas_id().map(|canvas_id| canvas_id.0)
    }

    /// A copy of the bitmap of the OffscreenCanvas, or None if it has no pixels.
    pub(crate) fn frame(&self, read_in: ReadIn) -> Option<ImageFrameHandle> {
        let context = self.context.get();
        let bitmap = match &context {
            Some(Context::TwoD(context)) => CanvasBitmap::TwoD(context),
            Some(Context::WebGL(context)) => CanvasBitmap::WebGL(context.state()),
            Some(Context::BitmapRenderer(context)) => CanvasBitmap::BitmapRenderer(context),
            None => CanvasBitmap::Nothing,
        };
        bitmap.read(self.bitmap_size(), read_in)
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-offscreencanvas-converttoblob
    pub(crate) fn convert_to_blob<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        options: ImageEncodeOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.convert_to_blob_steps(cx, options).load(cx))
    }

    fn convert_to_blob_steps(&self, cx: &BrandedCallContext<'_>, options: ImageEncodeOptions) -> StoredPromise {
        let vm = cx.vm();
        // NB: The promise is created in the realm of the call, which is that of the world of the caller.
        let result = StoredPromise::create(vm, cx.realm());

        // 1. If the value of this's [[Detached]] internal slot is true, then return a promise rejected with an
        //    "InvalidStateError" DOMException.
        if self.detached.get() {
            result.reject_with_exception(vm, invalid_state_error("OffscreenCanvas is detached"));
            return result;
        }

        // 2. If this's context mode is 2d and the rendering context's output bitmap's origin-clean flag is set to
        //    false, then return a promise rejected with a "SecurityError" DOMException.
        // AD-HOC: The output bitmap of an ImageBitmapRenderingContext can be not origin-clean too.
        if !self.is_origin_clean() {
            result.reject_with_exception(
                vm,
                Exception::Dom(
                    "SecurityError",
                    Utf16String::from_utf8("OffscreenCanvas is not origin-clean"),
                ),
            );
            return result;
        }

        // 3. If this's bitmap has no pixels (i.e., either its horizontal dimension or its vertical dimension is zero),
        //    then return a promise rejected with an "IndexSizeError" DOMException.
        if self.has_zero_dimension() {
            result.reject_with_exception(
                vm,
                Exception::Dom(
                    "IndexSizeError",
                    Utf16String::from_utf8("OffscreenCanvas has invalid dimensions. The bitmap has no pixels"),
                ),
            );
            return result;
        }

        // 4. Let bitmap be a copy of this's bitmap.
        // NB: Every type can carry the ICC profile of the output bitmap of an ImageBitmapRenderingContext.
        let read_in = match self.context.get() {
            Some(Context::BitmapRenderer(_)) => ReadIn::ColorSpaceOfContext,
            _ => read_in_for_serialization(&options.r#type),
        };
        let bitmap = self.frame(read_in);

        // 5. Let result be a new promise object.
        // NB: See above.

        // 6. Let global be this's relevant global object.
        // NB: The request keeps the realm of the global object.
        let global_realm = self.realm;

        // 7. Run these steps in parallel:
        let request = BlobRequest {
            global_realm,
            result,
            bitmap,
            options,
        };
        deferred_invoke(vm, request, |vm, request| {
            // 1. Let file be a serialization of bitmap as a file, with options's type and quality if present.
            let file = request.bitmap.as_ref().and_then(|bitmap| {
                serialize_bitmap(bitmap, &request.options.r#type, request.options.quality, <[u8]>::to_vec)
            });

            // 2. Queue a global task on the canvas blob serialization task source given global to run these steps:
            queue_a_global_task(
                vm,
                request.global_realm.global_object(),
                TaskSource::CanvasBlobSerializationTask,
                BlobResult {
                    result: request.result,
                    file: Rc::new(Cell::new(file)),
                },
                |vm, blob_result| {
                    let realm = blob_result.result.realm();
                    crate::bindings::interface::with_temporary_execution_context_and_callbacks(realm, || {
                        match blob_result.file.take() {
                            // 1. If file is null, then reject result with an "EncodingError" DOMException.
                            None => blob_result.result.reject_with_exception(
                                vm,
                                Exception::Dom(
                                    "EncodingError",
                                    Utf16String::from_utf8("Failed to convert OffscreenCanvas to Blob"),
                                ),
                            ),
                            // 2. Otherwise, resolve result with a new Blob object, created in global's relevant
                            //    realm, representing file. [FILEAPI]
                            // NB: The blob is created in the realm of result, which is that of the call.
                            Some((bytes, mime_type)) => {
                                let blob = allocate(vm, |_| Blob::new(bytes, Utf16String::from_utf8(mime_type)));
                                blob_result.result.resolve(vm, blob);
                            }
                        }
                    });
                },
            );
        });

        // 8. Return result.
        result
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-offscreencanvas-transfertoimagebitmap
    pub(crate) fn transfer_to_image_bitmap(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ImageBitmap>> {
        // The transferToImageBitmap() method, when invoked, must run the following steps:

        // 1. If the value of this OffscreenCanvas object's [[Detached]] internal slot is set to true, then throw an
        //    "InvalidStateError" DOMException.
        self.throw_if_detached()?;

        // 2. If this OffscreenCanvas object's context mode is set to none, then throw an "InvalidStateError"
        //    DOMException.
        let Some(context) = self.context.get() else {
            return Err(invalid_state_error("OffscreenCanvas has no context"));
        };

        // 3. Let image be a newly created ImageBitmap object that references the same underlying bitmap data as this
        //    OffscreenCanvas object's bitmap.
        let image = ImageBitmap::create(cx.vm(), self.frame(ReadIn::ColorSpaceOfContext));
        // NB: The bitmap data that image references keeps the origin-clean flag of this OffscreenCanvas object's
        //     bitmap.
        image.set_origin_clean(self.is_origin_clean());

        // 4. Set this OffscreenCanvas object's bitmap to reference a newly created bitmap of the same dimensions and
        //    color space as the previous bitmap, and with its pixels initialized to transparent black, or opaque black
        //    if the rendering context's alpha is false.
        match context {
            Context::TwoD(context) => context.replace_bitmap_with_cleared_bitmap(),
            Context::WebGL(context) => context.state().proxy.clear_drawing_buffer(),
            Context::BitmapRenderer(context) => context.replace_output_bitmap_with_cleared_bitmap(),
        }

        // 5. Return image.
        Ok(image)
    }

    /// Has the frame of the OffscreenCanvas committed to its placeholder canvas element, as its content changed.
    pub(crate) fn did_change_canvas_content(this: Ref<Self>) {
        if this.placeholder_link.get().is_none() || this.placeholder_commit_is_pending.get() {
            return;
        }

        // FIXME: Commit frames of OffscreenCanvases in shared and service workers.
        let settings_object = this.environment_settings_object();
        let global_object = settings_object.global_object();
        let dedicated_worker = dedicated_worker_global_scope_from_global_object(global_object);
        if dedicated_worker.is_none() && !global_object_is_window(global_object) {
            return;
        }

        // SAFETY: The settings object and the cell are live.
        unsafe { web_offscreen_canvas_enqueue_placeholder_commit(settings_object.as_ptr(), cell_into_abi(this)) };
        if let Some(dedicated_worker) = dedicated_worker {
            DedicatedWorkerGlobalScope::schedule_rendering_update(dedicated_worker);
        }
        this.placeholder_commit_is_pending.set(true);
    }

    /// Commits the frame of the OffscreenCanvas to its placeholder canvas element.
    pub(crate) fn commit_to_placeholder(&self) {
        self.placeholder_commit_is_pending.set(false);
        let Some(link) = self.placeholder_link.get() else {
            return;
        };

        let context = self.context.get();
        // NB: The canvas has to exist until the Compositor is asked to copy it.
        let canvas_showing_output_bitmap = match context {
            Some(Context::BitmapRenderer(context)) => context.canvas_showing_output_bitmap(),
            _ => None,
        };
        let source_canvas_id = match context {
            Some(Context::TwoD(context)) => {
                context.ensure_backing_storage();
                context.prepare_for_compositing();
                context.canvas_id().map(|canvas_id| canvas_id.0)
            }
            Some(Context::WebGL(context)) => {
                let state = context.state();
                if state.is_context_lost() {
                    None
                } else {
                    let preserve_drawing_buffer = state.context_creation_parameters.preserve_drawing_buffer;
                    state.proxy.present_canvas_for_compositing(preserve_drawing_buffer);
                    state.proxy.canvas_id()
                }
            }
            Some(Context::BitmapRenderer(_)) => canvas_showing_output_bitmap
                .as_ref()
                .and_then(BackingStorage::canvas_id)
                .map(|canvas_id| canvas_id.0),
            None => None,
        };

        let clamp_dimension = |dimension: u64| i32::try_from(dimension).unwrap_or(i32::MAX);
        let (width, height) = match self.valid_output_bitmap().flatten() {
            Some(frame) => (frame.width(), frame.height()),
            None => (clamp_dimension(self.width.get()), clamp_dimension(self.height.get())),
        };
        let settings_object = self.environment_settings_object();
        // SAFETY: The settings object is live.
        unsafe {
            web_offscreen_canvas_commit_to_placeholder_canvas(
                settings_object.as_ptr(),
                link,
                matches!(context, Some(Context::TwoD(_) | Context::BitmapRenderer(_))),
                source_canvas_id.is_some(),
                source_canvas_id.unwrap_or(0),
                width,
                height,
                self.is_origin_clean(),
            );
        }
    }
}

/// What the serialization of convertToBlob() in parallel holds.
#[derive(Clone, Trace)]
struct BlobRequest {
    global_realm: Gc<Realm>,
    result: StoredPromise,
    #[gc(untraced)]
    bitmap: Option<ImageFrameHandle>,
    #[gc(untraced)]
    options: ImageEncodeOptions,
}

/// The bytes of an encoded file, and its type.
type EncodedFile = (Vec<u8>, &'static str);

/// What the task of convertToBlob() that settles the promise holds.
#[derive(Clone, Trace)]
struct BlobResult {
    result: StoredPromise,
    /// The file, until the task takes it. The task runs with a clone of what it captures, which shares the file
    /// rather than copying its bytes.
    #[gc(untraced)]
    file: Rc<Cell<Option<EncodedFile>>>,
}

impl Clone for ImageEncodeOptions {
    fn clone(&self) -> Self {
        Self {
            r#type: self.r#type.clone(),
            quality: self.quality,
        }
    }
}

impl Transferable for OffscreenCanvas {
    fn detached(&self) -> &Cell<bool> {
        &self.detached
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#the-offscreencanvas-interface:transfer-steps
    fn transfer_steps(
        this: &Ref<Self>,
        _: &BrandedCallContext<'_>,
        data_holder: &mut TransferDataWriter,
    ) -> WebIdlResult<()> {
        // 1. If value's context mode is not equal to none, then throw an "InvalidStateError" DOMException.
        if this.context.get().is_some() {
            return Err(invalid_state_error(
                "Cannot transfer an OffscreenCanvas that has a rendering context",
            ));
        }

        // 2. Set value's context mode to detached.
        // NB: This context mode is the [[Detached]] internal slot, which StructuredSerializeWithTransfer sets once these
        //     steps return.

        // 3. Let width and height be the dimensions of value's bitmap.
        let (width, height) = (this.width.get(), this.height.get());

        // FIXME: 4. Let language and direction be the values of value's inherited language and inherited direction.

        // 5. Unset value's bitmap.
        this.width.set(0);
        this.height.set(0);

        // 6. Set dataHolder.[[Width]] to width and dataHolder.[[Height]] to height.
        data_holder.write(&width);
        data_holder.write(&height);

        // FIXME: 7. Set dataHolder.[[Language]] to language and dataHolder.[[Direction]] to direction.

        // 8. Set dataHolder.[[PlaceholderCanvas]] to be a weak reference to value's placeholder canvas element, if value
        //    has one, or null if it does not.
        let placeholder_link = this.placeholder_link.take();
        data_holder.write_bool(placeholder_link.is_some());
        if let Some(link) = placeholder_link {
            data_holder.write(&link.canvas_id);
            data_holder.write(&link.secret);
        }
        Ok(())
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#the-offscreencanvas-interface:transfer-receiving-steps
    fn transfer_receiving_steps(
        cx: &BrandedCallContext<'_>,
        data_holder: &mut TransferDataReader,
    ) -> WebIdlResult<Ref<Self>> {
        // 1. Initialize value's bitmap to a rectangular array of transparent black pixels with width given by
        //    dataHolder.[[Width]] and height given by dataHolder.[[Height]].
        let width = data_holder.read()?;
        let height = data_holder.read()?;
        let value = Self::create(cx.vm(), cx.realm(), cx.realm(), width, height);

        // FIXME: 2. Set value's inherited language to dataHolder.[[Language]] and its inherited direction to
        //           dataHolder.[[Direction]].

        // 3. If dataHolder.[[PlaceholderCanvas]] is not null, set value's placeholder canvas element to
        //    dataHolder.[[PlaceholderCanvas]] (while maintaining the weak reference semantics).
        if data_holder.read_bool()? {
            value.set_placeholder_link(PlaceholderLink {
                canvas_id: data_holder.read()?,
                secret: data_holder.read()?,
            });
        }
        Ok(value)
    }
}

/// Commits the frame of the OffscreenCanvas to its placeholder canvas element, in the rendering update that its page
/// was asked for.
#[unsafe(no_mangle)]
pub extern "C" fn web_offscreen_canvas_commit_to_placeholder(offscreen_canvas: &InterfaceCell) {
    offscreen_canvas.object::<OffscreenCanvas>().commit_to_placeholder();
}
