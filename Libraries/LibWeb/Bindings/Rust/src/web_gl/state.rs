/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state that both kinds of WebGL context share: the error, the objects a context may use, and what is bound to
//! what.

use core::cell::{Cell, RefCell};
use core::marker::PhantomData;
use core::ops::Deref;
use std::collections::HashMap;

use ak::time::{Duration, MonotonicTime};
use libgc_api::visitor::EdgeStores;
use libjs_rust::api::{DeferGc, ForeignCellSlot, Gc, GcRefCell, Realm, RecordedCell, Trace, Visitor, Vm};

use super::buffer_source::{NumberList, list_bytes};
use super::canvas::texture_image_frame;
use super::constants::{
    GL_BROWSER_DEFAULT_WEBGL, GL_BYTE, GL_CONTEXT_LOST_WEBGL, GL_DRAW_FRAMEBUFFER, GL_FLOAT, GL_FRAMEBUFFER,
    GL_HALF_FLOAT, GL_HALF_FLOAT_OES, GL_INT, GL_INT_2_10_10_10_REV, GL_INVALID_ENUM, GL_INVALID_OPERATION,
    GL_INVALID_VALUE, GL_MAX_3D_TEXTURE_SIZE, GL_MAX_ARRAY_TEXTURE_LAYERS, GL_MAX_COMBINED_TEXTURE_IMAGE_UNITS,
    GL_MAX_CUBE_MAP_TEXTURE_SIZE, GL_MAX_DRAW_BUFFERS, GL_MAX_TEXTURE_SIZE, GL_MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS,
    GL_MAX_UNIFORM_BUFFER_BINDINGS, GL_MAX_VERTEX_ATTRIBS, GL_NO_ERROR, GL_READ_FRAMEBUFFER, GL_SAMPLES, GL_SHORT,
    GL_TEXTURE_2D, GL_TEXTURE_2D_ARRAY, GL_TEXTURE_3D, GL_TEXTURE_CUBE_MAP, GL_TEXTURE_CUBE_MAP_NEGATIVE_Z,
    GL_TEXTURE_CUBE_MAP_POSITIVE_X, GL_UNIFORM_BUFFER_OFFSET_ALIGNMENT, GL_UNSIGNED_BYTE, GL_UNSIGNED_INT,
    GL_UNSIGNED_INT_2_10_10_10_REV, GL_UNSIGNED_SHORT,
};
use super::extensions::{EnabledEmptyExtension, EnabledExtension};
use super::host::{Frame, RemoteContext};
use super::indexed_bindings::IndexedBindings;
use super::losses_by_gl::LossesByGL;
use super::object_memory::DroppedObject;
use super::pixel_unpacking::PixelUnpackState;
use super::proxy::custom::FrameUpload;
use super::proxy::recorder::Proxy;
use super::web_gl_buffer::WebGLBuffer;
use super::web_gl_framebuffer::WebGLFramebuffer;
use super::web_gl_object::WebGLObject;
use super::web_gl_program::WebGLProgram;
use super::web_gl_query::WebGLQuery;
use super::web_gl_renderbuffer::WebGLRenderbuffer;
use super::web_gl_rendering_context_base::WebGLContextAttributes;
use super::web_gl_rendering_context_overloads::TexImageSource;
use super::web_gl_sampler::WebGLSampler;
use super::web_gl_shader::WebGLShader;
use super::web_gl_texture::WebGLTexture;
use super::web_gl_transform_feedback::{TransformFeedbackActivity, WebGLTransformFeedback};
use super::web_gl_uniform_location::WebGLUniformLocation;
use super::web_gl_vertex_array_object::{VertexArrayState, WebGLVertexArrayObject};
use super::web_gl_vertex_array_object_oes::WebGLVertexArrayObjectOES;
use crate::bindings::interface::{Inherits, Interface, Ref, Wrappable};
use crate::bindings::{Exception, WebIdlResult};
use crate::canvas_2d::canvas::{Canvas, CanvasImageSourceKind, capture_video_frame, image_frame_from_pixels};
use crate::canvas_2d::compositor_memory::CompositorMemory;
use crate::html::canvas_bitmap::ReadIn;
use crate::html::html_canvas_element::{self, canvas_element};
use crate::platform::timer::CppTimer;
use libcompositing_rust::display_list::canvas_2d_recorder::ColorSpace;
use libcompositing_rust::webgl::texture_upload::texture_export_format;
use libgfx_rust::IntSize;

pub(crate) const MAX_WEBGL_DRAWING_BUFFER_DIMENSION: i32 = 16384;

/// The width or height of the drawing buffer for a canvas of this width or height.
// https://registry.khronos.org/webgl/specs/latest/1.0/#THE_DRAWING_BUFFER
// A 0x0 canvas yields a 1x1 drawing buffer, and a canvas larger than the implementation supports yields a smaller one.
pub(crate) fn drawing_buffer_dimension(canvas_dimension: i32) -> i32 {
    canvas_dimension.clamp(1, MAX_WEBGL_DRAWING_BUFFER_DIMENSION)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WebGLVersion {
    WebGL1,
    WebGL2,
}

pub(crate) trait Version: Sized + 'static {}

pub(crate) struct WebGL1;
pub(crate) struct WebGL2;

impl Version for WebGL1 {}
impl Version for WebGL2 {}

/// The operations that WebGLRenderingContext and WebGL2RenderingContext share are implemented once, for every `V`.
pub(crate) struct RenderingContext<V: Version> {
    state: ContextState,
    version: PhantomData<V>,
}

impl<V: Version> RenderingContext<V> {
    pub(crate) fn new(_: &DeferGc<'_>, state: ContextState) -> Self {
        Self {
            state,
            version: PhantomData,
        }
    }
}

impl<V: Version> Deref for RenderingContext<V> {
    type Target = ContextState;

    fn deref(&self) -> &ContextState {
        &self.state
    }
}

// SAFETY: The state holds every cell that a context can reach.
unsafe impl<V: Version> Trace for RenderingContext<V> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.state.trace(visitor);
    }

    fn edge_stores() -> EdgeStores {
        EdgeStores::of_field(|context: &Self| &context.state)
    }
}

impl<V: Version> Wrappable for RenderingContext<V> {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.state.canvas().relevant_realm()
    }

    const OWNS_EXTERNAL_MEMORY: bool = true;

    fn external_memory_size(&self) -> usize {
        self.state.drawing_buffer_memory.size()
    }
}

#[derive(Clone, Copy, Trace)]
pub(crate) enum ContextRef {
    WebGL1(Ref<RenderingContext<WebGL1>>),
    WebGL2(Ref<RenderingContext<WebGL2>>),
}

impl ContextRef {
    pub(crate) fn state(&self) -> &ContextState {
        match self {
            Self::WebGL1(context) => &context.state,
            Self::WebGL2(context) => &context.state,
        }
    }
}

#[derive(Clone, Copy, Trace)]
pub(crate) enum VertexArrayBinding {
    WebGL2(Ref<WebGLVertexArrayObject>),
    Oes(Ref<WebGLVertexArrayObjectOES>),
}

pub(crate) type Binding<T> = RecordedCell<Option<Ref<T>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum VertexAttribValueType {
    Float,
    Int,
    UnsignedInt,
}

/// vertexAttribPointer() gives an attribute values that the shader reads as floats, vertexAttribIPointer() integers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum VertexAttribPointerKind {
    Float,
    Integer,
}

/// The targets that a texture function takes, as ContextState::has_texture_bound_to() lists them.
#[derive(Clone, Copy)]
pub(crate) enum TextureTargets {
    Texture,
    Texture2D,
    Image2D,
    Texture3D,
}

/// Whether the page lost the context with WEBGL_lose_context, which keeps it lost until the page calls restoreContext().
#[derive(Clone, Copy, PartialEq, Eq)]
enum LossByPage {
    None,
    UntilRestoreContext,
    RestoreContextCalled,
}

/// Where a texture upload reads its pixels from.
#[derive(Clone, Copy)]
pub(crate) enum UploadSource<'a> {
    ArrayBufferView,
    PixelUnpackBuffer(i64),
    Image(&'a TexImageSource),
}

const FIRST_DELAY_AFTER_FAILED_RESTORE: Duration = Duration::from_seconds(1);

#[derive(Trace)]
pub(crate) struct ContextState {
    #[gc(untraced)]
    pub(crate) proxy: Proxy<RemoteContext>,
    #[gc(untraced)]
    version: WebGLVersion,
    context_ref: RecordedCell<Option<ContextRef>>,
    realm: Gc<Realm>,
    canvas_cell: ForeignCellSlot,
    #[gc(untraced = "canvas_cell keeps the canvas alive")]
    canvas: Canvas,
    #[gc(untraced)]
    drawing_buffer_memory: CompositorMemory,

    /// The GL objects to delete once the collection that found them unused is over.
    #[gc(untraced)]
    pub(crate) dropped_objects: RefCell<Vec<DroppedObject>>,

    /// https://www.khronos.org/registry/webgl/specs/latest/1.0/#context-creation-parameters
    #[gc(untraced)]
    pub(crate) context_creation_parameters: WebGLContextAttributes,
    /// https://www.khronos.org/registry/webgl/specs/latest/1.0/#actual-context-parameters
    #[gc(untraced)]
    pub(crate) actual_context_parameters: WebGLContextAttributes,
    #[gc(untraced)]
    antialiasing_of_drawing_buffer: Cell<Option<bool>>,
    #[gc(untraced)]
    pub(crate) supported_opengl_extensions: RefCell<Vec<Vec<u8>>>,

    #[gc(untraced)]
    error: Cell<u32>,
    /// https://registry.khronos.org/webgl/specs/latest/2.0/#webgl-context-lost-flag
    #[gc(untraced)]
    context_lost: Cell<bool>,
    #[gc(untraced)]
    context_restore_requested: Cell<bool>,
    #[gc(untraced)]
    loss_by_page: Cell<LossByPage>,
    #[gc(untraced)]
    losses_by_gl: Cell<LossesByGL>,
    pub(super) restore_timer: GcRefCell<Option<CppTimer>>,
    #[gc(untraced)]
    pub(super) delay_after_failed_restore: Cell<Duration>,
    #[gc(untraced)]
    context_generation: Cell<u64>,

    #[gc(untraced)]
    pub(crate) unpack_state: Cell<PixelUnpackState>,
    #[gc(untraced)]
    pub(crate) unpack_flip_y: Cell<bool>,
    #[gc(untraced)]
    pub(crate) unpack_premultiply_alpha: Cell<bool>,
    #[gc(untraced)]
    pub(crate) unpack_colorspace_conversion: Cell<u32>,

    #[gc(untraced)]
    pub(crate) enabled_compressed_texture_formats: RefCell<Vec<u32>>,
    pub(crate) enabled_extensions: GcRefCell<Vec<EnabledExtension>>,
    #[gc(untraced)]
    pub(crate) enabled_empty_extensions: RefCell<Vec<EnabledEmptyExtension>>,

    pub(crate) array_buffer_binding: Binding<WebGLBuffer>,
    default_vertex_array: VertexArrayState,
    pub(crate) current_program: Binding<WebGLProgram>,
    // NB: FRAMEBUFFER_BINDING and DRAW_FRAMEBUFFER_BINDING are the same enum, and WebGL 1 has only that binding.
    pub(crate) draw_framebuffer_binding: Binding<WebGLFramebuffer>,
    pub(crate) renderbuffer_binding: Binding<WebGLRenderbuffer>,
    /// NB: Each texture unit has its own texture bindings.
    pub(crate) texture_2d_units: IndexedBindings<WebGLTexture>,
    pub(crate) texture_cube_map_units: IndexedBindings<WebGLTexture>,
    // FIXME: The bindings from here on are of WebGL 2 only, but operations that the two kinds share use them.
    pub(crate) uniform_buffer_binding: Binding<WebGLBuffer>,
    pub(crate) read_framebuffer_binding: Binding<WebGLFramebuffer>,
    pub(crate) copy_read_buffer_binding: Binding<WebGLBuffer>,
    pub(crate) copy_write_buffer_binding: Binding<WebGLBuffer>,
    pub(crate) transform_feedback_buffer_binding: Binding<WebGLBuffer>,
    pub(crate) pixel_pack_buffer_binding: Binding<WebGLBuffer>,
    pub(crate) pixel_unpack_buffer_binding: Binding<WebGLBuffer>,
    pub(crate) texture_2d_array_units: IndexedBindings<WebGLTexture>,
    pub(crate) texture_3d_units: IndexedBindings<WebGLTexture>,
    pub(crate) transform_feedback_binding: Binding<WebGLTransformFeedback>,
    /// NB: The indexed TRANSFORM_FEEDBACK_BUFFER bindings are state of the bound transform feedback object, so these
    ///     are those of the default one.
    default_transform_feedback_buffer_bindings: IndexedBindings<WebGLBuffer>,
    #[gc(untraced)]
    default_transform_feedback_activity: TransformFeedbackActivity,
    pub(crate) uniform_buffer_bindings: IndexedBindings<WebGLBuffer>,
    pub(crate) sampler_units: IndexedBindings<WebGLSampler>,
    /// The index of the active texture unit: ACTIVE_TEXTURE minus TEXTURE0.
    #[gc(untraced)]
    pub(crate) active_texture_unit: Cell<u32>,
    pub(crate) any_samples_passed: Binding<WebGLQuery>,
    pub(crate) any_samples_passed_conservative: Binding<WebGLQuery>,
    pub(crate) transform_feedback_primitives_written: Binding<WebGLQuery>,
    pub(crate) current_vertex_array: RecordedCell<Option<VertexArrayBinding>>,
    /// The type of the current value of each vertex attribute that the last vertexAttrib*() call set to integers:
    /// Every other attribute's current value is floats.
    #[gc(untraced)]
    pub(crate) current_vertex_attrib_value_types: RefCell<HashMap<u32, VertexAttribValueType>>,
    /// MAX_VERTEX_ATTRIBS, once asked for: The value types are noted only for the attributes that exist.
    #[gc(untraced)]
    max_vertex_attribs: Cell<Option<u32>>,
    #[gc(untraced)]
    max_combined_texture_image_units: Cell<Option<u32>>,
    #[gc(untraced)]
    max_draw_buffers: Cell<Option<u32>>,
    #[gc(untraced)]
    max_array_texture_layers: Cell<Option<u32>>,
    #[gc(untraced)]
    max_3d_texture_size: Cell<Option<u32>>,
    #[gc(untraced)]
    max_texture_size: Cell<Option<u32>>,
    #[gc(untraced)]
    max_cube_map_texture_size: Cell<Option<u32>>,
    #[gc(untraced)]
    max_uniform_buffer_bindings: Cell<Option<u32>>,
    #[gc(untraced)]
    max_transform_feedback_separate_attribs: Cell<Option<u32>>,
    #[gc(untraced)]
    uniform_buffer_offset_alignment: Cell<Option<u32>>,
}

pub(crate) struct ContextParameters {
    pub(crate) proxy: Proxy<RemoteContext>,
    pub(crate) version: WebGLVersion,
    pub(crate) realm: Gc<Realm>,
    pub(crate) canvas: Canvas,
    pub(crate) context_attributes: WebGLContextAttributes,
    pub(crate) supported_opengl_extensions: Vec<Vec<u8>>,
}

impl ContextState {
    pub(crate) fn new(defer_gc: &DeferGc<'_>, parameters: ContextParameters) -> Self {
        let canvas_cell = ForeignCellSlot::empty();
        // SAFETY: The canvas is a live cell of the heap that the runtime allocates from.
        unsafe { canvas_cell.set(Some(parameters.canvas.cell())) };
        Self {
            proxy: parameters.proxy,
            version: parameters.version,
            context_ref: RecordedCell::new(None),
            realm: parameters.realm,
            canvas_cell,
            canvas: parameters.canvas,
            drawing_buffer_memory: CompositorMemory::default(),
            dropped_objects: RefCell::new(Vec::new()),
            context_creation_parameters: parameters.context_attributes,
            actual_context_parameters: parameters.context_attributes,
            antialiasing_of_drawing_buffer: Cell::new(None),
            supported_opengl_extensions: RefCell::new(parameters.supported_opengl_extensions),
            error: Cell::new(GL_NO_ERROR),
            context_lost: Cell::new(false),
            context_restore_requested: Cell::new(false),
            loss_by_page: Cell::new(LossByPage::None),
            losses_by_gl: Cell::new(LossesByGL::default()),
            restore_timer: GcRefCell::new(None),
            delay_after_failed_restore: Cell::new(FIRST_DELAY_AFTER_FAILED_RESTORE),
            context_generation: Cell::new(0),
            unpack_state: Cell::new(PixelUnpackState::default()),
            unpack_flip_y: Cell::new(false),
            unpack_premultiply_alpha: Cell::new(false),
            unpack_colorspace_conversion: Cell::new(GL_BROWSER_DEFAULT_WEBGL),
            enabled_compressed_texture_formats: RefCell::new(Vec::new()),
            enabled_extensions: GcRefCell::new(Vec::new()),
            enabled_empty_extensions: RefCell::new(Vec::new()),
            array_buffer_binding: RecordedCell::new(None),
            default_vertex_array: VertexArrayState::new(defer_gc),
            current_program: RecordedCell::new(None),
            draw_framebuffer_binding: RecordedCell::new(None),
            renderbuffer_binding: RecordedCell::new(None),
            texture_2d_units: IndexedBindings::new(defer_gc),
            texture_cube_map_units: IndexedBindings::new(defer_gc),
            uniform_buffer_binding: RecordedCell::new(None),
            read_framebuffer_binding: RecordedCell::new(None),
            copy_read_buffer_binding: RecordedCell::new(None),
            copy_write_buffer_binding: RecordedCell::new(None),
            transform_feedback_buffer_binding: RecordedCell::new(None),
            pixel_pack_buffer_binding: RecordedCell::new(None),
            pixel_unpack_buffer_binding: RecordedCell::new(None),
            texture_2d_array_units: IndexedBindings::new(defer_gc),
            texture_3d_units: IndexedBindings::new(defer_gc),
            transform_feedback_binding: RecordedCell::new(None),
            any_samples_passed: RecordedCell::new(None),
            any_samples_passed_conservative: RecordedCell::new(None),
            transform_feedback_primitives_written: RecordedCell::new(None),
            current_vertex_array: RecordedCell::new(None),
            current_vertex_attrib_value_types: RefCell::new(HashMap::new()),
            max_vertex_attribs: Cell::new(None),
            max_combined_texture_image_units: Cell::new(None),
            max_draw_buffers: Cell::new(None),
            max_array_texture_layers: Cell::new(None),
            max_3d_texture_size: Cell::new(None),
            max_texture_size: Cell::new(None),
            max_cube_map_texture_size: Cell::new(None),
            max_uniform_buffer_bindings: Cell::new(None),
            max_transform_feedback_separate_attribs: Cell::new(None),
            uniform_buffer_offset_alignment: Cell::new(None),
            default_transform_feedback_buffer_bindings: IndexedBindings::new(defer_gc),
            default_transform_feedback_activity: TransformFeedbackActivity::default(),
            uniform_buffer_bindings: IndexedBindings::new(defer_gc),
            sampler_units: IndexedBindings::new(defer_gc),
            active_texture_unit: Cell::new(0),
        }
    }

    pub(crate) fn set_context_ref(&self, context_ref: ContextRef) {
        self.context_ref.set(Some(context_ref));
    }

    /// Gives the drawing buffer the size that the canvas has now.
    pub(crate) fn resize_drawing_buffer(&self, canvas_size: IntSize) {
        self.proxy.set_drawing_buffer_size(
            drawing_buffer_dimension(canvas_size.width),
            drawing_buffer_dimension(canvas_size.height),
        );
        self.antialiasing_of_drawing_buffer.set(None);
        if !self.context_lost.get() {
            self.count_drawing_buffer(canvas_size);
        }
    }

    /// GL decides this each time that it creates a drawing buffer.
    pub(crate) fn is_drawing_buffer_antialiased(&self) -> bool {
        if !self.context_creation_parameters.antialias {
            return false;
        }
        if let Some(is_antialiased) = self.antialiasing_of_drawing_buffer.get() {
            return is_antialiased;
        }
        let target = if self.is_webgl2() {
            GL_DRAW_FRAMEBUFFER
        } else {
            GL_FRAMEBUFFER
        };
        let bound_framebuffer = self
            .draw_framebuffer_binding
            .get()
            .and_then(|framebuffer| framebuffer.parent().handle(self).ok());
        if bound_framebuffer.is_some() {
            self.proxy.bind_framebuffer(target, 0);
        }
        let mut samples = [0];
        self.proxy.get_integerv_robust_angle(GL_SAMPLES, 1, &mut samples);
        if let Some(framebuffer) = bound_framebuffer {
            self.proxy.bind_framebuffer(target, framebuffer);
        }
        let is_antialiased = samples[0] > 0;
        self.antialiasing_of_drawing_buffer.set(Some(is_antialiased));
        is_antialiased
    }

    /// Counts the memory of a drawing buffer for a canvas of the size towards the next collection.
    pub(crate) fn count_drawing_buffer(&self, canvas_size: IntSize) {
        // NB: The Compositor draws into one buffer while it shows another.
        let mut bytes_per_pixel = 2 * 4;
        if self.actual_context_parameters.depth || self.actual_context_parameters.stencil {
            bytes_per_pixel += 4;
        }
        let dimension = |canvas_dimension| usize::try_from(drawing_buffer_dimension(canvas_dimension)).unwrap_or(0);
        let size = dimension(canvas_size.width)
            .saturating_mul(dimension(canvas_size.height))
            .saturating_mul(bytes_per_pixel);
        self.canvas.set_size_in_compositor(&self.drawing_buffer_memory, size);
    }

    pub(crate) fn context_ref(&self) -> ContextRef {
        self.context_ref
            .get()
            .expect("a context knows its cell from its creation on")
    }

    pub(crate) fn version(&self) -> WebGLVersion {
        self.version
    }

    pub(crate) fn is_webgl2(&self) -> bool {
        self.version == WebGLVersion::WebGL2
    }

    pub(crate) fn realm(&self) -> Gc<Realm> {
        self.realm
    }

    pub(crate) fn canvas(&self) -> Canvas {
        self.canvas
    }

    pub(crate) fn context_generation(&self) -> u64 {
        self.context_generation.get()
    }

    pub(crate) fn is_context_lost(&self) -> bool {
        self.context_lost.get()
    }

    /// Makes `error` the error of the context, unless it has one already, or the context is lost: A call on a lost
    /// context has no effect, so after the one CONTEXT_LOST_WEBGL, getError() returns NO_ERROR.
    // TODO: The specification of glGetError allows for a queue of errors, which this could keep.
    pub(crate) fn set_error(&self, error: u32) {
        if !self.context_lost.get() {
            self.set_error_even_if_lost(error);
        }
    }

    /// The methods of WEBGL_lose_context generate their errors on a lost context, too.
    pub(crate) fn set_error_even_if_lost(&self, error: u32) {
        if self.error.get() == GL_NO_ERROR {
            self.error.set(error);
        }
    }

    pub(crate) fn take_error(&self) -> u32 {
        if self.context_lost.get() {
            return self.error.replace(GL_NO_ERROR);
        }
        let local_error = self.proxy.take_pending_local_error();
        if local_error != GL_NO_ERROR {
            return local_error;
        }
        let context_error = self.proxy.get_error();
        if context_error != GL_NO_ERROR {
            return context_error;
        }
        self.error.replace(GL_NO_ERROR)
    }

    pub(crate) fn handle_of<O: Interface + Inherits<WebGLObject>>(&self, object: Ref<O>) -> Option<u32> {
        let handle = object.parent().handle(self).ok();
        if handle.is_none() {
            self.set_error(GL_INVALID_OPERATION);
        }
        handle
    }

    /// https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=58
    /// "Commands that accept shader or program object names will generate the error INVALID_VALUE if the provided name
    ///  is not the name of either a shader or program object"
    /// NB: So a deleted program or shader is an INVALID_VALUE where every other deleted object is an INVALID_OPERATION.
    pub(crate) fn handle_of_program_or_shader<O: Interface + Inherits<WebGLObject>>(
        &self,
        object: Ref<O>,
    ) -> Option<u32> {
        if object.parent().was_deleted_in(self) {
            self.set_error(GL_INVALID_VALUE);
            return None;
        }
        self.handle_of(object)
    }

    /// https://registry.khronos.org/webgl/specs/latest/2.0/#3.7.8
    /// The checks that vertexAttribPointer() and vertexAttribIPointer() each make of their offset.
    pub(crate) fn validate_vertex_attrib_offset(&self, offset: i64) -> bool {
        // "If offset is negative, an INVALID_VALUE error will be generated."
        if offset < 0 {
            self.set_error(GL_INVALID_VALUE);
            return false;
        }

        // "If no WebGLBuffer is bound to the ARRAY_BUFFER target and offset is non-zero, an INVALID_OPERATION error will
        //  be generated."
        if self.array_buffer_binding.get().is_none() && offset != 0 {
            self.set_error(GL_INVALID_OPERATION);
            return false;
        }
        true
    }

    /// https://registry.khronos.org/webgl/specs/latest/2.0/#3.7.8
    /// getVertexAttrib() returns the current value of a vertex attribute as the type of the vertexAttrib*() call that
    /// set it last.
    pub(crate) fn note_current_vertex_attrib_value_type(&self, index: u32, value_type: VertexAttribValueType) {
        // NB: GL rejects a call for an attribute that doesn't exist, so it sets no value, and leaves no type to note.
        if index >= self.max_vertex_attribs() {
            return;
        }
        let mut types = self.current_vertex_attrib_value_types.borrow_mut();
        if value_type == VertexAttribValueType::Float {
            types.remove(&index);
        } else {
            types.insert(index, value_type);
        }
    }

    /// A limit of the implementation, asked of GL once.
    fn limit(&self, cache: &Cell<Option<u32>>, pname: u32) -> u32 {
        if let Some(limit) = cache.get() {
            return limit;
        }
        let mut result = [0];
        self.proxy.get_integerv_robust_angle(pname, 1, &mut result);
        let limit = u32::try_from(result[0]).unwrap_or(0);
        cache.set(Some(limit));
        limit
    }

    pub(crate) fn max_vertex_attribs(&self) -> u32 {
        self.limit(&self.max_vertex_attribs, GL_MAX_VERTEX_ATTRIBS)
    }

    pub(crate) fn max_combined_texture_image_units(&self) -> u32 {
        self.limit(
            &self.max_combined_texture_image_units,
            GL_MAX_COMBINED_TEXTURE_IMAGE_UNITS,
        )
    }

    pub(crate) fn max_draw_buffers(&self) -> u32 {
        self.limit(&self.max_draw_buffers, GL_MAX_DRAW_BUFFERS)
    }

    pub(crate) fn max_array_texture_layers(&self) -> u32 {
        self.limit(&self.max_array_texture_layers, GL_MAX_ARRAY_TEXTURE_LAYERS)
    }

    pub(crate) fn max_3d_texture_size(&self) -> u32 {
        self.limit(&self.max_3d_texture_size, GL_MAX_3D_TEXTURE_SIZE)
    }

    /// Whether GL attaches the level of the texture to a framebuffer as an image of a texture of `target`. It refuses a
    /// texture that was never bound, or that was bound to another target, and keeps the attachment that it has.
    pub(crate) fn can_attach_texture(&self, texture: Ref<WebGLTexture>, target: u32, level: i32) -> bool {
        if texture.target() != Some(target) {
            return false;
        }
        // NB: Asking for a limit waits for the Compositor, and every texture may have a first level.
        if level <= 0 {
            return level == 0;
        }
        let max_size = match target {
            GL_TEXTURE_3D => self.max_3d_texture_size(),
            GL_TEXTURE_CUBE_MAP => self.limit(&self.max_cube_map_texture_size, GL_MAX_CUBE_MAP_TEXTURE_SIZE),
            _ => self.limit(&self.max_texture_size, GL_MAX_TEXTURE_SIZE),
        };
        max_size
            .checked_ilog2()
            .is_some_and(|max_level| level as u32 <= max_level)
    }

    pub(crate) fn max_uniform_buffer_bindings(&self) -> u32 {
        self.limit(&self.max_uniform_buffer_bindings, GL_MAX_UNIFORM_BUFFER_BINDINGS)
    }

    pub(crate) fn uniform_buffer_offset_alignment(&self) -> u32 {
        self.limit(
            &self.uniform_buffer_offset_alignment,
            GL_UNIFORM_BUFFER_OFFSET_ALIGNMENT,
        )
    }

    pub(crate) fn max_transform_feedback_separate_attribs(&self) -> u32 {
        self.limit(
            &self.max_transform_feedback_separate_attribs,
            GL_MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS,
        )
    }

    /// NB: GL refuses a vertexAttribPointer() or vertexAttribIPointer() call with a size, type or stride that the
    ///     attribute can't have, and keeps the buffer that the attribute had.
    pub(crate) fn gl_accepts_vertex_attrib_pointer(
        &self,
        size: i32,
        r#type: u32,
        stride: i32,
        offset: i64,
        pointer_kind: VertexAttribPointerKind,
    ) -> bool {
        let size_of_type: i64 = match (r#type, pointer_kind) {
            (GL_BYTE | GL_UNSIGNED_BYTE, _) => 1,
            (GL_SHORT | GL_UNSIGNED_SHORT, _) => 2,
            (GL_FLOAT, VertexAttribPointerKind::Float) => 4,
            (GL_INT | GL_UNSIGNED_INT, _) if self.is_webgl2() => 4,
            (GL_HALF_FLOAT, VertexAttribPointerKind::Float) if self.is_webgl2() => 2,
            (GL_INT_2_10_10_10_REV | GL_UNSIGNED_INT_2_10_10_10_REV, VertexAttribPointerKind::Float)
                if self.is_webgl2() =>
            {
                if size != 4 {
                    return false;
                }
                4
            }
            _ => return false,
        };
        // NB: WebGL allows strides of at most 255, and an offset and stride must be multiples of the size of the type.
        (1..=4).contains(&size)
            && (0..=255).contains(&stride)
            && i64::from(stride) % size_of_type == 0
            && offset % size_of_type == 0
    }

    /// vertexAttribPointer() and vertexAttribIPointer() use the buffer bound to ARRAY_BUFFER for the attribute.
    pub(crate) fn note_attribute_buffer_binding(&self, vm: &Vm, index: u32) {
        // NB: GL rejects an attribute that doesn't exist.
        if index >= self.max_vertex_attribs() {
            return;
        }
        let buffer = self.array_buffer_binding.get();
        self.attribute_buffer_bindings(|bindings| bindings.set(vm, index, buffer));
    }

    pub(crate) fn current_vertex_attrib_value_type(&self, index: u32) -> VertexAttribValueType {
        self.current_vertex_attrib_value_types
            .borrow()
            .get(&index)
            .copied()
            .unwrap_or(VertexAttribValueType::Float)
    }

    pub(crate) fn handle_for_deletion_of<O: Interface + Inherits<WebGLObject>>(&self, object: Ref<O>) -> Option<u32> {
        match object.parent().handle_for_deletion(self) {
            Ok(handle) => handle,
            Err(_) => {
                self.set_error(GL_INVALID_OPERATION);
                None
            }
        }
    }

    pub(crate) fn set_current_program(&self, program: Option<Ref<WebGLProgram>>) {
        if let Some(program) = program {
            program.did_attach();
        }
        if let Some(previous_program) = self.current_program.replace(program)
            && let Some(handle) = previous_program.did_detach()
        {
            self.delete_program_in_gl(previous_program, handle);
        }
    }

    /// Deleting a program detaches its shaders, which may have been deleted before it.
    pub(crate) fn delete_program_in_gl(&self, program: Ref<WebGLProgram>, handle: u32) {
        self.proxy.delete_program(handle);
        for attached_shader in [&program.attached_vertex_shader, &program.attached_fragment_shader] {
            if let Some(shader) = attached_shader.take() {
                self.did_detach_shader(shader);
            }
        }
    }

    pub(crate) fn did_detach_shader(&self, shader: Ref<WebGLShader>) {
        if let Some(handle) = shader.did_detach() {
            self.proxy.delete_shader(handle);
        }
    }

    /// NB: An is*() function answers false for an object of another context, and generates no error for it.
    pub(crate) fn handle_for_query_of<O: Interface + Inherits<WebGLObject>>(&self, object: Ref<O>) -> Option<u32> {
        object.parent().handle_for_query(self).ok().flatten()
    }

    pub(crate) fn read_texture_image_source(
        &self,
        source: &TexImageSource,
        format: u32,
        r#type: u32,
    ) -> WebIdlResult<Option<(Frame, FrameUpload)>> {
        let format_and_type_upload_images = texture_export_format(format, r#type).is_some();
        let extension_for_type = match r#type {
            // https://registry.khronos.org/webgl/extensions/OES_texture_float/
            // When this extension is enabled:
            // The texImage2D and texSubImage2D entry points taking ImageData, HTMLImageElement, HTMLCanvasElement and
            // HTMLVideoElement are extended to accept the pixel type FLOAT.
            GL_FLOAT => Some("OES_texture_float"),
            // https://registry.khronos.org/webgl/extensions/OES_texture_half_float/
            // The texImage2D and texSubImage2D entry points taking ImageData, HTMLImageElement, HTMLCanvasElement and
            // HTMLVideoElement are extended to accept the pixel type HALF_FLOAT_OES.
            GL_HALF_FLOAT_OES => Some("OES_texture_half_float"),
            _ => None,
        };
        if let Some(extension) = extension_for_type
            && self.version() == WebGLVersion::WebGL1
            && (!self.extension_enabled(extension) || !format_and_type_upload_images)
        {
            self.set_error(GL_INVALID_ENUM);
            return Ok(None);
        }
        let frame = match *source {
            TexImageSource::VideoFrame(video) => match video
                .held_frame()
                .map(Frame::Video)
                .or_else(|| video.frame().map(Frame::Image))
            {
                Some(frame) => format_and_type_upload_images.then_some(frame),
                None => {
                    self.set_error(if video.is_closed() {
                        GL_INVALID_OPERATION
                    } else {
                        GL_INVALID_VALUE
                    });
                    return Ok(None);
                }
            },
            TexImageSource::ImageBitmap(image_bitmap) => match image_bitmap.frame() {
                Some(image_frame) => format_and_type_upload_images.then_some(Frame::Image(image_frame)),
                // If this function is called with an ImageBitmap that has been neutered, an INVALID_VALUE error is
                // generated.
                None => {
                    self.set_error(GL_INVALID_VALUE);
                    return Ok(None);
                }
            },
            TexImageSource::ImageData(image_data) => match image_data.pixels() {
                Some(_) if !format_and_type_upload_images => None,
                Some(pixels) => {
                    let (width, height) = image_data.size();
                    let pitch = width as usize * 4;
                    // SAFETY: Nothing runs script while the pixels are copied.
                    let Some(image_frame) = (unsafe {
                        image_frame_from_pixels(pixels, pitch, width as i32, height as i32, ColorSpace::Srgb)
                    }) else {
                        self.set_error(GL_INVALID_VALUE);
                        return Ok(None);
                    };
                    Some(Frame::Image(image_frame))
                }
                // If this function is called with an ImageData whose data attribute has been neutered, an
                // INVALID_VALUE error is generated.
                None => {
                    self.set_error(GL_INVALID_VALUE);
                    return Ok(None);
                }
            },
            TexImageSource::HTMLImageElement(object) => format_and_type_upload_images
                .then(|| texture_image_frame(object, self.unpack_premultiply_alpha.get()).map(Frame::Image))
                .flatten(),
            TexImageSource::HTMLCanvasElement(object) => format_and_type_upload_images
                .then(|| {
                    let canvas = canvas_element(object);
                    html_canvas_element::canvas_id_to_upload(&canvas)
                        .map(Frame::Canvas2D)
                        .or_else(|| html_canvas_element::frame(&canvas, ReadIn::Srgb).map(Frame::Image))
                })
                .flatten(),
            TexImageSource::OffscreenCanvas(object) => format_and_type_upload_images
                .then(|| object.frame(ReadIn::Srgb).map(Frame::Image))
                .flatten(),
            TexImageSource::HTMLVideoElement(object) => format_and_type_upload_images
                .then(|| capture_video_frame(object).map(Frame::Video))
                .flatten(),
        };
        reject_texture_image_source_that_is_not_origin_clean(source)?;
        let Some(frame) = frame else {
            return Ok(None);
        };
        // The first pixel transferred from the source to the WebGL implementation corresponds to the upper left
        // corner of the source. This behavior is modified by the UNPACK_FLIP_Y_WEBGL pixel storage parameter,
        // except for ImageBitmap arguments, as described in the abovementioned section.
        // https://registry.khronos.org/webgl/specs/latest/1.0/#PIXEL_STORAGE_PARAMETERS
        // If the TexImageSource is an ImageBitmap, then these three parameters will be ignored.
        let (flip_y, premultiply_alpha) = match (source, &frame) {
            (TexImageSource::ImageBitmap(_), Frame::Image(bitmap)) => (
                false,
                bitmap.alpha_type_value() == libimagedecoderclient_rust::image::AlphaType::Premultiplied as i32,
            ),
            _ => (self.unpack_flip_y.get(), self.unpack_premultiply_alpha.get()),
        };
        let upload = FrameUpload {
            destination_size: None,
            flip_y,
            premultiply_alpha,
        };
        Ok(Some((frame, upload)))
    }

    /// https://registry.khronos.org/webgl/specs/latest/2.0/#PIXEL_STORE_PARAM_CONSTRAINTS
    /// If UNPACK_FLIP_Y_WEBGL or UNPACK_PREMULTIPLY_ALPHA_WEBGL is set to true, texImage2D and texSubImage2D generate
    /// an INVALID_OPERATION error if they upload data from a PIXEL_UNPACK_BUFFER.
    /// If UNPACK_FLIP_Y_WEBGL or UNPACK_PREMULTIPLY_ALPHA_WEBGL is set to true, texImage3D and texSubImage3D generate
    /// an INVALID_OPERATION error if they upload data from a PIXEL_UNPACK_BUFFER or a non-null client side
    /// ArrayBufferView.
    pub(crate) fn unpack_flags_allow_upload_without_conversion(&self) -> bool {
        if self.unpack_flip_y.get() || self.unpack_premultiply_alpha.get() {
            self.set_error(GL_INVALID_OPERATION);
            return false;
        }
        true
    }

    /// The handle of a uniform location, or None if there is none to set: silently where the location is null, and with
    /// an error where it is not one of the current program.
    pub(crate) fn uniform_location_handle(&self, location: Option<Ref<WebGLUniformLocation>>) -> Option<i32> {
        let handle = location?.handle(self.current_program.get()).ok();
        if handle.is_none() {
            self.set_error(GL_INVALID_OPERATION);
        }
        handle
    }

    pub(crate) fn set_uniform_values<L: NumberList>(
        &self,
        location: Option<Ref<WebGLUniformLocation>>,
        list: &L,
        src_offset: u64,
        src_length: u32,
        group_size: usize,
        send: impl FnOnce(&Proxy<RemoteContext>, i32, i32, &[u8]),
    ) {
        let Some(location_handle) = self.uniform_location_handle(location) else {
            return;
        };
        let Ok(values) = list_bytes(list, src_offset, src_length) else {
            self.set_error(GL_INVALID_VALUE);
            return;
        };
        let Some(count) = values.gl_count_of_whole_groups_of(group_size) else {
            self.set_error(GL_INVALID_VALUE);
            return;
        };
        send(&self.proxy, location_handle, count, values.as_bytes());
    }

    /// The state of the bound vertex array object.
    fn vertex_array<R>(&self, f: impl FnOnce(&VertexArrayState) -> R) -> R {
        match self.current_vertex_array.get() {
            Some(VertexArrayBinding::WebGL2(array)) => f(&array.state),
            Some(VertexArrayBinding::Oes(array)) => f(&array.state),
            None => f(&self.default_vertex_array),
        }
    }

    pub(crate) fn element_array_buffer_binding(&self) -> Option<Ref<WebGLBuffer>> {
        self.vertex_array(|array| array.element_array_buffer_binding.get())
    }

    pub(crate) fn set_element_array_buffer_binding(&self, buffer: Option<Ref<WebGLBuffer>>) {
        self.vertex_array(|array| array.element_array_buffer_binding.set(buffer));
    }

    /// The texture of the active texture unit in texture bindings of a target.
    pub(crate) fn bound_texture(&self, units: &IndexedBindings<WebGLTexture>) -> Option<Ref<WebGLTexture>> {
        units.get(self.active_texture_unit.get())
    }

    /// The texture bindings of a target that bindTexture() takes.
    pub(crate) fn texture_units(&self, target: u32) -> Option<&IndexedBindings<WebGLTexture>> {
        match target {
            GL_TEXTURE_2D => Some(&self.texture_2d_units),
            GL_TEXTURE_CUBE_MAP => Some(&self.texture_cube_map_units),
            GL_TEXTURE_2D_ARRAY if self.is_webgl2() => Some(&self.texture_2d_array_units),
            GL_TEXTURE_3D if self.is_webgl2() => Some(&self.texture_3d_units),
            _ => None,
        }
    }

    /// https://registry.khronos.org/webgl/specs/latest/1.0/#5.14.8
    /// "If no WebGLTexture is bound (e.g., passing null or 0 to bindTexture) then attempts to modify or query the
    /// texture object shall generate an INVALID_OPERATION error."
    ///
    /// Generates that error, and returns false, when `target` is one that a function of `targets` takes, and no texture
    /// is bound to it. Any other target is left for GL to reject.
    pub(crate) fn has_texture_bound_to(&self, target: u32, targets: TextureTargets) -> bool {
        let bind_target = match (targets, target) {
            (TextureTargets::Texture, _)
            | (TextureTargets::Texture2D, GL_TEXTURE_2D | GL_TEXTURE_CUBE_MAP)
            | (TextureTargets::Image2D, GL_TEXTURE_2D)
            | (TextureTargets::Texture3D, GL_TEXTURE_2D_ARRAY | GL_TEXTURE_3D) => target,
            (TextureTargets::Image2D, GL_TEXTURE_CUBE_MAP_POSITIVE_X..=GL_TEXTURE_CUBE_MAP_NEGATIVE_Z) => {
                GL_TEXTURE_CUBE_MAP
            }
            _ => return true,
        };
        let Some(units) = self.texture_units(bind_target) else {
            return true;
        };
        if self.bound_texture(units).is_some() {
            return true;
        }
        self.set_error(GL_INVALID_OPERATION);
        false
    }

    /// Whether `format` is a compressed texture format of an enabled extension, generating the error if not.
    pub(crate) fn compressed_texture_format_is_enabled(&self, format: u32) -> bool {
        if self.enabled_compressed_texture_formats.borrow().contains(&format) {
            return true;
        }
        self.set_error(GL_INVALID_ENUM);
        false
    }

    /// The pixel unpack buffer, origin-clean and bound texture checks that every texture upload makes first.
    pub(crate) fn allows_texture_upload(
        &self,
        target: u32,
        targets: TextureTargets,
        source: UploadSource,
    ) -> WebIdlResult<bool> {
        // https://registry.khronos.org/webgl/specs/latest/2.0/#3.7.6
        let error = match (source, self.pixel_unpack_buffer_binding.get().is_some()) {
            // If no WebGLBuffer is bound to the PIXEL_UNPACK_BUFFER target, generates an INVALID_OPERATION error.
            (UploadSource::PixelUnpackBuffer(_), false) => Some(GL_INVALID_OPERATION),
            // offset is the byte offset into the WebGLBuffer's data store; generates an INVALID_VALUE error if it's less
            // than 0.
            (UploadSource::PixelUnpackBuffer(offset), true) if offset < 0 => Some(GL_INVALID_VALUE),
            // If a WebGLBuffer is bound to the PIXEL_UNPACK_BUFFER target, generates an INVALID_OPERATION error.
            (UploadSource::ArrayBufferView | UploadSource::Image(_), true) => Some(GL_INVALID_OPERATION),
            _ => None,
        };
        if let Some(error) = error {
            self.set_error(error);
            return Ok(false);
        }
        if let UploadSource::Image(image) = source {
            reject_texture_image_source_that_is_not_origin_clean(image)?;
        }
        Ok(self.has_texture_bound_to(target, targets))
    }

    /// The buffers of the vertex attributes of the bound vertex array object.
    pub(crate) fn attribute_buffer_bindings<R>(&self, f: impl FnOnce(&IndexedBindings<WebGLBuffer>) -> R) -> R {
        self.vertex_array(|array| f(&array.attribute_buffer_bindings))
    }

    /// The indexed TRANSFORM_FEEDBACK_BUFFER bindings of the bound transform feedback object.
    pub(crate) fn transform_feedback_buffer_bindings<R>(
        &self,
        f: impl FnOnce(&IndexedBindings<WebGLBuffer>) -> R,
    ) -> R {
        match self.transform_feedback_binding.get() {
            Some(transform_feedback) => f(&transform_feedback.buffer_bindings),
            None => f(&self.default_transform_feedback_buffer_bindings),
        }
    }

    /// NB: Whether transform feedback is active is state of the bound transform feedback object.
    pub(crate) fn transform_feedback_activity<R>(&self, f: impl FnOnce(&TransformFeedbackActivity) -> R) -> R {
        match self.transform_feedback_binding.get() {
            Some(transform_feedback) => f(&transform_feedback.activity),
            None => f(&self.default_transform_feedback_activity),
        }
    }

    /// Marks the canvas for presenting at the next compositing after a draw operation into the framebuffer bound to the
    /// target, if that's the drawing buffer — a draw into a framebuffer object changes nothing the canvas shows.
    /// https://registry.khronos.org/webgl/specs/latest/1.0/#THE_DRAWING_BUFFER
    pub(crate) fn did_draw_into_framebuffer_bound_to(&self, target: u32) {
        let framebuffer = if target == GL_READ_FRAMEBUFFER {
            self.read_framebuffer_binding.get()
        } else {
            self.draw_framebuffer_binding.get()
        };
        if framebuffer.is_none() {
            self.canvas.did_change_content();
        }
    }

    pub(crate) fn did_update_canvas_content(&self) {
        self.did_draw_into_framebuffer_bound_to(GL_DRAW_FRAMEBUFFER);
    }

    /// https://registry.khronos.org/webgl/specs/latest/1.0/#CONTEXT_LOST
    pub(crate) fn mark_lost(&self) -> bool {
        if self.context_lost.replace(true) {
            return false;
        }
        self.proxy.set_lost();
        self.canvas.set_size_in_compositor(&self.drawing_buffer_memory, 0);
        // NB: The next getError() has to return CONTEXT_LOST_WEBGL, once.
        self.error.set(GL_CONTEXT_LOST_WEBGL);
        true
    }

    pub(crate) fn set_context_restore_requested(&self, requested: bool) {
        self.context_restore_requested.set(requested);
    }

    pub(crate) fn mark_lost_by_gl(&self) -> bool {
        if !self.mark_lost() {
            return false;
        }
        self.proxy.destroy_context();
        let losses = self.losses_by_gl.get().after_loss_at(MonotonicTime::now());
        self.losses_by_gl.set(losses);
        true
    }

    /// Returns false if the context was lost already.
    pub(crate) fn mark_lost_by_page(&self) -> bool {
        if !self.mark_lost() {
            return false;
        }
        self.loss_by_page.set(LossByPage::UntilRestoreContext);
        self.proxy.destroy_context();
        true
    }

    /// Returns false if the page did not lose the context, or has not canceled the "webglcontextlost" event of the loss.
    pub(crate) fn allow_restoring_context_lost_by_page(&self) -> bool {
        if self.loss_by_page.get() == LossByPage::None || !self.context_restore_requested.get() {
            return false;
        }
        self.loss_by_page.set(LossByPage::RestoreContextCalled);
        true
    }

    pub(crate) fn wants_restoring(&self) -> bool {
        self.context_lost.get()
            && self.context_restore_requested.get()
            && self.loss_by_page.get() != LossByPage::UntilRestoreContext
    }

    pub(crate) fn time_until_restoring(&self) -> Duration {
        self.losses_by_gl.get().time_until_restoring(MonotonicTime::now())
    }

    /// The new replayer context has no GL objects: the page creates its objects anew once told of the restore. Returns
    /// false if the new context is lost already, which leaves this one lost.
    pub(crate) fn restore(&self, vm: &Vm, transport: RemoteContext, supported_opengl_extensions: Vec<Vec<u8>>) -> bool {
        self.proxy.restore(transport);
        if self.proxy.is_lost() {
            self.proxy.destroy_context();
            return false;
        }
        self.antialiasing_of_drawing_buffer.set(None);
        self.count_drawing_buffer(self.canvas.bitmap_size());
        self.supported_opengl_extensions.replace(supported_opengl_extensions);
        self.enabled_extensions
            .borrow_mut(vm)
            .retain(EnabledExtension::stays_enabled_when_context_is_lost);
        self.enabled_empty_extensions.replace(Vec::new());
        self.enabled_compressed_texture_formats.replace(Vec::new());

        self.dropped_objects.take();
        self.context_generation.set(self.context_generation.get() + 1);
        self.unpack_state.set(PixelUnpackState::default());
        self.unpack_flip_y.set(false);
        self.unpack_premultiply_alpha.set(false);
        self.unpack_colorspace_conversion.set(GL_BROWSER_DEFAULT_WEBGL);
        self.reset_client_side_state();

        self.context_lost.set(false);
        self.context_restore_requested.set(false);
        self.delay_after_failed_restore.set(FIRST_DELAY_AFTER_FAILED_RESTORE);
        if let Some(timer) = self.restore_timer.borrow_mut(vm).take() {
            timer.stop();
        }
        self.loss_by_page.set(LossByPage::None);
        self.error.set(GL_NO_ERROR);
        true
    }

    fn reset_client_side_state(&self) {
        self.array_buffer_binding.set(None);
        self.default_vertex_array.element_array_buffer_binding.set(None);
        self.current_program.set(None);
        self.draw_framebuffer_binding.set(None);
        self.renderbuffer_binding.set(None);
        self.texture_2d_units.clear();
        self.texture_cube_map_units.clear();
        self.uniform_buffer_binding.set(None);
        self.read_framebuffer_binding.set(None);
        self.copy_read_buffer_binding.set(None);
        self.copy_write_buffer_binding.set(None);
        self.transform_feedback_buffer_binding.set(None);
        self.pixel_pack_buffer_binding.set(None);
        self.pixel_unpack_buffer_binding.set(None);
        self.texture_2d_array_units.clear();
        self.texture_3d_units.clear();
        self.transform_feedback_binding.set(None);
        self.current_vertex_array.set(None);
        self.current_vertex_attrib_value_types.borrow_mut().clear();
        self.max_vertex_attribs.set(None);
        self.max_combined_texture_image_units.set(None);
        self.max_draw_buffers.set(None);
        self.max_uniform_buffer_bindings.set(None);
        self.max_array_texture_layers.set(None);
        self.max_3d_texture_size.set(None);
        self.max_texture_size.set(None);
        self.max_cube_map_texture_size.set(None);
        self.max_transform_feedback_separate_attribs.set(None);
        self.uniform_buffer_offset_alignment.set(None);
        self.default_vertex_array.attribute_buffer_bindings.clear();
        self.default_transform_feedback_buffer_bindings.clear();
        self.default_transform_feedback_activity.reset();
        self.uniform_buffer_bindings.clear();
        self.sampler_units.clear();
        self.active_texture_unit.set(0);
        self.any_samples_passed.set(None);
        self.any_samples_passed_conservative.set(None);
        self.transform_feedback_primitives_written.set(None);
    }
}

// If this function is called with an HTMLImageElement or HTMLVideoElement whose origin differs from the origin of the
// containing Document, or with an HTMLCanvasElement, ImageBitmap or OffscreenCanvas whose bitmap's origin-clean flag is
// set to false, a SECURITY_ERR exception must be thrown. See Origin Restrictions.
// https://registry.khronos.org/webgl/specs/latest/1.0/#ORIGIN_RESTRICTIONS
fn reject_texture_image_source_that_is_not_origin_clean(source: &TexImageSource) -> WebIdlResult<()> {
    if tex_image_source_is_not_origin_clean(source) {
        return Err(Exception::dom(
            "SecurityError",
            "Cannot upload a texture source that is not origin-clean",
        ));
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/canvas.html#the-image-argument-is-not-origin-clean
fn tex_image_source_is_not_origin_clean(source: &TexImageSource) -> bool {
    match *source {
        TexImageSource::ImageBitmap(image_bitmap) => !image_bitmap.origin_clean(),
        TexImageSource::ImageData(_) | TexImageSource::VideoFrame(_) => false,
        TexImageSource::HTMLImageElement(object) => CanvasImageSourceKind::HTMLImageElement.is_not_origin_clean(object),
        TexImageSource::HTMLCanvasElement(object) => !html_canvas_element::is_origin_clean(&canvas_element(object)),
        TexImageSource::HTMLVideoElement(object) => CanvasImageSourceKind::HTMLVideoElement.is_not_origin_clean(object),
        TexImageSource::OffscreenCanvas(object) => !object.is_origin_clean(),
    }
}
