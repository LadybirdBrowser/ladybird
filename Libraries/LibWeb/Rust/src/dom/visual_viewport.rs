/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The visual viewport of a document, https://drafts.csswg.org/cssom-view/#visual-viewport, whose offset and scale the
//! document's core holds, and the resize steps, which fire an event when it or the layout viewport changes size.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;
use libgfx_rust::{AffineTransform, FloatPoint, FloatRect};
use libsnapshot_rust::Snapshot;

use super::bindings::OnMainThreadByContract;
use super::cssom_view::{
    PendingScrollEventType, append_pending_scroll_event_at, forced_read, page_scales, viewport_rect,
};
use super::dispatch;
use super::document::{
    is_fully_active, update_layout_for_viewport_scroll_offset_of, update_layout_that_sizes_viewport_of,
};
use super::event_target::{EventTargetCell, EventTargetMember, EventTargetRef};
use super::node::NodeCell;
use super::node_ref::NodeRef;
use super::trace::WrappableMember;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels, FfiCssPixelPoint};
use crate::dom::document::request_frame_for_pending_repaint;
use crate::html::navigable::LocalNavigableRef;
use crate::html::navigable_container::node_navigable;
use crate::painting::ffi::{render_state_has_visual_context_tree, update_visual_viewport_transform};
use crate::painting::host::FfiVisualContextTreeInputs;
use crate::painting::paint_changes::visual_context_request_full_rebuild;
use crate::painting::visual_context::dirty::VisualContextUpdateScope;
use crate::stage::MayRunScript;
use crate::stage::{MainThread, OnMainThread};

const MIN_ALLOWED_SCALE: f64 = 1.0;
const MAX_ALLOWED_SCALE: f64 = 5.0;

/// What the core of a document keeps of its visual viewport.
#[derive(Trace)]
#[repr(C)]
pub struct VisualViewportState {
    /// The VisualViewport object, or none where script did not ask for it yet, which no event is fired at then.
    object: WrappableMember,
    /// The event target of `object`.
    event_target: EventTargetMember,
    /// Where the visual viewport is in the layout viewport.
    #[gc(untraced)]
    offset: Cell<FfiCssPixelPoint>,
    scale: Cell<f64>,
    /// The scale, width and height of the visual viewport as the resize steps ran last.
    last_scale: Cell<f64>,
    last_width: Cell<f64>,
    last_height: Cell<f64>,
    /// The size of the layout viewport as the resize steps ran last.
    last_viewport_width: Cell<i32>,
    last_viewport_height: Cell<i32>,
    last_zoom_from_containers: Cell<f64>,
    /// Whether the last sizes above were recorded yet.
    has_last_sizes: Cell<bool>,
    /// Whether this thread changed the scale since the compositor last heard of it.
    scale_is_new_to_compositor: Cell<bool>,
}

// NB: The file has the last sizes, see DocumentHead::viewport_sizes_that_page_knows.
impl libsnapshot_rust::field::AtRest for VisualViewportState {
    fn is_at_rest(&self) -> bool {
        let offset = self.offset.get();
        self.object.get().is_none()
            && !self.event_target.is_some()
            && [offset.x, offset.y] == [CssPixels::from_raw(0); 2]
            && self.scale.get() == 1.0
    }
}

impl VisualViewportState {
    pub(super) fn new() -> Self {
        Self {
            object: WrappableMember::null(),
            event_target: EventTargetMember::null(),
            offset: Cell::new(FfiCssPixelPoint {
                x: CssPixels::from_raw(0),
                y: CssPixels::from_raw(0),
            }),
            scale: Cell::new(1.0),
            last_scale: Cell::new(0.0),
            last_width: Cell::new(0.0),
            last_height: Cell::new(0.0),
            last_viewport_width: Cell::new(0),
            last_viewport_height: Cell::new(0),
            last_zoom_from_containers: Cell::new(1.0),
            has_last_sizes: Cell::new(false),
            scale_is_new_to_compositor: Cell::new(false),
        }
    }
}

/// What C++ reads of the visual viewport of a document.
#[repr(C)]
pub struct VisualViewportMetrics {
    pub page_left: f64,
    pub page_top: f64,
    pub width: f64,
    pub height: f64,
}

/// What the visual context tree of `document` is built from, where its page has the scale and the force dark setting
/// given.
pub(crate) fn visual_context_tree_inputs(
    document: NodeRef,
    device_pixels_per_css_pixel: f64,
    force_dark: bool,
) -> FfiVisualContextTreeInputs {
    let visual_viewport = document.document_core().visual_viewport();
    let offset = CssPixelPoint::from(visual_viewport.offset.get());
    FfiVisualContextTreeInputs {
        device_pixels_per_css_pixel,
        visual_viewport_offset_x: offset.x.to_double(),
        visual_viewport_offset_y: offset.y.to_double(),
        visual_viewport_scale: visual_viewport.scale.get(),
        force_dark,
    }
}

/// The visual viewport of a document that the caller keeps alive.
/// https://drafts.csswg.org/cssom-view/#visualviewport
pub struct DocumentVisualViewport {
    main_thread: MayRunScript<'static>,
    document: NodeRef,
}

/// The sizes that the resize steps compare.
#[derive(PartialEq, Snapshot)]
pub struct ViewportSizes {
    /// The width and height of the layout viewport.
    #[snapshot("viewport")]
    viewport: (i32, i32),
    #[snapshot("visual viewport")]
    visual_viewport: VisualViewportSize,
    #[snapshot("zoom from containers")]
    zoom_from_containers: f64,
}

#[derive(PartialEq, Snapshot)]
struct VisualViewportSize {
    #[snapshot("scale")]
    scale: f64,
    #[snapshot("width")]
    width: f64,
    #[snapshot("height")]
    height: f64,
}

impl DocumentVisualViewport {
    pub fn of(cx: impl OnMainThread, document: &NodeCell) -> Self {
        Self {
            main_thread: MayRunScript::of(cx),
            document: crate::dom::bindings::node(cx, document),
        }
    }

    fn state(&self) -> &VisualViewportState {
        self.document.document_core().visual_viewport()
    }

    /// The VisualViewport object, if script asked for it.
    pub fn object(&self) -> Option<NonNull<c_void>> {
        self.state().object.get()
    }

    /// Has the document keep `object`, its VisualViewport, whose events are fired at `event_target`.
    pub fn set_object(&self, object: NonNull<c_void>, event_target: &EventTargetCell) {
        let event_target = EventTargetRef::from_cell(event_target, &self.main_thread);
        self.state().object.set(object);
        self.state().event_target.set(Some(event_target));
    }

    fn event_target(&self) -> Option<EventTargetRef> {
        // SAFETY: The document, which the caller keeps alive, keeps the target alive.
        unsafe { EventTargetRef::from_member(&self.state().event_target) }
    }

    /// The viewport of the navigable of the document, where it is scrolled to and its size.
    pub fn viewport_rect(&mut self) -> CssPixelRect {
        viewport_rect(self.document)
    }

    pub fn offset(&self) -> CssPixelPoint {
        self.state().offset.get().into()
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-offsetleft
    pub fn offset_left(&mut self) -> f64 {
        // 1. If the visual viewport’s associated document is not fully active, return 0.
        if !is_fully_active(self.document) {
            return 0.0;
        }

        // 2. Otherwise, return the offset of the left edge of the visual viewport from the left edge of the layout
        //    viewport.
        self.offset().x.to_double()
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-offsettop
    pub fn offset_top(&mut self) -> f64 {
        // 1. If the visual viewport’s associated document is not fully active, return 0.
        if !is_fully_active(self.document) {
            return 0.0;
        }

        // 2. Otherwise, return the offset of the top edge of the visual viewport from the top edge of the layout
        //    viewport.
        self.offset().y.to_double()
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-pageleft
    pub fn page_left(&mut self) -> f64 {
        // 1. If the visual viewport’s associated document is not fully active, return 0.
        if !is_fully_active(self.document) {
            return 0.0;
        }

        // 2. Otherwise, return the offset of the left edge of the visual viewport from the
        //    left edge of the initial containing block of the layout viewport’s document.
        update_layout_for_viewport_scroll_offset_of(&mut self.main_thread, self.document);
        self.viewport_rect().x.to_double() + self.offset().x.to_double()
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-pagetop
    pub fn page_top(&mut self) -> f64 {
        // 1. If the visual viewport’s associated document is not fully active, return 0.
        if !is_fully_active(self.document) {
            return 0.0;
        }

        // 2. Otherwise, return the offset of the top edge of the visual viewport from the
        //    top edge of the initial containing block of the layout viewport’s document.
        update_layout_for_viewport_scroll_offset_of(&mut self.main_thread, self.document);
        self.viewport_rect().y.to_double() + self.offset().y.to_double()
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-width
    pub fn width(&mut self) -> f64 {
        // 1. If the visual viewport’s associated document is not fully active, return 0.
        if !is_fully_active(self.document) {
            return 0.0;
        }

        // 2. Otherwise, return the width of the visual viewport
        //    FIXME: excluding the width of any rendered vertical classic scrollbar that is fixed to the visual viewport.
        update_layout_that_sizes_viewport_of(&mut self.main_thread, self.document);
        self.viewport_rect().width.to_double() / self.scale()
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-height
    pub fn height(&mut self) -> f64 {
        // 1. If the visual viewport’s associated document is not fully active, return 0.
        if !is_fully_active(self.document) {
            return 0.0;
        }

        // 2. Otherwise, return the height of the visual viewport
        //    FIXME: excluding the height of any rendered vertical classic scrollbar that is fixed to the visual viewport.
        update_layout_that_sizes_viewport_of(&mut self.main_thread, self.document);
        self.viewport_rect().height.to_double() / self.scale()
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-scale
    pub fn scale(&self) -> f64 {
        self.state().scale.get()
    }

    pub fn scroll_by(&mut self, delta: CssPixelPoint) {
        if delta.x == CssPixels::default() && delta.y == CssPixels::default() {
            return;
        }
        let offset = self.offset();
        self.state()
            .offset
            .set(CssPixelPoint::new(offset.x + delta.x, offset.y + delta.y).into());
        self.did_scroll();
        self.did_change_offset_or_scale();
    }

    // The compositor zooms and pans the visual viewport too, and hears of every change made to it here.
    fn did_change_offset_or_scale(&mut self) {
        if let Some(host) = self.document.document_core().style_engine_host() {
            use crate::painting::paint_changes::{self, PaintChange};
            paint_changes::queue(host, PaintChange::VisualViewportChanged);
            let read = host.begun_read_of_script_call(forced_read());
            if self.document.cpp_flags().is_rendered() && render_state_has_visual_context_tree(host, read) {
                let device_pixels_per_css_pixel = page_scales(self.document).device_pixels_per_css_pixel;
                let inputs = visual_context_tree_inputs(self.document, device_pixels_per_css_pixel, false);
                update_visual_viewport_transform(host, read, inputs);
            } else {
                visual_context_request_full_rebuild(host, VisualContextUpdateScope::FreshTree);
            }
        }
        request_frame_for_pending_repaint(self.document);
    }

    fn append_pending_scroll_event(&mut self, event_type: PendingScrollEventType) {
        if let Some(event_target) = self.event_target() {
            append_pending_scroll_event_at(&mut self.main_thread, self.document, event_target, event_type);
        }
    }

    // https://drafts.csswg.org/cssom-view-1/#scrolling-events
    fn did_scroll(&mut self) {
        // Whenever a visual viewport gets scrolled (whether in response to user interaction or by an API), the user
        // agent must run these steps:

        // 1. Let vv be the VisualViewport object that was scrolled.
        // 2. Let doc be vv's associated document.
        // 3. If (vv, "scroll") is already in doc's pending scroll events, abort these steps.
        // 4. Append (vv, "scroll") to doc's pending scroll events.
        self.append_pending_scroll_event(PendingScrollEventType::Scroll);
    }

    fn transform(&self) -> AffineTransform {
        let offset = self.offset();
        let scale = self.scale();
        AffineTransform::identity()
            .translated(
                (-offset.x.to_double() * scale) as f32,
                (-offset.y.to_double() * scale) as f32,
            )
            .scaled(scale as f32, scale as f32)
    }

    pub fn zoom(&mut self, position: CssPixelPoint, scale_delta: f64) {
        let scale = self.scale();
        let new_scale = (scale * (1.0 + scale_delta)).clamp(MIN_ALLOWED_SCALE, MAX_ALLOWED_SCALE);
        let applied_delta = new_scale / scale;

        // For pinch zoom we want focal_point to stay put on screen:
        // scale_new * (focal_point - offset_new) = scale_old * (focal_point - offset_old)
        let old_offset = self.offset();
        let new_offset_along = |offset: CssPixels, position: CssPixels, viewport_length: CssPixels| {
            let new_offset = offset.to_double() * scale * applied_delta + position.to_double() * (applied_delta - 1.0);
            let max_offset = (viewport_length.to_double() * (new_scale - 1.0)).max(0.0);
            CssPixels::nearest_value_for(new_offset.clamp(0.0, max_offset) / new_scale)
        };
        let viewport_rect = self.viewport_rect();
        let new_offset = CssPixelPoint::new(
            new_offset_along(old_offset.x, position.x, viewport_rect.width),
            new_offset_along(old_offset.y, position.y, viewport_rect.height),
        );

        let state = self.state();
        state.scale.set(new_scale);
        state.scale_is_new_to_compositor.set(true);
        state.offset.set(new_offset.into());
        if new_offset != old_offset {
            self.did_scroll();
        }
        self.did_change_offset_or_scale();
    }

    pub fn set_scale_zoomed_by_compositor(&mut self, scale: f64) {
        if scale == self.scale() {
            return;
        }
        self.state().scale.set(scale);
        self.did_change_offset_or_scale();
    }

    /// The scale, if this thread changed it since the compositor last heard of it.
    pub fn take_scale_for_compositor(&self) -> Option<f64> {
        self.state()
            .scale_is_new_to_compositor
            .replace(false)
            .then(|| self.scale())
    }

    pub fn reset(&mut self) {
        let state = self.state();
        state.scale.set(1.0);
        state.scale_is_new_to_compositor.set(true);
        let old_offset = state.offset.replace(FfiCssPixelPoint::default());
        if old_offset != FfiCssPixelPoint::default() {
            self.did_scroll();
            // Resetting performs an instant scroll, so its scrollend event is queued immediately.
            self.append_pending_scroll_event(PendingScrollEventType::ScrollEnd);
        }
        self.did_change_offset_or_scale();
    }

    fn sizes(&mut self) -> ViewportSizes {
        // NB: The resize steps run ahead of the layout of their rendering update, which this must not bring forward.
        let viewport = self.viewport_rect();
        let scale = self.scale();
        ViewportSizes {
            viewport: (viewport.width.to_int(), viewport.height.to_int()),
            visual_viewport: VisualViewportSize {
                scale,
                width: viewport.width.to_double() / scale,
                height: viewport.height.to_double() / scale,
            },
            zoom_from_containers: node_navigable(self.document).map_or(1.0, LocalNavigableRef::zoom_from_containers),
        }
    }

    /// The sizes as the resize steps ran last, if any were recorded.
    pub(super) fn last_sizes(&self) -> Option<ViewportSizes> {
        let state = self.state();
        state.has_last_sizes.get().then(|| ViewportSizes {
            viewport: (state.last_viewport_width.get(), state.last_viewport_height.get()),
            visual_viewport: VisualViewportSize {
                scale: state.last_scale.get(),
                width: state.last_width.get(),
                height: state.last_height.get(),
            },
            zoom_from_containers: state.last_zoom_from_containers.get(),
        })
    }

    pub(super) fn set_last_sizes(&self, sizes: &ViewportSizes) {
        let state = self.state();
        state.last_viewport_width.set(sizes.viewport.0);
        state.last_viewport_height.set(sizes.viewport.1);
        state.last_scale.set(sizes.visual_viewport.scale);
        state.last_width.set(sizes.visual_viewport.width);
        state.last_height.set(sizes.visual_viewport.height);
        state.last_zoom_from_containers.set(sizes.zoom_from_containers);
        state.has_last_sizes.set(true);
    }

    // https://drafts.csswg.org/cssom-view/#document-run-the-resize-steps
    fn run_the_resize_steps(&mut self) {
        // 1. If doc’s viewport has had its width or height changed
        //    (e.g. as a result of the user resizing the browser window, or changing the page zoom scale factor,
        //    or an iframe element’s dimensions are changed) since the last time these steps were run,
        //    fire an event named resize at the Window object associated with doc.
        // 2. If the VisualViewport associated with doc has had its scale, width, or height properties changed
        //    since the last time these steps were run, fire an event named resize at the VisualViewport.
        let sizes = self.sizes();
        let last_sizes = self.last_sizes();
        self.set_last_sizes(&sizes);
        let Some(last_sizes) = last_sizes else {
            return;
        };
        // INTEROP: A change of the zoom of an iframe resizes its document in other engines, even where the size in CSS
        //          pixels stays.
        if (last_sizes.viewport != sizes.viewport || last_sizes.zoom_from_containers != sizes.zoom_from_containers)
            && let Some(window) = self.document.window()
        {
            dispatch::fire_an_event_at(&mut self.main_thread, window, dispatch::RESIZE, 0);
        }
        if last_sizes.visual_viewport != sizes.visual_viewport
            && let Some(event_target) = self.event_target()
        {
            dispatch::fire_an_event_at(&mut self.main_thread, event_target, dispatch::RESIZE, 0);
        }
    }
}

/// The visual viewport of `document`, for an export.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
unsafe fn visual_viewport_of(document: &NodeCell) -> DocumentVisualViewport {
    // SAFETY: Guaranteed by the caller.
    DocumentVisualViewport::of(unsafe { OnMainThreadByContract::new() }, document)
}

/// Maps `position` from the visual viewport of `document` to its layout viewport.
pub(crate) fn map_to_layout_viewport(
    cx: impl OnMainThread,
    document: &NodeCell,
    position: CssPixelPoint,
) -> CssPixelPoint {
    let inverse = DocumentVisualViewport::of(cx, document)
        .transform()
        .inverse()
        .unwrap_or_default();
    let mapped = inverse.map_point(FloatPoint {
        x: position.x.to_float(),
        y: position.y.to_float(),
    });
    CssPixelPoint::new(
        CssPixels::nearest_value_for_f32(mapped.x),
        CssPixels::nearest_value_for_f32(mapped.y),
    )
}

/// Maps `rect` from the layout viewport of `document` to its visual viewport.
pub(crate) fn map_from_layout_viewport(cx: impl OnMainThread, document: &NodeCell, rect: CssPixelRect) -> CssPixelRect {
    let mapped = DocumentVisualViewport::of(cx, document)
        .transform()
        .map_rect(FloatRect {
            x: rect.x.to_float(),
            y: rect.y.to_float(),
            width: rect.width.to_float(),
            height: rect.height.to_float(),
        });
    CssPixelRect::new(
        CssPixels::nearest_value_for_f32(mapped.x),
        CssPixels::nearest_value_for_f32(mapped.y),
        CssPixels::nearest_value_for_f32(mapped.width),
        CssPixels::nearest_value_for_f32(mapped.height),
    )
}

/// Where the visual viewport of `document` is on its page, and its size.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_visual_viewport_metrics(document: &NodeCell) -> VisualViewportMetrics {
    // SAFETY: Guaranteed by the caller.
    let mut visual_viewport = unsafe { visual_viewport_of(document) };
    let viewport = visual_viewport.viewport_rect();
    let offset = visual_viewport.offset();
    let scale = visual_viewport.scale();
    VisualViewportMetrics {
        page_left: viewport.x.to_double() + offset.x.to_double(),
        page_top: viewport.y.to_double() + offset.y.to_double(),
        width: viewport.width.to_double() / scale,
        height: viewport.height.to_double() / scale,
    }
}

/// Whether a viewport of `document` changed size since its resize steps ran last.
pub(crate) fn has_resize_steps_to_run(_: &mut MainThread<'_>, document: NodeRef) -> bool {
    // SAFETY: The document is live, and the token shows that this is the main thread.
    let mut visual_viewport = unsafe { visual_viewport_of(document.cell()) };
    Some(visual_viewport.sizes()) != visual_viewport.last_sizes()
}

/// Runs the resize steps of `document`. Can run script.
pub(crate) fn run_the_resize_steps(_: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The document is live, and the token shows that this is the main thread.
    unsafe { visual_viewport_of(document.cell()) }.run_the_resize_steps();
}

/// Records the sizes of the viewports of `document` as those its resize steps saw last, unless they ran already.
pub(crate) fn record_initial_viewport_sizes(_: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The document is live, and the token shows that this is the main thread.
    let mut visual_viewport = unsafe { visual_viewport_of(document.cell()) };
    if visual_viewport.last_sizes().is_none() {
        let sizes = visual_viewport.sizes();
        visual_viewport.set_last_sizes(&sizes);
    }
}
