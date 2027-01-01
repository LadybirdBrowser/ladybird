/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state that CanvasRenderingContext2D and OffscreenCanvasRenderingContext2D share: the drawing state, the current
//! default path, and the backing storage, which is a context in the Compositor that the context records commands for.

use core::cell::{Cell, Ref as CellRef, RefCell, RefMut};
use core::marker::PhantomData;
use core::ops::Deref;

use ak::Utf16String;
use libcompositing_rust::display_list::canvas_2d::{Compositing, Paint, Stroke};
use libcompositing_rust::display_list::canvas_2d_recorder::{AlphaType, ColorSpace, Recorder};
use libcompositing_rust::display_list::commands::{Canvas2DShadow, CanvasId};
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::path::Path;
use libgfx_rust::text_layout::ShapingLanguage;
use libgfx_rust::{
    AffineTransform, CapStyle, Color, CompositingAndBlendingOperator, FloatRect, IntRect, IntSize, JoinStyle,
    ScalingMode, WindingRule,
};
use libjs_rust::api::{DeferGc, ForeignCellSlot, Gc, GcRefCell, GcRefMut, Realm, Trace, Visitor, Vm};

use libweb_rust::canvas_values::{
    CanvasFontMetrics, CanvasParsedFont, CanvasStyleValue, color_is_computationally_independent, parse_color,
};

use super::canvas::{Canvas, FontSelection, ResolvedFont, font_metrics_of};
use super::compositor_memory::CompositorMemory;
use super::drawing_state::{CanvasColor, DrawingState, FillOrStrokeStyle};
use super::host::CompositorTransport;
use crate::bindings::interface::Wrappable;
use crate::html::canvas_rendering_context2d::CanvasDirection;
use crate::html::canvas_rendering_context2d_settings::CanvasRenderingContext2DSettings;
use crate::html::predefined_color_space::PredefinedColorSpace;

pub(crate) type CanvasRecorder = Recorder<CompositorTransport>;

/// What tells the two kinds of 2D context apart: the canvas that each draws for, an HTMLCanvasElement or an
/// OffscreenCanvas. Everything else they share.
pub(crate) trait CanvasKind: 'static {}

/// The kind of a CanvasRenderingContext2D.
pub(crate) struct OnScreen;
/// The kind of an OffscreenCanvasRenderingContext2D.
pub(crate) struct Offscreen;

impl CanvasKind for OnScreen {}
impl CanvasKind for Offscreen {}

/// The attributes and operations that CanvasRenderingContext2D and OffscreenCanvasRenderingContext2D share are
/// implemented once, for every `K`.
pub(crate) struct RenderingContext2D<K: CanvasKind> {
    state: ContextState,
    kind: PhantomData<K>,
}

impl<K: CanvasKind> RenderingContext2D<K> {
    pub(crate) fn new(_: &DeferGc<'_>, state: ContextState) -> Self {
        Self {
            state,
            kind: PhantomData,
        }
    }
}

impl<K: CanvasKind> Deref for RenderingContext2D<K> {
    type Target = ContextState;

    fn deref(&self) -> &ContextState {
        &self.state
    }
}

// SAFETY: The state holds every cell that a context can reach.
unsafe impl<K: CanvasKind> Trace for RenderingContext2D<K> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.state.trace(visitor);
    }
}

impl<K: CanvasKind> Wrappable for RenderingContext2D<K> {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.state.canvas.relevant_realm()
    }

    const OWNS_EXTERNAL_MEMORY: bool = true;

    fn external_memory_size(&self) -> usize {
        self.state.external_memory_size()
    }
}

/// The backing storage of a context: the recorder of the commands of its context in the Compositor. Dropping it
/// destroys that context.
pub(crate) struct BackingStorage {
    recorder: CanvasRecorder,
}

impl BackingStorage {
    /// The backing storage of a canvas that shows the frame, if the page of the canvas has a Compositor.
    pub(crate) fn showing_frame(canvas: Canvas, frame: &ImageFrameHandle) -> Option<Self> {
        let size = frame.size();
        let mut recorder = Recorder::new(canvas.create_transport()?);
        if !recorder.create_context(size, true, false, ColorSpace::Srgb) {
            return None;
        }
        let rect = IntRect::new(0, 0, size.width, size.height).to_float();
        recorder.prepare_to_record();
        recorder.draw_image_frame(frame, rect, rect, ScalingMode::NearestNeighbor, &Compositing::default());
        recorder.present();
        Some(Self { recorder })
    }

    pub(crate) fn canvas_id(&self) -> Option<CanvasId> {
        self.recorder.canvas_id()
    }
}

impl Drop for BackingStorage {
    fn drop(&mut self) {
        // Flush the shared stream before destroying the context: it may still hold commands targeting this canvas, and
        // DrawCanvas commands from other canvases referencing it, which must replay while it is alive.
        self.recorder.flush();
        self.recorder.destroy_context();
    }
}

/// A readback of the pixels of a rectangle of the canvas.
#[derive(Clone)]
struct CachedReadback {
    pixels: ImageFrameHandle,
    rect: IntRect,
    alpha_type: AlphaType,
    color_space: ColorSpace,
}

/// A color that a context was given as a string. Context-independent simple colors store a resolved color. Other
/// colors store their parsed style value so they can be resolved against the current canvas context on every use. An
/// entry with neither is a parse failure.
struct ColorCacheEntry {
    input: Utf16String,
    parsed_value: Option<CanvasStyleValue>,
    resolved_color: Option<CanvasColor>,
}

const MAX_COLOR_CACHE_SIZE: usize = 8;
const MAX_COLOR_CACHE_INPUT_LENGTH: usize = 128;

/// A value of the font attribute, parsed. An entry without a parsed value is a parse failure. A font that depends on
/// the style of the canvas is resolved on every use, so only a font that does not is stored, with the text drawing
/// styles that it was resolved with.
struct FontCacheEntry {
    input: Utf16String,
    parsed_value: Option<CanvasParsedFont>,
    resolved_font: Option<(FontSelection, ResolvedFont)>,
}

const MAX_FONT_CACHE_SIZE: usize = 16;
const MAX_FONT_CACHE_INPUT_LENGTH: usize = 256;

/// What a context is created with.
pub(crate) struct ContextParameters {
    pub(crate) canvas: Canvas,
    pub(crate) context_attributes: CanvasRenderingContext2DSettings,
    pub(crate) size: IntSize,
}

#[derive(Trace)]
pub(crate) struct ContextState {
    canvas_cell: ForeignCellSlot,
    #[gc(untraced = "canvas_cell keeps the canvas alive")]
    canvas: Canvas,
    #[gc(untraced)]
    pub(crate) context_attributes: CanvasRenderingContext2DSettings,
    #[gc(untraced)]
    size: Cell<IntSize>,
    /// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-origin-clean
    #[gc(untraced)]
    origin_clean: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-context-lost
    #[gc(untraced)]
    context_lost: Cell<bool>,
    /// The drawing state stack, with the current drawing state last.
    states: GcRefCell<Vec<DrawingState>>,
    /// The current default path, in the coordinates of the current transformation matrix.
    #[gc(untraced)]
    path: RefCell<Path>,
    /// The matrix in whose coordinates the current default path is.
    ///
    /// NB: This is the current transformation matrix while that matrix is invertible. A path cannot be kept in the
    ///     coordinates of a matrix that is not invertible, so it stays in those of the last matrix that was.
    #[gc(untraced)]
    path_transform: Cell<AffineTransform>,
    #[gc(untraced)]
    backing_storage: RefCell<Option<BackingStorage>>,
    /// Whether the Compositor is gone that held the backing storage. No other takes its place before the context is
    /// restored.
    #[gc(untraced)]
    backing_storage_is_lost: Cell<bool>,
    #[gc(untraced)]
    backing_storage_memory: CompositorMemory,
    /// OPTIMIZATION: A readback requires a synchronous IPC to the Compositor, so its pixels are reused while no
    /// drawing command has changed them.
    #[gc(untraced)]
    cached_readback: RefCell<Option<CachedReadback>>,
    #[gc(untraced)]
    color_cache: RefCell<Vec<ColorCacheEntry>>,
    #[gc(untraced)]
    font_cache: RefCell<Vec<FontCacheEntry>>,
}

fn empty_path() -> Path {
    Path::new()
}

/// The paint of a draw with the style in a context of the color space, with the image of a pattern added to the stream
/// of the recorder. A pattern samples its image smoothly where the context has image smoothing enabled.
pub(crate) fn paint_of<'a>(
    recorder: &CanvasRecorder,
    style: &'a FillOrStrokeStyle,
    color_space: PredefinedColorSpace,
    image_smoothing_enabled: bool,
) -> Paint<'a> {
    match style {
        FillOrStrokeStyle::Color(color) => Paint::Color(color.in_color_space),
        // SAFETY: Nothing adds a stop to the gradient while the recorder records the paint.
        FillOrStrokeStyle::Gradient(gradient) => unsafe { gradient.paint_unguarded(color_space) },
        FillOrStrokeStyle::Pattern(pattern) => Paint::Pattern {
            image: pattern.image().map(|frame| recorder.add_image_frame(frame)),
            repetition: pattern.repetition(),
            transform: pattern.transform(),
            smoothing_enabled: image_smoothing_enabled,
        },
    }
}

impl ContextState {
    pub(crate) fn new(_: &DeferGc<'_>, parameters: ContextParameters) -> Self {
        let canvas_cell = ForeignCellSlot::empty();
        // SAFETY: The canvas is a live cell of the heap that the runtime allocates from.
        unsafe { canvas_cell.set(Some(parameters.canvas.cell())) };
        Self {
            canvas_cell,
            canvas: parameters.canvas,
            context_attributes: parameters.context_attributes,
            size: Cell::new(parameters.size),
            origin_clean: Cell::new(true),
            context_lost: Cell::new(false),
            states: GcRefCell::new(vec![DrawingState::default()]),
            path: RefCell::new(empty_path()),
            path_transform: Cell::new(AffineTransform::identity()),
            backing_storage: RefCell::new(None),
            backing_storage_is_lost: Cell::new(false),
            backing_storage_memory: CompositorMemory::default(),
            cached_readback: RefCell::new(None),
            color_cache: RefCell::new(Vec::new()),
            font_cache: RefCell::new(Vec::new()),
        }
    }

    /// The canvas, which the canvas attribute returns.
    pub(crate) fn canvas_handle(&self) -> Canvas {
        self.canvas
    }

    pub(crate) fn size(&self) -> IntSize {
        self.size.get()
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-origin-clean
    pub(crate) fn origin_clean(&self) -> bool {
        self.origin_clean.get()
    }

    pub(crate) fn set_origin_clean(&self, origin_clean: bool) {
        self.origin_clean.set(origin_clean);
    }

    pub(crate) fn context_is_lost(&self) -> bool {
        self.context_lost.get()
    }

    pub(crate) fn set_context_lost(&self, context_lost: bool) {
        self.context_lost.set(context_lost);
    }

    /// The current drawing state, which nothing may change while the borrow lasts.
    pub(crate) fn drawing_state(&self) -> CellRef<'_, DrawingState> {
        CellRef::map(self.states.borrow(), |states| {
            states.last().expect("a context has a current drawing state")
        })
    }

    /// The current drawing state, to change it. Nothing may run script while the borrow lasts.
    pub(crate) fn drawing_state_mut<'a>(&'a self, vm: &'a Vm) -> GcRefMut<'a, DrawingState> {
        GcRefMut::map(self.states.borrow_mut(vm), |states| {
            states.last_mut().expect("a context has a current drawing state")
        })
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-save
    pub(crate) fn push_drawing_state(&self, vm: &Vm) {
        let mut states = self.states.borrow_mut(vm);
        let current = states.last().expect("a context has a current drawing state").clone();
        states.push(current);
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-restore
    pub(crate) fn pop_drawing_state(&self, vm: &Vm) -> bool {
        let mut states = self.states.borrow_mut(vm);
        if states.len() == 1 {
            return false;
        }
        states.pop();
        true
    }

    /// The current default path, which nothing may change while the borrow lasts.
    pub(crate) fn path(&self) -> CellRef<'_, Path> {
        self.path.borrow()
    }

    pub(crate) fn path_mut(&self) -> RefMut<'_, Path> {
        self.path.borrow_mut()
    }

    /// Empties the list of subpaths of the current default path.
    pub(crate) fn clear_path(&self) {
        self.path.borrow_mut().clear();
    }

    /// The matrix in whose coordinates the current default path is.
    pub(crate) fn path_transform(&self) -> AffineTransform {
        self.path_transform.get()
    }

    pub(crate) fn set_path_transform(&self, transform: AffineTransform) {
        self.path_transform.set(transform);
    }

    /// Transforms every point of the current default path.
    pub(crate) fn transform_path(&self, transform: AffineTransform) {
        self.path_mut().transform(transform);
    }

    fn external_memory_size(&self) -> usize {
        // NB: LibGC asks while it sweeps, when nothing borrows these mutably.
        let readback_size = self
            .cached_readback
            .try_borrow()
            .ok()
            .and_then(|readback| readback.as_ref().map(|readback| readback.pixels.size_in_bytes()))
            .unwrap_or(0);
        readback_size.saturating_add(self.backing_storage_memory.size())
    }

    /// The bytes of the pixels of the backing storage.
    fn backing_storage_size(&self) -> usize {
        let size = self.size.get();
        let width = usize::try_from(size.width).unwrap_or(0);
        let height = usize::try_from(size.height).unwrap_or(0);
        width.saturating_mul(height).saturating_mul(4)
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-alpha
    pub(crate) fn clear_color(&self) -> Color {
        if self.context_attributes.alpha {
            Color::TRANSPARENT
        } else {
            Color::from_rgb(0, 0, 0)
        }
    }

    pub(crate) fn has_backing_storage(&self) -> bool {
        !self.backing_storage_is_lost.get() && self.backing_storage.borrow().is_some()
    }

    /// Answers whether the page has yet to be told of the loss.
    pub(super) fn lose_backing_storage(&self) -> bool {
        // NB: A command that the recorder fails to send is one way to find out, so it may be in use.
        let has_backing_storage = self
            .backing_storage
            .try_borrow()
            .map_or(true, |backing_storage| backing_storage.is_some());
        if !has_backing_storage || self.backing_storage_is_lost.replace(true) {
            return false;
        }
        !self.context_lost.get()
    }

    /// Fails while there is no Compositor.
    pub(super) fn restore_backing_storage(&self) -> bool {
        self.backing_storage_is_lost.set(false);
        self.ensure_backing_storage();
        let is_restored = self.size.get().is_empty() || self.has_backing_storage();
        self.backing_storage_is_lost.set(!is_restored);
        is_restored
    }

    fn ensure_remote_canvas_context(&self) -> bool {
        if self.has_backing_storage() {
            return true;
        }
        let Some(transport) = self.canvas.create_transport() else {
            return false;
        };
        // FIXME: implement context attribute .color_type
        // FIXME: implement context attribute .desynchronized
        let mut recorder = Recorder::new(transport);
        if !recorder.create_context(
            self.size.get(),
            self.context_attributes.alpha,
            self.context_attributes.will_read_frequently,
            self.context_attributes.color_space.into(),
        ) {
            return false;
        }
        self.backing_storage.replace(Some(BackingStorage { recorder }));
        self.canvas
            .set_size_in_compositor(&self.backing_storage_memory, self.backing_storage_size());
        true
    }

    /// Tells a new recorder of the drawing states that the context took on without one.
    pub(super) fn record_drawing_states(&self) {
        let states = self.states.borrow();
        self.record_if_ready(|recorder| {
            for (index, state) in states.iter().enumerate() {
                if index > 0 {
                    recorder.save();
                }
                recorder.set_transform(state.transform);
            }
        });
    }

    pub(crate) fn ensure_backing_storage(&self) {
        let size = self.size.get();
        if self.backing_storage_is_lost.get() || self.has_backing_storage() || size.width <= 0 || size.height <= 0 {
            return;
        }
        if !self.ensure_remote_canvas_context() {
            return;
        }
        self.canvas.did_create_backing_storage();
    }

    pub(crate) fn discard_backing_storage(&self) {
        self.cached_readback.replace(None);
        let backing_storage = self.backing_storage.take();
        drop(backing_storage);
        self.canvas.set_size_in_compositor(&self.backing_storage_memory, 0);
    }

    /// Gives up the backing storage of a canvas that a collection found dead.
    pub(crate) fn finalize_backing_storage(&self) {
        self.backing_storage_memory.did_collect();
        self.discard_backing_storage();
    }

    /// Readies the recorder of the canvas to record, which it is unless the context is lost or the canvas has no
    /// backing storage. As the steps of a draw call it before each command they record.
    pub(crate) fn recorder_is_ready(&self) -> bool {
        if self.context_lost.get() {
            return false;
        }
        self.ensure_backing_storage();
        let backing_storage = self.backing_storage.borrow();
        let Some(backing_storage) = backing_storage.as_ref() else {
            return false;
        };
        backing_storage.recorder.prepare_to_record();
        true
    }

    /// Records with the recorder, which the caller has readied.
    pub(crate) fn record<R>(&self, record: impl FnOnce(&mut CanvasRecorder) -> R) -> R {
        let mut backing_storage = self.backing_storage.borrow_mut();
        let backing_storage = backing_storage
            .as_mut()
            .expect("the canvas has backing storage while the recorder is ready");
        record(&mut backing_storage.recorder)
    }

    /// Readies the recorder and records with it, unless the canvas cannot draw.
    pub(crate) fn record_if_ready(&self, record: impl FnOnce(&mut CanvasRecorder)) -> bool {
        if !self.recorder_is_ready() {
            return false;
        }
        self.record(record);
        true
    }

    pub(crate) fn did_draw(&self) {
        self.cached_readback.replace(None);
        // FIXME: Make use of the rectangle that changed to reduce the invalidated area when possible.
        self.canvas.did_draw();
    }

    /// The pixels of the rectangle of the canvas, read back from the Compositor and converted to the color space.
    /// Unpremultiplied pixels come back as RGBA8888, and premultiplied pixels as BGRA8888.
    pub(crate) fn read_pixels(
        &self,
        rect: IntRect,
        alpha_type: AlphaType,
        color_space: ColorSpace,
    ) -> Option<ImageFrameHandle> {
        if !self.has_backing_storage() {
            return None;
        }
        if let Some(readback) = self.cached_readback.borrow().as_ref()
            && readback.rect == rect
            && readback.alpha_type == alpha_type
            && readback.color_space == color_space
        {
            return Some(readback.pixels.clone());
        }
        let pixels = {
            let backing_storage = self.backing_storage.borrow();
            let recorder = &backing_storage
                .as_ref()
                .expect("the canvas has backing storage")
                .recorder;
            recorder.flush();
            recorder.read_back_pixels(rect, alpha_type, color_space)
        };
        if let Some(pixels) = &pixels {
            self.cached_readback.replace(Some(CachedReadback {
                pixels: pixels.clone(),
                rect,
                alpha_type,
                color_space,
            }));
        }
        pixels
    }

    pub(crate) fn set_size(&self, size: IntSize) {
        if self.size.get() == size {
            return;
        }
        self.size.set(size);
        self.discard_backing_storage();
    }

    pub(crate) fn prepare_for_compositing(&self) {
        if self.backing_storage_is_lost.get() {
            return;
        }
        if let Some(backing_storage) = self.backing_storage.borrow().as_ref() {
            backing_storage.recorder.present();
        }
    }

    pub(crate) fn canvas_id(&self) -> Option<CanvasId> {
        if self.backing_storage_is_lost.get() {
            return None;
        }
        self.backing_storage
            .borrow()
            .as_ref()
            .and_then(|backing_storage| backing_storage.recorder.canvas_id())
    }

    fn full_rect(&self) -> FloatRect {
        let size = self.size.get();
        #[allow(
            clippy::cast_precision_loss,
            reason = "the rectangle is in floats, as the C++ had it"
        )]
        FloatRect::new(0.0, 0.0, size.width as f32, size.height as f32)
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#reset-the-rendering-context-to-its-default-state
    pub(crate) fn reset_to_default_state(&self) {
        let has_recorder = self.has_backing_storage() && self.recorder_is_ready();

        // 1. Clear canvas's bitmap to transparent black.
        // NB: The clear is recorded after the reset of the recorder, which happens in step 4. The recorded clear is
        //     then not under the transformation matrix and the clipping region of the drawing state that is reset,
        //     so it clears the whole bitmap.
        if has_recorder {
            let rect = self.full_rect();
            let color = self.clear_color();
            self.record(|recorder| {
                recorder.reset();
                recorder.clear_rect(rect, color);
            });
        }

        // 2. Empty the list of subpaths in the context's current default path.
        self.clear_path();

        // 3. Clear the context's drawing state stack.
        // 4. Reset everything that drawing state consists of to their initial values.
        self.states.replace(vec![DrawingState::default()]);
        self.path_transform.set(AffineTransform::identity());

        if has_recorder {
            self.did_draw();
        }
    }

    /// Clears the bitmap of an OffscreenCanvas when transferToImageBitmap() takes it.
    pub(crate) fn replace_bitmap_with_cleared_bitmap(&self) {
        self.cached_readback.replace(None);
        // NB: The new bitmap is origin-clean, but the fill and stroke styles only taint the context when they are set.
        //     A pattern that is not origin-clean and is still a style of the context, or of a state on the stack,
        //     could then draw onto a clean bitmap, so the flag stays unset while one is.
        let holds_a_tainted_style = self
            .states
            .borrow()
            .iter()
            .any(|state| state.fill_style.is_not_origin_clean() || state.stroke_style.is_not_origin_clean());
        self.origin_clean.set(!holds_a_tainted_style);
        if !self.has_backing_storage() {
            return;
        }
        let color = self.clear_color();
        if self.record_if_ready(|recorder| recorder.clear_canvas(color)) {
            self.did_draw();
        }
    }

    /// Sets the transformation matrix of the recorder to the current one.
    pub(crate) fn flush_transform(&self) {
        let transform = self.drawing_state().transform;
        self.record_if_ready(|recorder| recorder.set_transform(transform));
    }

    /// What the font of the current drawing state is resolved with, for the CSS values that are resolved against the
    /// canvas.
    pub(crate) fn font_metrics(&self) -> CanvasFontMetrics {
        font_metrics_of(self.drawing_state().font.as_ref())
    }

    /// https://drafts.csswg.org/css-color-4/#parse-a-css-color-value
    /// NB: The color is resolved in sRGB and in the color space of the context.
    pub(crate) fn parse_a_css_color_value(&self, value: &Utf16String) -> Option<CanvasColor> {
        // To parse a CSS <color> value, given a string input, and an optional context element element:

        // 1. Parse input as a <color>. If the result is failure, return failure; otherwise, let color be the result.
        let input_is_cacheable = value.length_in_code_units() <= MAX_COLOR_CACHE_INPUT_LENGTH;
        let mut cached = None;
        if input_is_cacheable {
            let mut color_cache = self.color_cache.borrow_mut();
            if let Some(index) = color_cache.iter().rposition(|entry| entry.input == *value) {
                let entry = &color_cache[index];
                cached = Some((entry.parsed_value.clone(), entry.resolved_color));
                // OPTIMIZATION: Alternating between two colors only swaps the last two entries.
                match &mut color_cache[index..] {
                    [_] => {}
                    [a, b] => std::mem::swap(a, b),
                    entries => entries.rotate_left(1),
                }
            }
        }

        let (color, resolved_color) = match cached {
            Some(cached) => cached,
            None => {
                let resolved_color = match value.as_units() {
                    ak::Utf16StringUnits::Ascii(units) => libweb_rust::parse_simple_color_ascii(units),
                    ak::Utf16StringUnits::Latin1(units) => libweb_rust::parse_simple_color_utf16(
                        &units.iter().map(|&unit| u16::from(unit)).collect::<Vec<_>>(),
                    ),
                    ak::Utf16StringUnits::Utf16(units) => libweb_rust::parse_simple_color_utf16(units),
                }
                .map(|srgb| {
                    let color_space = self.context_attributes.color_space as u8;
                    let [red, green, blue, alpha] =
                        libweb_rust::srgb_color_in_predefined_color_space(srgb, color_space);
                    let [srgb_red, srgb_green, srgb_blue, srgb_alpha] = srgb;
                    CanvasColor {
                        srgb: Color::from_rgba(srgb_red, srgb_green, srgb_blue, srgb_alpha),
                        in_color_space: Color::from_rgba(red, green, blue, alpha),
                    }
                });
                let color = if resolved_color.is_none() {
                    // INTEROP: The specification does not say what a color that needs a style resolves against without a
                    //          context element. It is invalid in other engines.
                    parse_color(value)
                        .filter(|color| self.canvas.is_element() || color_is_computationally_independent(color))
                } else {
                    None
                };
                if input_is_cacheable {
                    let mut color_cache = self.color_cache.borrow_mut();
                    if color_cache.len() == MAX_COLOR_CACHE_SIZE {
                        color_cache.remove(0);
                    }
                    color_cache.push(ColorCacheEntry {
                        input: value.clone(),
                        parsed_value: color.clone(),
                        resolved_color,
                    });
                }
                (color, resolved_color)
            }
        };

        if resolved_color.is_some() {
            return resolved_color;
        }
        let color = color?;

        // 2. Let used color be the result of resolving color to a used color. If the value of other properties on the
        //    element a <color> is on is required to do the resolution (such as resolving a currentcolor or system
        //    color), use element if it was passed, or the initial values of the properties if not.
        // AD-HOC: The spec tells us to use the element's properties as context but doesn't tell us how to resolve other
        //         context dependent values (e.g. viewport relative lengths). This also differs from how font-relative
        //         lengths are absolutized (i.e. using the canvas' font rather than the element's) in other canvas values
        //         (e.g. letterSpacing) so we instead use a computation context based on the drawing state. See
        //         https://github.com/whatwg/html/issues/12505.
        let used_color = self
            .canvas
            .resolve_color(&color, self.font_metrics(), self.context_attributes.color_space);

        // 3. Return used color.
        Some(used_color)
    }

    /// Sets the font of the current drawing state, unless the value is not a CSS font.
    ///
    /// Returns whether the value is a font.
    pub(crate) fn assign_font(&self, vm: &Vm, font: &Utf16String) -> bool {
        let font_selection = FontSelection::of(&self.drawing_state());

        // OPTIMIZATION: Text renderers often assign the font before every glyph, and alternate between a few fonts.
        let input_is_cacheable = font.length_in_code_units() <= MAX_FONT_CACHE_INPUT_LENGTH;
        let mut cached = None;
        if input_is_cacheable {
            let mut font_cache = self.font_cache.borrow_mut();
            if let Some(index) = font_cache.iter().rposition(|entry| entry.input == *font) {
                let entry = font_cache.remove(index);
                cached = Some((entry.parsed_value.clone(), entry.resolved_font.clone()));
                font_cache.push(entry);
            }
        }

        let (parsed_value, resolved_font) = match cached {
            Some(cached) => cached,
            None => {
                let parsed_value = self.canvas.parse_font(font);
                if input_is_cacheable {
                    let mut font_cache = self.font_cache.borrow_mut();
                    if font_cache.len() == MAX_FONT_CACHE_SIZE {
                        font_cache.remove(0);
                    }
                    font_cache.push(FontCacheEntry {
                        input: font.clone(),
                        parsed_value: parsed_value.clone(),
                        resolved_font: None,
                    });
                }
                (parsed_value, None)
            }
        };
        let Some(parsed_value) = parsed_value else {
            return false;
        };

        // NB: A font is only as good as the font environment that chose it, and the text drawing styles it was
        //     resolved with.
        if let Some((resolved_font_selection, resolved_font)) = resolved_font {
            self.canvas.update_style_for_font();
            if resolved_font.environment_generation != self.canvas.font_environment_generation() {
                // NB: Every font of the old environment is stale now, and would only keep its font data alive.
                for entry in self.font_cache.borrow_mut().iter_mut() {
                    entry.resolved_font = None;
                }
            } else if resolved_font_selection == font_selection {
                self.drawing_state_mut(vm).font = Some(resolved_font);
                return true;
            }
        }

        let Some(resolved_font) = self.canvas.resolve_font(&parsed_value, font_selection) else {
            return false;
        };
        if resolved_font.is_context_independent
            && let Some(entry) = self.font_cache.borrow_mut().last_mut()
            && entry.input == *font
        {
            entry.resolved_font = Some((font_selection, resolved_font.clone()));
        }
        self.drawing_state_mut(vm).font = Some(resolved_font);
        true
    }

    /// The language of text, as steps 4 to 6 of the text preparation algorithm determine it,
    /// https://html.spec.whatwg.org/multipage/canvas.html#text-preparation-algorithm
    pub(crate) fn text_language(&self) -> ShapingLanguage {
        // 4. Let language be the target's language.
        let state = self.drawing_state();
        // 5. If language is "inherit":
        if state.language == "inherit" {
            // 1. Let sourceObject be target's font style source object.
            // 2. If sourceObject is a canvas element, then set language to the sourceObject's language.
            // 3. Otherwise:
            //    1. Assert: sourceObject is an OffscreenCanvas object.
            //    2. Set language to the sourceObject's inherited language.
            return self.canvas.language();
        }
        // 6. If language is the empty string, then set language to explicitly unknown.
        ShapingLanguage::from_tag(&state.language.to_utf16())
    }

    /// Whether the direction of text is 'rtl', as step 7 of the text preparation algorithm determines it,
    /// https://html.spec.whatwg.org/multipage/canvas.html#text-preparation-algorithm
    pub(crate) fn direction_is_rtl(&self) -> bool {
        match self.drawing_state().direction {
            // If the target object's direction attribute has the value "ltr": Let direction be 'ltr'.
            CanvasDirection::Ltr => false,
            // If the target object's direction attribute has the value "rtl": Let direction be 'rtl'.
            CanvasDirection::Rtl => true,
            // If the target object's direction attribute has the value "inherit":
            // 1. Let sourceObject be target's font style source object.
            // 2. If sourceObject is a canvas element, then let direction be sourceObject's directionality.
            // 3. Otherwise:
            //    1. Assert: sourceObject is an OffscreenCanvas object.
            //    2. Let direction be sourceObject's inherited direction.
            CanvasDirection::Inherit => self.canvas.directionality_is_rtl(),
        }
    }

    /// Resolves the font of the current drawing state again, after a change to the text drawing styles that select
    /// its fonts.
    pub(crate) fn font_selection_did_change(&self, vm: &Vm) {
        let font = self.drawing_state().font.as_ref().map(|font| font.serialized.clone());
        if let Some(font) = font {
            self.assign_font(vm, &font);
        }
    }

    /// The word spacing of the current drawing state in CSS pixels.
    pub(crate) fn resolved_word_spacing(&self) -> f32 {
        let word_spacing = self.drawing_state().word_spacing.clone();
        match word_spacing {
            Some(word_spacing) => self.canvas.resolve_length(&word_spacing.length, self.font_metrics()),
            None => 0.0,
        }
    }

    /// The font of the current drawing state, which is resolved the first time the context needs one, and again when
    /// the fonts that the canvas can use change.
    pub(crate) fn current_font(&self, vm: &Vm) -> ResolvedFont {
        // When font style value is empty load default font
        if self.drawing_state().font.is_none() {
            self.assign_font(vm, &Utf16String::from_ascii(b"10px sans-serif"));
        }

        // NB: Drawing states, including saved states, retain their cascades across font loads and font-display
        //     transitions. Refresh them lazily so cached invisible fallback glyphs and metrics cannot outlive the font
        //     environment that selected them.
        let font = self
            .drawing_state()
            .font
            .clone()
            .expect("a context has a font once it is set");
        if font.environment_generation != self.canvas.font_environment_generation() {
            self.assign_font(vm, &font.serialized);
            return self
                .drawing_state()
                .font
                .clone()
                .expect("a context has a font once it is set");
        }
        font
    }

    /// The letter spacing of the current drawing state in CSS pixels.
    pub(crate) fn resolved_letter_spacing(&self) -> f32 {
        let letter_spacing = self.drawing_state().letter_spacing.clone();
        match letter_spacing {
            Some(letter_spacing) => self.canvas.resolve_length(&letter_spacing.length, self.font_metrics()),
            None => 0.0,
        }
    }

    /// Resolves referenced filters and retains their image frames in the draw's command batch.
    pub(crate) fn record_draw(&self, state: &DrawingState, draw: impl FnOnce(&mut CanvasRecorder, &Compositing<'_>)) {
        let Some(operations) = &state.filter_operations else {
            self.record(|recorder| draw(recorder, &Self::compositing(state)));
            return;
        };

        // https://html.spec.whatwg.org/multipage/canvas.html#filters
        // If the value of the current filter is a string parseable as a <filter-value-list> with a reference to an
        // SVG filter in the same document, and this SVG filter changes, then the changed filter is used for the next
        // draw operation.
        let resolved = self.canvas.resolve_filter(operations, self.size());
        let mut compositing = Self::compositing(state);
        compositing.filter = resolved.as_ref().and_then(|filter| filter.bytes.as_deref());
        compositing.filter_in_bitmap_space = true;
        if resolved.as_ref().is_some_and(|filter| !filter.origin_clean) {
            self.set_origin_clean(false);
        }
        self.record(|recorder| {
            if let Some(filter) = &resolved {
                for frame in &filter.image_frames {
                    recorder.add_image_frame(frame);
                }
            }
            draw(recorder, &compositing);
        });
    }

    /// How a draw composites under the current drawing state.
    pub(crate) fn compositing(state: &DrawingState) -> Compositing<'_> {
        Compositing {
            filter: state.filter.as_deref(),
            // https://html.spec.whatwg.org/multipage/canvas.html#filters
            // Filter coordinates are not affected by the current transformation matrix.
            filter_in_bitmap_space: state.filter.is_some() && !state.transform.is_identity(),
            global_alpha: state.global_alpha,
            compositing_and_blending_operator: state.current_compositing_and_blending_operator,
            shadow: Self::shadow_of(state),
        }
    }

    /// The shadow of a draw, unless the draw casts none, https://html.spec.whatwg.org/multipage/canvas.html#shadows
    fn shadow_of(state: &DrawingState) -> Option<Canvas2DShadow> {
        // NB: A draw with the copy operator replaces the whole bitmap with its source, which would replace its shadow.
        if state.current_compositing_and_blending_operator == CompositingAndBlendingOperator::Copy {
            return None;
        }

        // Shadows are only drawn if the opacity component of the alpha component of the shadow color is nonzero and
        // either the shadowBlur is nonzero, or the shadowOffsetX is nonzero, or the shadowOffsetY is nonzero.
        if state.shadow_color.alpha() == 0 {
            return None;
        }
        if state.shadow_blur == 0.0 && state.shadow_offset_x == 0.0 && state.shadow_offset_y == 0.0 {
            return None;
        }
        Some(Canvas2DShadow {
            color: state.shadow_color.in_color_space,
            offset_x: state.shadow_offset_x,
            offset_y: state.shadow_offset_y,
            blur: state.shadow_blur,
        })
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#drawing-model
    /// 7. Composite B within the clipping region over the current output bitmap using the current compositing and
    ///    blending operator.
    /// NB: A transparent source paint changes nothing under source-over unless a referenced filter supplies pixels.
    fn transparent_source_paint_can_be_ignored(state: &DrawingState) -> bool {
        state.current_compositing_and_blending_operator == CompositingAndBlendingOperator::SourceOver
            && state.filter_operations.is_none()
    }

    pub(crate) fn fill_internal(&self, path: &Path, winding_rule: WindingRule) {
        if !self.recorder_is_ready() {
            return;
        }
        {
            let state = self.drawing_state();
            if !state.fill_style.is_visible() && Self::transparent_source_paint_can_be_ignored(&state) {
                return;
            }
        }

        {
            let state = self.drawing_state();
            self.record_draw(&state, |recorder, compositing| {
                let paint = paint_of(
                    recorder,
                    &state.fill_style,
                    self.context_attributes.color_space,
                    state.image_smoothing_enabled,
                );
                recorder.fill_path(path, &paint, winding_rule, compositing);
            });
        }
        self.did_draw();
    }

    pub(crate) fn stroke_internal(&self, path: &Path) {
        if !self.recorder_is_ready() {
            return;
        }
        {
            let state = self.drawing_state();
            if !state.stroke_style.is_visible() && Self::transparent_source_paint_can_be_ignored(&state) {
                return;
            }
        }

        let dash_array = self.drawing_state().dash_array();

        {
            let state = self.drawing_state();
            let stroke = Stroke {
                thickness: state.line_width,
                cap_style: state.cap_style(),
                join_style: state.join_style(),
                miter_limit: state.miter_limit,
                dash_array: &dash_array,
                dash_offset: state.line_dash_offset,
            };
            self.record_draw(&state, |recorder, compositing| {
                let paint = paint_of(
                    recorder,
                    &state.stroke_style,
                    self.context_attributes.color_space,
                    state.image_smoothing_enabled,
                );
                recorder.stroke_path(path, &paint, &stroke, compositing);
            });
        }
        self.did_draw();
    }

    /// Strokes the path the way the focus ring of an element looks. Nothing in the drawing state other than the clipping
    /// region and the transform applies to the ring.
    pub(crate) fn stroke_focus_ring(&self, path: &Path) {
        if !self.recorder_is_ready() {
            return;
        }
        let Some(color) = self.parse_a_css_color_value(&Utf16String::from_ascii(b"AccentColor")) else {
            return;
        };
        let stroke = Stroke {
            thickness: 2.0,
            cap_style: CapStyle::Round,
            join_style: JoinStyle::Round,
            miter_limit: 4.0,
            dash_array: &[],
            dash_offset: 0.0,
        };
        self.record(|recorder| {
            recorder.stroke_path(
                path,
                &Paint::Color(color.in_color_space),
                &stroke,
                &Compositing::default(),
            );
        });
        self.did_draw();
    }

    pub(crate) fn clip_internal(&self, path: &Path, winding_rule: WindingRule) {
        if !self.recorder_is_ready() {
            return;
        }
        self.record(|recorder| recorder.clip_path(path, winding_rule));
    }
}

/// The transform translated by (x, y) in its own coordinates, as Gfx::AffineTransform::translate().
pub(crate) fn translated(transform: AffineTransform, x: f32, y: f32) -> AffineTransform {
    let [a, b, c, d, e, f] = transform.values;
    if a == 1.0 && b == 0.0 && c == 0.0 && d == 1.0 {
        return AffineTransform::new(a, b, c, d, e + x, f + y);
    }
    AffineTransform::new(a, b, c, d, e + (x * a + y * c), f + (x * b + y * d))
}

/// The transform scaled by (x, y) in its own coordinates, as Gfx::AffineTransform::scale().
pub(crate) fn scaled(transform: AffineTransform, x: f32, y: f32) -> AffineTransform {
    let [a, b, c, d, e, f] = transform.values;
    AffineTransform::new(a * x, b * x, c * y, d * y, e, f)
}

/// The transform multiplied by another, which applies first, as Gfx::AffineTransform::multiply().
pub(crate) fn multiply_transforms(transform: AffineTransform, other: AffineTransform) -> AffineTransform {
    if other.is_identity() {
        return transform;
    }
    let [a, b, c, d, e, f] = transform.values;
    let [oa, ob, oc, od, oe, of] = other.values;
    AffineTransform::new(
        oa * a + ob * c,
        oa * b + ob * d,
        oc * a + od * c,
        oc * b + od * d,
        oe * a + of * c + e,
        oe * b + of * d + f,
    )
}

/// The rotation of the coordinate system and the opposite rotation that keeps the path in place.
pub(crate) fn rotation_and_inverse(radians: f32) -> (AffineTransform, AffineTransform) {
    if radians == 0.0 {
        return (AffineTransform::identity(), AffineTransform::identity());
    }
    let (sin, cos) = libgfx_rust::trigonometry::sincos(radians);
    (
        AffineTransform::new(cos, sin, -sin, cos, 0.0, 0.0),
        AffineTransform::new(cos, -sin, sin, cos, 0.0, 0.0),
    )
}
