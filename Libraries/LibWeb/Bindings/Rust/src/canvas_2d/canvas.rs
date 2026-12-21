/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a 2D context asks of the rest of LibWeb, which is C++: its canvas, the CSS values that are resolved against the
//! canvas, and the image sources that are implemented in C++. Libraries/LibWeb/HTML/Canvas/Canvas2DContextBase.cpp
//! defines these functions.

use core::ffi::c_void;
use core::ptr::NonNull;
use std::sync::Arc;

use ak::Utf16String;
use libcompositing_rust::css_pixels::CssPixels;
use libcompositing_rust::display_list::canvas_2d_recorder::ColorSpace;
use libcompositing_rust::filter_bytes::filter_functions_graph;
use libgfx_rust::IntSize;
use libgfx_rust::filter::Filter;
use libgfx_rust::font::FrozenFontList;
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{Gc, Realm, Vm};
use libweb_rust::canvas_values::{
    self, CanvasColorStyle, CanvasElementFontContext, CanvasEnvironment, CanvasFilterEntry, CanvasFontEnvironment,
    CanvasFontMetrics, CanvasFontSelection, CanvasParsedFont, CanvasStyleValue, FfiColorResolutionStyle,
    FfiElementFacts, FfiLengthResolutionContext,
};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;

use super::drawing_state::{CanvasColor, DrawingState};
use super::host::{CompositorTransport, TransportAbi, VideoFrameHold};
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Ref, cell_into_abi};
use crate::bindings::world::on_main_thread;
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::compositor_connection::CompositorConnection;
use crate::html::canvas_text_drawing_styles::{
    CanvasFontKerning, CanvasFontStretch, CanvasFontVariantCaps, CanvasTextRendering,
};
use crate::html::offscreen_canvas::OffscreenCanvas;
use crate::html::predefined_color_space::PredefinedColorSpace;
use crate::web_gl::web_gl_rendering_context_base::HTMLCanvasElementOrOffscreenCanvas;

unsafe extern "C" {
    fn web_canvas_2d_canvas_did_change_content(canvas_host: *mut c_void);
    fn web_canvas_2d_canvas_did_create_backing_storage(canvas_host: *mut c_void);
    fn web_canvas_2d_create_transport(settings_object: *mut c_void, out_transport: *mut TransportAbi) -> bool;
    fn web_canvas_2d_canvas_relevant_settings_object(canvas_host: *mut c_void) -> *mut c_void;
    fn web_webgl_canvas_bitmap_size(canvas_host: *mut c_void, out_width: &mut i32, out_height: &mut i32);
    fn web_canvas_2d_canvas_font_environment_generation(
        canvas_host: *mut c_void,
        offscreen_settings_object: *mut c_void,
    ) -> u64;
    fn web_canvas_2d_canvas_update_style_for_font(canvas: *mut c_void);
    fn web_canvas_2d_canvas_with_font_environment(
        canvas: *mut c_void,
        offscreen_settings_object: *mut c_void,
        steps: CanvasFontSteps,
        steps_context: *mut c_void,
    );
    fn web_canvas_2d_canvas_environment(
        canvas_host: *mut c_void,
        with_color_style: bool,
        out_viewport_width: *mut f64,
        out_viewport_height: *mut f64,
        out_color_style: *mut FfiColorResolutionStyle,
    );
    fn web_canvas_2d_default_font_metrics(out_metrics: *mut [f32; 3]);
    fn web_canvas_2d_canvas_resolve_filter_reference(
        canvas_host: *mut c_void,
        url: usize,
        sink: *mut c_void,
        origin_clean: *mut bool,
        primitives_used: *mut usize,
    ) -> bool;
    fn web_canvas_2d_image_frame_from_pixels(
        first_row: *const u8,
        pitch: usize,
        width: i32,
        height: i32,
        color_space: ColorSpace,
    ) -> *mut c_void;

    fn web_canvas_2d_image_source_facts(
        source: *mut c_void,
        source_kind: CanvasImageSourceKind,
        facts_wanted: ImageSourceFactsWanted,
        out_facts: *mut ImageSourceFacts,
    );
    fn web_canvas_2d_image_source_canvas_id(
        source: *mut c_void,
        source_kind: CanvasImageSourceKind,
        out_canvas_id: *mut u64,
        out_source_is_2d: *mut bool,
    ) -> bool;
    fn web_canvas_2d_image_source_frame(
        source: *mut c_void,
        source_kind: CanvasImageSourceKind,
        raster_width: i32,
        raster_height: i32,
        out_rasterized: *mut bool,
    ) -> *mut c_void;
    fn web_canvas_2d_capture_video_frame(source: *mut c_void, out_frame: *mut CapturedVideoFrameAbi) -> bool;
    fn web_canvas_2d_video_transport(source: *mut c_void, out_transport: *mut TransportAbi) -> bool;
}

/// The metrics of the font of a context, which font-relative lengths resolve against, or those of the font that a
/// context starts with if it has none yet.
pub(crate) fn font_metrics_of(font: Option<&ResolvedFont>) -> CanvasFontMetrics {
    match font {
        Some(font) => {
            let facts = font.cascade.live_first_available_font().facts();
            CanvasFontMetrics {
                font_size: font.font_size,
                x_height: facts.x_height,
                cap_height: facts.cap_height,
                zero_advance: facts.zero_advance,
            }
        }
        None => {
            // https://html.spec.whatwg.org/multipage/canvas.html#text-styles
            // When the object implementing the CanvasTextDrawingStyles interface is created, the font of the context
            // must be set to 10px sans-serif.
            // NB: We lazily initialize the font, so if it hasn't been set yet we use the metrics of the default font.
            let mut metrics = [0.0; 3];
            // SAFETY: LibWeb writes the metrics.
            unsafe { web_canvas_2d_default_font_metrics(&raw mut metrics) };
            let [x_height, cap_height, zero_advance] = metrics;
            CanvasFontMetrics {
                font_size: 10.0,
                x_height,
                cap_height,
                zero_advance,
            }
        }
    }
}

/// The steps that LibWeb runs with what the font of a context resolves against: the environment, and for a canvas
/// element, the length resolution context and the facts of the element.
type CanvasFontSteps = unsafe extern "C" fn(
    steps_context: *mut c_void,
    environment: &CanvasFontEnvironment,
    length: Option<&FfiLengthResolutionContext>,
    element_facts: Option<&FfiElementFacts>,
);

/// What resolving the font of a context hands to and receives from its [`CanvasFontSteps`].
struct FontResolution<'a> {
    font: &'a CanvasParsedFont,
    font_selection: CanvasFontSelection,
    resolved: Option<ResolvedFont>,
}

unsafe extern "C" fn resolve_font_with_environment(
    steps_context: *mut c_void,
    environment: &CanvasFontEnvironment,
    length: Option<&FfiLengthResolutionContext>,
    element_facts: Option<&FfiElementFacts>,
) {
    // SAFETY: The context is the FontResolution that resolve_font() lends to these steps.
    let resolution = unsafe { &mut *steps_context.cast::<FontResolution>() };
    // SAFETY: LibWeb hands over the length resolution context and the facts of the canvas element for the steps. The
    //         flag of the context, if any, is that of the computation context which LibWeb keeps on its stack for the
    //         steps and leaves alone while they run, and the callbacks of the facts read that context and the element,
    //         and fill the bases of its containers into the context they are handed.
    let element = length
        .zip(element_facts)
        .map(|(length, element_facts)| unsafe { CanvasElementFontContext::new(length, element_facts) });
    // SAFETY: LibWeb runs the steps on the main thread, which owns the font face snapshot and the font cascade memo of
    //         the environment, and keeps them live while the steps run.
    let font = unsafe { canvas_values::resolve_font(resolution.font, environment, element, resolution.font_selection) };
    resolution.resolved = font.map(|font| ResolvedFont {
        cascade: font.cascade,
        environment_generation: environment.environment_generation,
        font_size: font.font_size,
        serialized: font.serialized,
        is_context_independent: resolution.font.is_context_independent(),
    });
}

/// The text drawing styles of a context that select the fonts of its text beside its font.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FontSelection {
    font_kerning: CanvasFontKerning,
    font_stretch: CanvasFontStretch,
    font_variant_caps: CanvasFontVariantCaps,
    text_rendering: CanvasTextRendering,
}

impl FontSelection {
    pub(crate) fn of(state: &DrawingState) -> Self {
        Self {
            font_kerning: state.font_kerning,
            font_stretch: state.font_stretch,
            font_variant_caps: state.font_variant_caps,
            text_rendering: state.text_rendering,
        }
    }
}

/// The font of a context: the cascade of fonts that its text is drawn with, the font environment that chose them, and
/// what the font attribute returns.
#[derive(Clone)]
pub(crate) struct ResolvedFont {
    pub(crate) cascade: Arc<FrozenFontList>,
    pub(crate) environment_generation: u64,
    /// The computed size of the font in pixels, unrounded, which lengths relative to it scale.
    pub(crate) font_size: f64,
    pub(crate) serialized: Utf16String,
    /// Whether the value of the font attribute resolves to this font whatever the style of the canvas is.
    pub(crate) is_context_independent: bool,
}

pub(crate) struct ResolvedCanvasFilter {
    pub(crate) bytes: Option<Vec<u8>>,
    pub(crate) image_frames: Vec<ImageFrameHandle>,
    pub(crate) origin_clean: bool,
}

/// The sources of images that are implemented in C++, in the order of the C++ enum of the same name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
#[allow(clippy::enum_variant_names, reason = "the variants have the interfaces’ names")]
pub(crate) enum CanvasImageSourceKind {
    HTMLImageElement,
    SVGImageElement,
    HTMLVideoElement,
    HTMLCanvasElement,
}

/// What the checks and the sizing of an image source read of it, which `ImageSourceFacts` of
/// Canvas2DContextBase.cpp mirrors.
#[repr(C)]
#[derive(Default)]
struct ImageSourceFacts {
    /// The natural dimensions and aspect ratio of the image of an image element, as raw CSSPixels.
    has_natural_width: bool,
    natural_width: i32,
    has_natural_height: bool,
    natural_height: i32,
    has_natural_aspect_ratio: bool,
    natural_aspect_ratio_numerator: i32,
    natural_aspect_ratio_denominator: i32,
    /// Whether an image element has image data.
    has_image_data: bool,
    /// Whether the image data of an image element, or the media data of a video, is CORS-cross-origin.
    is_cors_cross_origin: bool,
    /// Whether the bitmap of a canvas element is origin-clean.
    origin_clean: bool,
    /// The state of the current request of an img element, as the C++ enum ImageRequest::State has it.
    current_request_state: u8,
    /// The readyState of a video, as the C++ enum HTMLMediaElement::ReadyState has it.
    ready_state: u8,
    /// The width and the height of a video, or of a canvas element.
    width: i32,
    height: i32,
    /// Whether a canvas element has an ImageBitmapRenderingContext with a valid output bitmap, which has the size of
    /// the bitmap of the canvas.
    has_valid_bitmap_renderer_output: bool,
    bitmap_width: i32,
    bitmap_height: i32,
}

/// The values of the C++ enum ImageRequest::State that the checks read.
const IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE: u8 = 2;
const IMAGE_REQUEST_STATE_BROKEN: u8 = 3;

/// The values of the C++ enum HTMLMediaElement::ReadyState that the checks read.
const READY_STATE_HAVE_NOTHING: u8 = 0;
const READY_STATE_HAVE_METADATA: u8 = 1;

impl ImageSourceFacts {
    fn natural_width(&self) -> Option<i32> {
        self.has_natural_width.then_some(self.natural_width)
    }

    fn natural_height(&self) -> Option<i32> {
        self.has_natural_height.then_some(self.natural_height)
    }

    /// Whether an image element is usable: it has image data, and no natural dimension of zero. An image without a
    /// natural width or height, such as an SVG image without an absolute width and height, is usable, as drawing it
    /// uses its concrete object size instead.
    fn image_is_usable(&self) -> bool {
        self.has_image_data
            && self.natural_width().is_none_or(|width| width > 0)
            && self.natural_height().is_none_or(|height| height > 0)
    }
}

/// https://html.spec.whatwg.org/multipage/canvas.html#check-the-usability-of-the-image-argument
pub(crate) enum Usability {
    Good,
    Bad,
    /// The check threw an "InvalidStateError" DOMException with the message.
    InvalidState(Utf16String),
}

/// `CapturedVideoFrame` of Canvas2DContextBase.cpp.
#[repr(C)]
struct CapturedVideoFrameAbi {
    hold: *mut c_void,
    sink_handle: u64,
    generation: u64,
}

/// A frame of a video, which the hold keeps until the Compositor has drawn it.
pub(crate) struct CapturedVideoFrame {
    pub(crate) hold: VideoFrameHold,
    pub(crate) sink_handle: u64,
    pub(crate) generation: u64,
}

/// The canvas of a context: an HTMLCanvasElement, which is C++, or an OffscreenCanvas.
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

// SAFETY (of every call below): The context that holds the canvas keeps its cell alive, and the host is the same
// object. Strings are lent for the call, and the style values are live.
impl Canvas {
    /// The cell of the canvas, which the context keeps alive.
    pub(crate) fn cell(self) -> NonNull<c_void> {
        match self {
            Self::Element { cell, .. } => cell,
            Self::Offscreen(canvas) => NonNull::new(cell_into_abi(canvas)).expect("a cell is not null"),
        }
    }

    /// The canvas element as a Web::HTML::CanvasHost, or null for an OffscreenCanvas.
    fn host_or_null(self) -> *mut c_void {
        match self {
            Self::Element { host, .. } => host.as_ptr(),
            Self::Offscreen(_) => core::ptr::null_mut(),
        }
    }

    pub(crate) fn did_change_content(self) {
        match self {
            Self::Element { host, .. } => unsafe { web_canvas_2d_canvas_did_change_content(host.as_ptr()) },
            Self::Offscreen(canvas) => OffscreenCanvas::did_change_canvas_content(canvas),
        }
    }

    pub(crate) fn did_create_backing_storage(self) {
        if let Self::Element { host, .. } = self {
            unsafe { web_canvas_2d_canvas_did_create_backing_storage(host.as_ptr()) };
        }
    }

    /// The canvas, as the target of the events that are fired at it.
    pub(crate) fn event_target(self) -> CppEventTarget {
        match self {
            // SAFETY: A canvas element is an event target, whose cell starts where it does.
            Self::Element { cell, .. } => unsafe { CppEventTarget::from_raw(cell.as_ptr()) },
            Self::Offscreen(canvas) => canvas.event_target(),
        }
    }

    /// The relevant settings object of the canvas, which only finds what every world of its realm shares: its page,
    /// its global object and its fonts.
    pub(crate) fn settings_object(self) -> CppEnvironmentSettingsObject {
        match self {
            // SAFETY: LibWeb returns the live relevant settings object of the canvas.
            Self::Element { host, .. } => unsafe {
                CppEnvironmentSettingsObject::from_raw(web_canvas_2d_canvas_relevant_settings_object(host.as_ptr()))
            },
            Self::Offscreen(canvas) => canvas.environment_settings_object(),
        }
    }

    /// A transport to a new context in the Compositor, if the page of the canvas has a Compositor.
    pub(crate) fn create_transport(self) -> Option<CompositorTransport> {
        create_transport_for_settings_object(&self.settings_object())
    }

    /// The connection to the Compositor of the page of the canvas, if the page has a Compositor.
    pub(crate) fn compositor_connection(self) -> Option<CompositorConnection> {
        let transport = transport_for_settings_object(&self.settings_object())?;
        let connection = NonNull::new(transport.connection).expect("LibWeb passes the connection");
        // SAFETY: The caller takes over the reference to the connection, which outlives the value.
        Some(unsafe { CompositorConnection::lent(connection) })
    }

    pub(crate) fn bitmap_size(self) -> IntSize {
        match self {
            Self::Element { host, .. } => {
                let mut size = IntSize::default();
                unsafe { web_webgl_canvas_bitmap_size(host.as_ptr(), &mut size.width, &mut size.height) };
                size
            }
            Self::Offscreen(canvas) => canvas.bitmap_size(),
        }
    }

    /// The canvas, as the canvas attribute of a context returns it.
    pub(crate) fn wrapper(self, realm: Gc<Realm>) -> HTMLCanvasElementOrOffscreenCanvas {
        match self {
            Self::Element { .. } => HTMLCanvasElementOrOffscreenCanvas::HTMLCanvasElement(self.element_wrapper(realm)),
            Self::Offscreen(canvas) => HTMLCanvasElementOrOffscreenCanvas::OffscreenCanvas(canvas),
        }
    }

    /// The canvas element, which the canvas attribute of a CanvasRenderingContext2D returns.
    pub(crate) fn element_wrapper(self, realm: Gc<Realm>) -> CppInterface {
        let Self::Element { cell, .. } = self else {
            unreachable!("the canvas of a CanvasRenderingContext2D is a canvas element");
        };
        // SAFETY: The realm is live.
        let vm = unsafe { vm_of_cell(realm.as_ptr().cast()) };
        // SAFETY: The canvas is a live HTMLCanvasElement.
        let wrapper = unsafe { wrap_wrappable_in_realm(vm, realm, cell) };
        // SAFETY: The wrapper is a live wrapper of an HTMLCanvasElement.
        unsafe { CppInterface::from_wrapper(wrapper) }
    }

    /// The OffscreenCanvas, which the canvas attribute of an OffscreenCanvasRenderingContext2D returns.
    pub(crate) fn offscreen_canvas(self) -> Ref<OffscreenCanvas> {
        let Self::Offscreen(canvas) = self else {
            unreachable!("the canvas of an OffscreenCanvasRenderingContext2D is an OffscreenCanvas");
        };
        canvas
    }

    /// The relevant realm of the canvas.
    pub(crate) fn relevant_realm(self) -> Option<Gc<Realm>> {
        match self {
            Self::Element { .. } => Some(self.settings_object().realm()),
            Self::Offscreen(canvas) => Some(canvas.realm()),
        }
    }

    /// The settings object whose global object's fonts an OffscreenCanvas uses, or null for a canvas element.
    fn offscreen_settings_object_or_null(self) -> Option<CppEnvironmentSettingsObject> {
        match self {
            Self::Element { .. } => None,
            Self::Offscreen(canvas) => Some(canvas.environment_settings_object()),
        }
    }

    /// The generation of the fonts that the canvas can use, which changes when a font loads.
    pub(crate) fn font_environment_generation(self) -> u64 {
        let settings_object = self.offscreen_settings_object_or_null();
        unsafe {
            web_canvas_2d_canvas_font_environment_generation(
                self.host_or_null(),
                settings_object
                    .as_ref()
                    .map_or(core::ptr::null_mut(), |settings| settings.as_ptr()),
            )
        }
    }

    /// Updates the style of a canvas element when its document has media rules to evaluate, which can change the
    /// fonts that the canvas can use. The font environment generation is current after it.
    pub(crate) fn update_style_for_font(self) {
        if let Self::Element { cell, .. } = self {
            // SAFETY: The cell is the live canvas element.
            unsafe { web_canvas_2d_canvas_update_style_for_font(cell.as_ptr()) }
        }
    }

    /// Whether the directionality of a canvas element, or the inherited direction of an OffscreenCanvas, is 'rtl'.
    pub(crate) fn directionality_is_rtl(self) -> bool {
        match self {
            Self::Element { cell, .. } => {
                // SAFETY: The cell is the live canvas element.
                let element = unsafe { cell.cast::<NodeCell>().as_ref() };
                dom_bindings::element_directionality_is_rtl(on_main_thread(Vm::of_this_thread()), element)
            }
            // FIXME: Return the inherited direction of an OffscreenCanvas, which OffscreenCanvas does not keep yet. It
            //        is 'ltr' unless transferControlToOffscreen() or a transfer set it.
            Self::Offscreen(_) => false,
        }
    }

    /// A value of the font attribute, parsed as a CSS font for the canvas, unless the value is not one.
    pub(crate) fn parse_font(self, font: &Utf16String) -> Option<CanvasParsedFont> {
        canvas_values::parse_font(font, matches!(self, Self::Element { .. }))
    }

    /// The font that a parsed value of the font attribute describes, resolved against the canvas, unless a
    /// calculation in it does not resolve.
    pub(crate) fn resolve_font(self, font: &CanvasParsedFont, font_selection: FontSelection) -> Option<ResolvedFont> {
        let mut resolution = FontResolution {
            font,
            font_selection: CanvasFontSelection {
                font_kerning: font_selection.font_kerning as u8,
                font_stretch: font_selection.font_stretch as u8,
                font_variant_caps: font_selection.font_variant_caps as u8,
                text_rendering: font_selection.text_rendering as u8,
            },
            resolved: None,
        };
        let settings_object = self.offscreen_settings_object_or_null();
        unsafe {
            web_canvas_2d_canvas_with_font_environment(
                match self {
                    Self::Element { cell, .. } => cell.as_ptr(),
                    Self::Offscreen(_) => core::ptr::null_mut(),
                },
                settings_object
                    .as_ref()
                    .map_or(core::ptr::null_mut(), |settings| settings.as_ptr()),
                resolve_font_with_environment,
                (&raw mut resolution).cast(),
            );
        }
        resolution.resolved
    }

    /// The viewport of the canvas, and the computed style that colors resolve against where `with_color_style` asks
    /// for it, as LibWeb finds them for a canvas element.
    fn environment_of_element(host: NonNull<c_void>, with_color_style: bool) -> (f64, f64, FfiColorResolutionStyle) {
        let (mut viewport_width, mut viewport_height) = (0.0, 0.0);
        let mut color_style = FfiColorResolutionStyle {
            inherited_ui_values: core::ptr::null(),
            inherited_text_values: core::ptr::null(),
        };
        // SAFETY: The host is a live canvas element, and LibWeb writes the viewport, and the style if asked to.
        unsafe {
            web_canvas_2d_canvas_environment(
                host.as_ptr(),
                with_color_style,
                &raw mut viewport_width,
                &raw mut viewport_height,
                &raw mut color_style,
            );
        }
        (viewport_width, viewport_height, color_style)
    }

    /// Runs the steps with what the CSS values of a context resolve against on the canvas: the viewport of a canvas
    /// element, and the computed style that its colors resolve against, which an OffscreenCanvas has neither of. The
    /// style is found up front where `with_color_style` says colors are about to be resolved, and when it is asked for
    /// otherwise.
    fn with_environment<R>(
        self,
        with_color_style: bool,
        font: CanvasFontMetrics,
        steps: impl FnOnce(&CanvasEnvironment) -> R,
    ) -> R {
        let Self::Element { host, .. } = self else {
            let no_style = || CanvasColorStyle::NONE;
            return steps(&CanvasEnvironment {
                viewport_width: 0.0,
                viewport_height: 0.0,
                font,
                color_style: &no_style,
            });
        };
        let (viewport_width, viewport_height, style_up_front) = Self::environment_of_element(host, with_color_style);
        let color_style = || {
            let style = if with_color_style {
                style_up_front
            } else {
                Self::environment_of_element(host, true).2
            };
            // SAFETY: The group payloads of a computed style stay live and unchanged until the next style update, and
            //         the style is only borrowed for the steps, which resolve the CSS values of a canvas context and
            //         so run neither script nor a style update.
            unsafe { CanvasColorStyle::from_ffi(style) }
        };
        steps(&CanvasEnvironment {
            viewport_width,
            viewport_height,
            font,
            color_style: &color_style,
        })
    }

    /// The used color of a parsed CSS color, resolved against the canvas, in sRGB and in the color space.
    pub(crate) fn resolve_color(
        self,
        color: &CanvasStyleValue,
        font: CanvasFontMetrics,
        color_space: PredefinedColorSpace,
    ) -> CanvasColor {
        let (srgb, in_color_space) = self.with_environment(true, font, |environment| {
            canvas_values::resolve_color(color, environment, color_space as u8)
        });
        CanvasColor { srgb, in_color_space }
    }

    /// A parsed CSS length in CSS pixels, resolved against the canvas.
    pub(crate) fn resolve_length(self, length: &CanvasStyleValue, font: CanvasFontMetrics) -> f32 {
        self.with_environment(false, font, |environment| {
            canvas_values::resolve_length(length, environment)
        })
    }

    /// The entries of a <filter-value-list>, with CSS function lengths and colors resolved against the canvas.
    pub(crate) fn parse_filter(self, filter: &Utf16String, font: CanvasFontMetrics) -> Option<Vec<CanvasFilterEntry>> {
        self.with_environment(false, font, |environment| {
            canvas_values::parse_filter(filter, environment)
        })
    }

    pub(crate) fn resolve_filter(
        self,
        operations: &[CanvasFilterEntry],
        size: IntSize,
    ) -> Option<ResolvedCanvasFilter> {
        let mut filters = Vec::with_capacity(operations.len());
        let mut image_frames = Vec::new();
        let mut origin_clean = true;
        let mut primitives_used = 0usize;
        for operation in operations {
            match operation {
                CanvasFilterEntry::Function(function) => filters.push(Filter::from(*function)),
                CanvasFilterEntry::Reference(url) => {
                    // NB: An OffscreenCanvas has no document that a reference to a filter could name.
                    let Self::Element { host, .. } = self else {
                        return None;
                    };
                    let (filter, frames) = libweb_rust::build_canvas_filter(size, |sink| {
                        // SAFETY: The host is live, the URL is lent for the call, and the publisher lends its sink for
                        //         this call.
                        unsafe {
                            web_canvas_2d_canvas_resolve_filter_reference(
                                host.as_ptr(),
                                url.raw_identity(),
                                sink,
                                &raw mut origin_clean,
                                &raw mut primitives_used,
                            )
                        }
                    })?;
                    filters.extend(filter);
                    image_frames.extend(frames);
                }
            }
        }
        Some(ResolvedCanvasFilter {
            // A reference can nest deeper than the one level a CSS function takes, so the composed graph can go past the
            // depth the Compositor accepts. Such a graph draws with no filtering, like a list that's too long.
            bytes: filter_functions_graph(filters).and_then(|filter| filter.serialize_within_maximum_depth()),
            image_frames,
            origin_clean,
        })
    }
}

/// The transport to a new context in the Compositor of the page of the settings object, if the page has a Compositor,
/// as LibWeb hands it over.
fn transport_for_settings_object(settings_object: &CppEnvironmentSettingsObject) -> Option<TransportAbi> {
    let mut transport = TransportAbi::default();
    // SAFETY: The settings object is live, and LibWeb hands over the transport where it answers true.
    unsafe { web_canvas_2d_create_transport(settings_object.as_ptr(), &raw mut transport) }.then_some(transport)
}

/// A transport to a new context in the Compositor of the page of the settings object, if the page has a Compositor.
pub(crate) fn create_transport_for_settings_object(
    settings_object: &CppEnvironmentSettingsObject,
) -> Option<CompositorTransport> {
    // SAFETY: LibWeb handed over the transport.
    transport_for_settings_object(settings_object).map(|transport| unsafe { CompositorTransport::adopt(transport) })
}

/// A frame of a copy of `height` rows of `width` RGBA8888 pixels that are unpremultiplied, `pitch` bytes apart and in
/// the color space, or None if there is no memory for it.
///
/// # Safety
///
/// The rows must be readable, and no script may change them during the call.
pub(crate) unsafe fn image_frame_from_pixels(
    first_row: NonNull<u8>,
    pitch: usize,
    width: i32,
    height: i32,
    color_space: ColorSpace,
) -> Option<ImageFrameHandle> {
    // SAFETY: The caller passes readable rows.
    let frame = unsafe { web_canvas_2d_image_frame_from_pixels(first_row.as_ptr(), pitch, width, height, color_space) };
    // SAFETY: LibWeb hands over a frame that it allocated with new, or null.
    (!frame.is_null()).then(|| unsafe { ImageFrameHandle::adopt(frame) })
}

/// Which facts of an image source LibWeb finds.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImageSourceFactsWanted {
    All,
    /// Only those that tell whether the image is origin-clean.
    OriginCleanliness,
}

// SAFETY (of every call below): The wrapper is live and of the interface that the kind names.
impl CanvasImageSourceKind {
    /// What the checks and the sizing of the image read of it.
    fn facts(self, source: CppInterface) -> ImageSourceFacts {
        self.facts_wanted(source, ImageSourceFactsWanted::All)
    }

    fn facts_wanted(self, source: CppInterface, wanted: ImageSourceFactsWanted) -> ImageSourceFacts {
        let mut facts = ImageSourceFacts::default();
        unsafe {
            web_canvas_2d_image_source_facts(source.cell_ptr().as_ptr(), self, wanted, &raw mut facts);
        }
        facts
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#check-the-usability-of-the-image-argument
    pub(crate) fn check_usability(self, source: CppInterface) -> Usability {
        let facts = self.facts(source);
        // 1. Switch on image:
        match self {
            // HTMLOrSVGImageElement
            Self::HTMLImageElement => {
                // If image's current request's state is broken, then throw an "InvalidStateError" DOMException.
                if facts.current_request_state == IMAGE_REQUEST_STATE_BROKEN {
                    return Usability::InvalidState(Utf16String::from_ascii(b"Image element state is broken"));
                }

                // If image is not fully decodable, then return bad.
                // If image has a natural width or natural height (or both) equal to zero, then return bad.
                // NB: An image whose current request is not completely available is not fully decodable, even while
                //     the request still holds image data.
                if facts.current_request_state != IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE || !facts.image_is_usable() {
                    return Usability::Bad;
                }
            }
            Self::SVGImageElement => {
                // FIXME: If image's current request's state is broken, then throw an "InvalidStateError" DOMException.

                // If image is not fully decodable, then return bad.
                // If image has a natural width or natural height (or both) equal to zero, then return bad.
                if !facts.image_is_usable() {
                    return Usability::Bad;
                }
            }
            // HTMLVideoElement
            Self::HTMLVideoElement => {
                // If image's readyState attribute is either HAVE_NOTHING or HAVE_METADATA, then return bad.
                if matches!(facts.ready_state, READY_STATE_HAVE_NOTHING | READY_STATE_HAVE_METADATA) {
                    return Usability::Bad;
                }
            }
            // HTMLCanvasElement
            Self::HTMLCanvasElement => {
                // If image has either a horizontal dimension or a vertical dimension equal to zero, then throw an
                // "InvalidStateError" DOMException.
                // NB: A valid output bitmap of an ImageBitmapRenderingContext has the dimensions of its bitmap data.
                let has_zero_dimension = if facts.has_valid_bitmap_renderer_output {
                    facts.bitmap_width <= 0 || facts.bitmap_height <= 0
                } else {
                    facts.width == 0 || facts.height == 0
                };
                if has_zero_dimension {
                    return Usability::InvalidState(Utf16String::from_ascii(b"Canvas width or height is zero"));
                }
            }
        }

        // 2. Return good.
        Usability::Good
    }

    /// The width and the height of the image, as the operations that do not take its size use them. An image without a
    /// natural size is sized against the default object size, the size of the canvas it is drawn into.
    pub(crate) fn size(self, source: CppInterface, default_object_size: IntSize) -> (i32, i32) {
        let facts = self.facts(source);
        match self {
            // https://html.spec.whatwg.org/multipage/canvas.html#drawing-images
            // If the image has no natural dimensions, then the concrete object size must be used instead, as
            // determined using the CSS "Concrete Object Size Resolution" algorithm, with the specified size having
            // neither a definite width nor height, nor any additional constraints, the object's natural properties
            // being those of the image argument, and the default object size being the size of the output bitmap.
            Self::HTMLImageElement | Self::SVGImageElement => libweb_rust::concrete_object_size_without_specified_size(
                facts.natural_width(),
                facts.natural_height(),
                facts.has_natural_aspect_ratio.then_some((
                    facts.natural_aspect_ratio_numerator,
                    facts.natural_aspect_ratio_denominator,
                )),
                (default_object_size.width, default_object_size.height),
            ),
            // NB: A valid output bitmap of an ImageBitmapRenderingContext has the dimensions of its bitmap data.
            Self::HTMLCanvasElement if facts.has_valid_bitmap_renderer_output => {
                (facts.bitmap_width, facts.bitmap_height)
            }
            Self::HTMLCanvasElement | Self::HTMLVideoElement => (facts.width, facts.height),
        }
    }

    /// The natural width and height of the media data of an image element, if it has both.
    pub(crate) fn natural_size(self, source: CppInterface) -> Option<(i32, i32)> {
        debug_assert!(matches!(self, Self::HTMLImageElement | Self::SVGImageElement));
        let facts = self.facts(source);
        // NB: The natural dimensions are raw CSSPixels, of which the pixels are the whole part.
        let whole_pixels = |raw: i32| CssPixels::from_raw(raw).to_int();
        Some((
            whole_pixels(facts.natural_width()?),
            whole_pixels(facts.natural_height()?),
        ))
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#the-image-argument-is-not-origin-clean
    pub(crate) fn is_not_origin_clean(self, source: CppInterface) -> bool {
        // NB: The natural size of an image can take a style update of its SVG document to find, which this needs not.
        let facts = self.facts_wanted(source, ImageSourceFactsWanted::OriginCleanliness);
        // An object image is not origin-clean if, switching on image's type:
        match self {
            // HTMLOrSVGImageElement: image's current request's image data is CORS-cross-origin.
            // NB: WebGL asks before it knows that the image has image data.
            // HTMLVideoElement: image's media data is CORS-cross-origin.
            Self::HTMLImageElement | Self::SVGImageElement | Self::HTMLVideoElement => facts.is_cors_cross_origin,
            // HTMLCanvasElement: image's bitmap's origin-clean flag is false.
            Self::HTMLCanvasElement => !facts.origin_clean,
        }
    }

    /// The id of the canvas that a canvas or an OffscreenCanvas draws into, readied to be drawn, and whether a 2D
    /// context draws into it, if it is drawn by its id.
    pub(crate) fn canvas_id(self, source: CppInterface) -> Option<(u64, bool)> {
        let (mut canvas_id, mut source_is_2d) = (0, false);
        let has_id = unsafe {
            web_canvas_2d_image_source_canvas_id(
                source.cell_ptr().as_ptr(),
                self,
                &raw mut canvas_id,
                &raw mut source_is_2d,
            )
        };
        has_id.then_some((canvas_id, source_is_2d))
    }

    /// The frame of an image or a canvas, if it has one. This can read a canvas back, which flushes the commands of
    /// every canvas.
    pub(crate) fn frame(self, source: CppInterface) -> Option<ImageFrameHandle> {
        self.frame_rasterized_at(source, 0, 0).map(|(frame, _)| frame)
    }

    /// The frame of an image or a canvas, as frame() returns it, except that a vector image is rasterized at the
    /// given size if it is not empty. Also returns whether it was.
    pub(crate) fn frame_rasterized_at(
        self,
        source: CppInterface,
        raster_width: i32,
        raster_height: i32,
    ) -> Option<(ImageFrameHandle, bool)> {
        let mut rasterized = false;
        let frame = unsafe {
            web_canvas_2d_image_source_frame(
                source.cell_ptr().as_ptr(),
                self,
                raster_width,
                raster_height,
                &raw mut rasterized,
            )
        };
        // SAFETY: LibWeb hands over a frame that it allocated with new, or null.
        (!frame.is_null()).then(|| (unsafe { ImageFrameHandle::adopt(frame) }, rasterized))
    }
}

/// The frame of the video that its element shows, if it shows one.
pub(crate) fn capture_video_frame(video: CppInterface) -> Option<CapturedVideoFrame> {
    let mut frame = CapturedVideoFrameAbi {
        hold: core::ptr::null_mut(),
        sink_handle: 0,
        generation: 0,
    };
    // SAFETY: The wrapper is a live HTMLVideoElement, and LibWeb hands over a reference to the hold.
    if !unsafe { web_canvas_2d_capture_video_frame(video.cell_ptr().as_ptr(), &raw mut frame) } {
        return None;
    }
    let hold = NonNull::new(frame.hold).expect("LibWeb passes the hold of the frame");
    Some(CapturedVideoFrame {
        // SAFETY: LibWeb handed over a reference to the hold.
        hold: unsafe { VideoFrameHold::adopt(hold) },
        sink_handle: frame.sink_handle,
        generation: frame.generation,
    })
}

/// A transport to a new context in the Compositor of the page of the video, if the page has a Compositor.
pub(crate) fn video_transport(video: CppInterface) -> Option<CompositorTransport> {
    let mut transport = TransportAbi::default();
    // SAFETY: The wrapper is a live HTMLVideoElement, and LibWeb hands over the transport where it answers true.
    unsafe { web_canvas_2d_video_transport(video.cell_ptr().as_ptr(), &raw mut transport) }
        .then(|| unsafe { CompositorTransport::adopt(transport) })
}
