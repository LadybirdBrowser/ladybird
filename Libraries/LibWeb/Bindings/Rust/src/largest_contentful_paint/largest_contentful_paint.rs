/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! LargestContentfulPaint, https://w3c.github.io/largest-contentful-paint/#sec-largest-contentful-paint-interface

use ak::Utf16String;
use libcompositing_rust::css_pixels::{CssPixelRect, CssPixels};
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;
use libweb_rust::paint_timing::{bounding_client_rect_and_content_box, viewport_size};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::css::css_rule::wrap_cpp_cell;
use crate::dom::document::CppDocument;
use crate::paint_timing::paint_timing::{
    DocumentPaintTimingState, ImageRequestInfo, PaintedTextNode, PendingImageRecord, is_exposed_for_paint_timing,
    largest_contentful_paint_is_over,
};
use crate::paint_timing::paint_timing_mixin::{PaintTimingInfo, PaintTimingMixin, default_paint_timestamp};
use crate::performance_timeline::performance_entry::{AnyPerformanceEntry, PerformanceEntry};
use crate::performance_timeline::performance_timeline::PerformanceTimeline;
use crate::resize_observer::resize_observation::element_node_cell;

/// https://w3c.github.io/largest-contentful-paint/#sec-largest-contentful-paint-interface
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct LargestContentfulPaint {
    #[snapshot("entry")]
    entry: PerformanceEntry,
    #[gc(untraced)]
    #[snapshot("paint timing")]
    paint_timing_mixin: PaintTimingMixin,
    /// https://w3c.github.io/largest-contentful-paint/#largestcontentfulpaint-size
    #[snapshot("size")]
    size: u32,
    /// https://w3c.github.io/largest-contentful-paint/#largestcontentfulpaint-loadtime
    #[snapshot("load time")]
    load_time: f64,
    /// https://w3c.github.io/largest-contentful-paint/#largestcontentfulpaint-id
    #[snapshot("id")]
    id: Utf16String,
    /// https://w3c.github.io/largest-contentful-paint/#largestcontentfulpaint-url
    #[snapshot("URL")]
    url: Utf16String,
    /// https://w3c.github.io/largest-contentful-paint/#largestcontentfulpaint-element
    // NB: Held weakly, as the element getter returns null for an element that is not connected.
    #[snapshot("element", with = Option<CppCell>)]
    element: WeakCppCell,
}

impl Wrappable for LargestContentfulPaint {}

inherits!(LargestContentfulPaint, PerformanceEntry, entry);

impl LargestContentfulPaint {
    // https://w3c.github.io/largest-contentful-paint/#create-a-largestcontentfulpaint-entry
    pub(crate) fn create(
        vm: &Vm,
        paint_timing_info: PaintTimingInfo,
        size: u32,
        url: Utf16String,
        id: Utf16String,
        load_time: f64,
        element: &CppCell,
    ) -> Ref<Self> {
        let entry = allocate(vm, |_| Self {
            // The name attribute's getter must return the empty string.
            // The startTime attribute's getter must return the value of this's renderTime.
            // The duration attribute's getter must return 0.
            entry: PerformanceEntry::new(
                Utf16String::default(),
                Utf16String::from_utf8("largest-contentful-paint"),
                default_paint_timestamp(&paint_timing_info),
                0.0,
            ),
            paint_timing_mixin: PaintTimingMixin::new(paint_timing_info),
            size,
            load_time,
            id,
            url,
            element: WeakCppCell::new(vm, element),
        });
        let any_entry = AnyPerformanceEntry::LargestContentfulPaint(entry);
        any_entry.entry().set_object(any_entry);
        entry
    }

    // https://w3c.github.io/largest-contentful-paint/#dom-largestcontentfulpaint-loadtime
    pub(crate) fn load_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The loadTime attribute must return the value of this's loadTime.
        Ok(self.load_time)
    }

    // https://w3c.github.io/largest-contentful-paint/#dom-largestcontentfulpaint-rendertime
    pub(crate) fn render_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The renderTime attribute must return the default paint timestamp given this's paint timing info.
        Ok(default_paint_timestamp(self.paint_timing_mixin.paint_timing_info()))
    }

    // https://w3c.github.io/largest-contentful-paint/#dom-largestcontentfulpaint-size
    pub(crate) fn size(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // The size attribute must return the value of this's size.
        Ok(self.size)
    }

    // https://w3c.github.io/largest-contentful-paint/#dom-largestcontentfulpaint-id
    pub(crate) fn id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The id attribute must return the value of this's id.
        Ok(self.id.clone())
    }

    // https://w3c.github.io/largest-contentful-paint/#dom-largestcontentfulpaint-url
    pub(crate) fn url(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The url attribute must return the value of this's url.
        Ok(self.url.clone())
    }

    // https://w3c.github.io/largest-contentful-paint/#dom-largestcontentfulpaint-element
    pub(crate) fn element(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        // 1. If this's element is not exposed for paint timing given null, return null.
        let Some(element) = self
            .element
            .get()
            .filter(|element| is_exposed_for_paint_timing(element, None))
        else {
            return Ok(None);
        };

        // 2. Return this's element.
        Ok(Some(wrap_cpp_cell(cx, &element)))
    }

    pub(crate) fn paint_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.paint_timing_mixin.paint_time())
    }

    pub(crate) fn presentation_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<f64>> {
        Ok(self.paint_timing_mixin.presentation_time())
    }
}

/// https://w3c.github.io/largest-contentful-paint/#largest-contentful-paint-candidate
#[derive(Clone, Trace)]
pub(crate) struct LargestContentfulPaintCandidate {
    /// element, an element
    /// NB: Held weakly, as only the size of the current candidate is read once its element is removed.
    element: WeakCppCell,
    /// size, a number
    size: f64,
    /// width, a number
    width: f64,
    /// height, a number
    height: f64,
    /// request, a Request or null
    request: Option<ImageRequestInfo>,
    /// loadTime, a number
    load_time: f64,
}

/// https://w3c.github.io/largest-contentful-paint/#effective-visual-size-result
struct EffectiveVisualSizeResult {
    size: f64,
    width: f64,
    height: f64,
}

fn area(rect: CssPixelRect) -> f64 {
    rect.width.to_double() * rect.height.to_double()
}

// https://w3c.github.io/largest-contentful-paint/#effective-visual-size
fn effective_visual_size(
    vm: &Vm,
    intersection_rect: CssPixelRect,
    image_request: Option<&ImageRequestInfo>,
    document: &CppDocument,
    content_box: CssPixelRect,
) -> Option<EffectiveVisualSizeResult> {
    let cx = on_main_thread(vm);
    // 1. Let width be intersectionRect's width, rounded up to the nearest integer.
    let mut width = intersection_rect.width.to_double().ceil();

    // 2. Let height be intersectionRect's height, rounded up to the nearest integer.
    let mut height = intersection_rect.height.to_double().ceil();

    // 3. Let size be width * height.
    let mut size = width * height;

    // 4. Let root be document's browsing context's top-level browsing context's active document.
    // NB: The top-level browsing context may be in another process, so this uses the active document of the local
    //     root of document's navigable.
    viewport_size(cx, element_node_cell(document.as_cell()))?;
    let root = crate::intersection_observer::intersection_observer::implicit_root_document(cx, document);

    // 5. Let rootWidth be root's visual viewport's width, excluding any scrollbars.
    // 6. Let rootHeight be root's visual viewport's height, excluding any scrollbars.
    let (root_width, root_height) = viewport_size(cx, element_node_cell(root.as_cell()))?;

    // 7. If size is equal to rootWidth times rootHeight, return null.
    if size == root_width.to_double() * root_height.to_double() {
        return None;
    }

    // 8. If imageRequest is not null, run the following steps to adjust for image position and upscaling:
    if let Some(image_request) = image_request {
        // FIXME: 1. If imageRequest's response's content length in bytes is less than size * 0.004, then return null.

        // 2. Let concreteDimensions be imageRequest's concrete object size within element.
        // 3. Let visibleDimensions be concreteDimensions, adjusted for positioning by object-position or
        //    background-position and element's content box.
        // 4. Let clientContentRect be the smallest DOMRectReadOnly containing visibleDimensions with element's
        //    transforms applied.
        // FIXME: Find the concrete object size and position of the image within the element. This takes the whole
        //        content box of the element instead.
        let client_content_rect = content_box;

        // 5. Let intersectingClientContentRect be the intersection of clientContentRect with intersectionRect.
        let intersecting_client_content_rect = client_content_rect.intersected(intersection_rect);

        // 6. Set width to intersectingClientContentRect's width, rounded up to the nearest integer.
        width = intersecting_client_content_rect.width.to_double().ceil();

        // 7. Set height to intersectingClientContentRect's height, rounded up to the nearest integer.
        height = intersecting_client_content_rect.height.to_double().ceil();

        // 8. Set size to width * height.
        size = width * height;

        // 9. Let naturalArea be imageRequest's natural width * imageRequest's natural height.
        let natural_area = image_request
            .natural_size
            .map_or(0.0, |(natural_width, natural_height)| natural_width * natural_height);

        // 10. If naturalArea is 0, then return null.
        if natural_area == 0.0 {
            return None;
        }

        // 11. Let boundingClientArea be clientContentRect's width * clientContentRect's height.
        let bounding_client_area = area(client_content_rect);

        // 12. Let scaleFactor be boundingClientArea / naturalArea.
        let scale_factor = bounding_client_area / natural_area;

        // 13. If scaleFactor is greater than 1, then divide size by scaleFactor.
        if scale_factor > 1.0 {
            size /= scale_factor;
        }
    }

    // 9. Return an effective visual size result with size set to size, width set to width, and height set to height.
    Some(EffectiveVisualSizeResult { size, width, height })
}

// https://w3c.github.io/largest-contentful-paint/#compute-a-new-largest-contentful-paint-candidate
fn compute_a_new_largest_contentful_paint_candidate(
    vm: &Vm,
    document: &CppDocument,
    painted_images: &[PendingImageRecord],
    painted_text_nodes: &[PaintedTextNode],
    current_candidate: Option<&LargestContentfulPaintCandidate>,
) -> Option<LargestContentfulPaintCandidate> {
    let cx = on_main_thread(vm);
    // 1. Let currentSize be currentCandidate's size if currentCandidate is not null or 0 otherwise.
    let current_size = current_candidate.map_or(0.0, |candidate| candidate.size);

    // 2. Let largestSize be currentSize.
    let mut largest_size = current_size;

    // 3. Let newCandidate be null.
    let mut new_candidate = None;

    let (viewport_width, viewport_height) = viewport_size(cx, element_node_cell(document.as_cell()))?;
    let viewport_rect = CssPixelRect::new(
        CssPixels::default(),
        CssPixels::default(),
        viewport_width,
        viewport_height,
    );

    // 4. For each record of paintedImages:
    for record in painted_images {
        // 1. Let imageElement be record's element.
        let image_element = &record.element;

        // 2. If imageElement is not exposed for paint timing, given document, continue.
        if !is_exposed_for_paint_timing(image_element, Some(document)) {
            continue;
        }

        // 3. Let intersectionRect be the value returned by the intersection rect algorithm using imageElement as the
        //    target and viewport as the root.
        let (bounding_client_rect, content_box) = bounding_client_rect_and_content_box(cx, record.image_element());
        let intersection_rect = bounding_client_rect.intersected(viewport_rect);

        // 4. Let result be the effective visual size of imageElement given intersectionRect and record's request.
        // 5. If result is null, continue.
        let Some(result) = effective_visual_size(vm, intersection_rect, Some(&record.request), document, content_box)
        else {
            continue;
        };

        // 6. If result's size is less than or equal to largestSize, continue.
        if result.size <= largest_size {
            continue;
        }

        // 7. Set largestSize to result's size.
        largest_size = result.size;

        // 8. Set newCandidate to be a new largest contentful paint candidate with the following values:
        new_candidate = Some(LargestContentfulPaintCandidate {
            // 1. element set to imageElement.
            element: WeakCppCell::new(vm, image_element),
            // 2. size set to result's size.
            size: result.size,
            // 3. width set to result's width.
            width: result.width,
            // 4. height set to result's height.
            height: result.height,
            // 5. request set to record's request.
            request: Some(record.request.clone()),
            // 6. loadTime set to record's loadTime.
            load_time: record.load_time,
        });
    }

    // 5. For each textNode of paintedTextNodes,
    for PaintedTextNode {
        element: text_node,
        rect: text_rect,
    } in painted_text_nodes
    {
        // 1. If textNode is not exposed for paint timing, given document, continue.
        if !is_exposed_for_paint_timing(text_node, Some(document)) {
            continue;
        }

        // 2. If textNode has alpha channel value <=0 or opacity value <=0:
        //    1. If textNode's text-shadow value is none, textNode's stroke-color value is transparent and textNode's
        //       stroke-image value is none, continue.
        // NB: Paint timing leaves the rect of such text empty, which no candidate comes from.

        // 3. Let intersectionRect be the union of the border boxes of all Text nodes in textNode's set of owned text
        //    nodes, intersected with the visual viewport.
        // NB: Paint timing found the union of their client rects as it found them paintable.
        let intersection_rect = text_rect.intersected(viewport_rect);

        // 4. Let result be the effective visual size of textNode given intersectionRect and null.
        // 5. If result is null, continue.
        let Some(result) = effective_visual_size(vm, intersection_rect, None, document, CssPixelRect::default()) else {
            continue;
        };

        // 6. If result's size is less than or equal to largestSize, continue.
        if result.size <= largest_size {
            continue;
        }

        // 7. Set largestSize to result's size.
        largest_size = result.size;

        // 8. Set newCandidate to be a new largest contentful paint candidate with the following values:
        new_candidate = Some(LargestContentfulPaintCandidate {
            // 1. element set to textNode.
            element: WeakCppCell::new(vm, text_node),
            // 2. size set to result's size.
            size: result.size,
            // 3. width set to result's width.
            width: result.width,
            // 4. height set to result's height.
            height: result.height,
            // 5. request set to null.
            request: None,
            // 6. loadTime set to 0.
            load_time: 0.0,
        });
    }

    // 6. If newCandidate is not null and currentSize is greater than 0:
    if let Some(candidate) = &new_candidate
        && let Some(current_candidate) = current_candidate.filter(|_| current_size > 0.0)
    {
        // 1. If newCandidate's width minus currentCandidate's width is less than or equal to 3, and newCandidate's
        //    height minus currentCandidate's height is less than or equal to 3, return null.
        if candidate.width - current_candidate.width <= 3.0 && candidate.height - current_candidate.height <= 3.0 {
            return None;
        }
    }

    // 7. Return newCandidate.
    new_candidate
}

// https://w3c.github.io/largest-contentful-paint/#create-a-largestcontentfulpaint-entry
fn create_a_largest_contentful_paint_entry(
    vm: &Vm,
    candidate: &LargestContentfulPaintCandidate,
    element: &CppCell,
    paint_timing_info: PaintTimingInfo,
) -> Ref<LargestContentfulPaint> {
    // 1. Let url be the empty string.
    // 2. If candidate's request is not null, set url to be candidate's request's request URL.
    let url = candidate
        .request
        .as_ref()
        .map_or_else(Utf16String::default, |request| request.url.clone());

    // 3. Let entry be a new LargestContentfulPaint entry with document's relevant realm, whose paint timing info is
    //    paintTimingInfo, with its
    //    - size set to candidate's size,
    //    - url set to url,
    //    - id set to candidate's element's element id,
    //    - loadTime set to candidate's loadTime,
    //    - and element set to candidate's element.
    let id = libweb_rust::paint_timing::element_id(on_main_thread(vm), element_node_cell(element));
    let size = candidate.size.clamp(0.0, f64::from(u32::MAX)) as u32;

    // 4. Return entry.
    LargestContentfulPaint::create(vm, paint_timing_info, size, url, id, candidate.load_time, element)
}

// https://w3c.github.io/largest-contentful-paint/#report-largest-contentful-paint
pub(crate) fn report_largest_contentful_paint(
    vm: &Vm,
    document: &CppDocument,
    window: &CppWindow,
    state: &DocumentPaintTimingState,
    paint_timing_info: PaintTimingInfo,
    painted_images: &[PendingImageRecord],
    painted_text_nodes: &[PaintedTextNode],
) {
    // NOTE: Each pending image record in paintedImages and text element in paintedTextNodes will only be reported
    //       exactly once, from mark paint timing, for the first paint where the element is considered paintable (i.e.
    //       has opacity and visibility) and contentful (i.e. image resource or blocking fonts are sufficiently loaded).

    // 1. Let window be document’s relevant global object.
    // 2. If either of window's has dispatched scroll event or has dispatched input event is true, return.
    if largest_contentful_paint_is_over(vm, window) {
        return;
    }

    // 3. Let newCandidate be the result of computing a new largest contentful paint candidate given document,
    //    paintedImages, paintedTextNodes, and document's current largest contentful paint candidate.
    let current_candidate = state.current_largest_contentful_paint_candidate.borrow().clone();
    // 4. If newCandidate is null, return.
    let Some(new_candidate) = compute_a_new_largest_contentful_paint_candidate(
        vm,
        document,
        painted_images,
        painted_text_nodes,
        current_candidate.as_ref(),
    ) else {
        return;
    };
    let element = new_candidate
        .element
        .get()
        .expect("the element of a new candidate is alive");

    // 5. Set document's current largest contentful paint candidate to newCandidate.
    *state.current_largest_contentful_paint_candidate.borrow_mut() = Some(new_candidate.clone());

    // 6. Let entry be the result of creating a LargestContentfulPaint entry with newCandidate, paintTimingInfo, and
    //    document.
    let entry = AnyPerformanceEntry::LargestContentfulPaint(create_a_largest_contentful_paint_entry(
        vm,
        &new_candidate,
        &element,
        paint_timing_info,
    ));

    // 7. Queue the PerformanceEntry entry.
    let timeline = PerformanceTimeline::of(vm, window.realm());
    timeline.queue_performance_entry(vm, &entry);
    timeline.add_performance_entry(vm, &entry, true);
}
