/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Paint timing, https://w3c.github.io/paint-timing/

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libcompositing_rust::css_pixels::CssPixelRect;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Trace, Vm};
use libsnapshot_rust::{Snapshot, SnapshotInParts};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::decoded_image::DecodedImageDataRef;
use libweb_rust::paint_timing::{
    BoxShowingImage, ImageElement, PaintedContent, paint_timing_frame, root_is, stop_noting_text_for_first_paint,
    text_may_await_first_paint,
};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::realm_data::realm_data;
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, WeakCppDocument, document_of};
use crate::dom::element::CppElement;
use crate::largest_contentful_paint::largest_contentful_paint::{
    LargestContentfulPaintCandidate, report_largest_contentful_paint,
};
use crate::paint_timing::paint_timing_mixin::PaintTimingInfo;
use crate::paint_timing::performance_paint_timing::PerformancePaintTiming;
use crate::performance_timeline::performance_entry::AnyPerformanceEntry;
use crate::performance_timeline::performance_timeline::PerformanceTimeline;
use crate::resize_observer::resize_observation::element_node_cell;

/// https://html.spec.whatwg.org/multipage/images.html#image-request
/// NB: What paint timing needs to know about an image request.
#[derive(Clone, Default, Trace)]
pub(crate) struct ImageRequestInfo {
    pub(crate) url: Utf16String,
    /// https://html.spec.whatwg.org/multipage/images.html#img-req-data
    /// NB: The natural dimensions of the image data, which an image request has once it is available.
    pub(crate) natural_size: Option<(f64, f64)>,
}

/// https://w3c.github.io/paint-timing/#pending-image-record
#[derive(Clone, Trace)]
pub(crate) struct PendingImageRecord {
    /// element, an Element
    pub(crate) element: CppCell,
    /// NB: Which box of the element shows the image.
    #[gc(untraced = "holds no cells")]
    pub(crate) shown_by: BoxShowingImage,
    /// request, an image request
    pub(crate) request: ImageRequestInfo,
    /// loadTime, a DOMHighResTimeStamp
    pub(crate) load_time: f64,
}

impl PendingImageRecord {
    pub(crate) fn image_element(&self) -> ImageElement<'_> {
        ImageElement {
            element: element_node_cell(&self.element),
            shown_by: self.shown_by,
        }
    }
}

/// An element whose first owned text nodes were painted, and the union of the client rects of those.
#[derive(Clone, Trace)]
pub(crate) struct PaintedTextNode {
    pub(crate) element: CppCell,
    #[gc(untraced = "holds no cells")]
    pub(crate) rect: CssPixelRect,
}

/// The paint timing state of a document.
#[derive(Trace, SnapshotInParts)]
pub(crate) struct DocumentPaintTimingState {
    /// NB: The state lives with the realm of the document's Window, which a new document can take over.
    #[snapshot(made_again = "with the document")]
    document: WeakCppDocument,
    /// https://w3c.github.io/paint-timing/#set-of-previously-reported-paints
    /// Each Document has a set of previously reported paints, which is an ordered set of strings, initially empty.
    /// NB: Only "first-paint" and "first-contentful-paint" are ever appended to it.
    #[snapshot(in_part = SavedPaintTiming::reported_first_paint)]
    reported_first_paint: Cell<bool>,
    #[snapshot(in_part = SavedPaintTiming::reported_first_contentful_paint)]
    reported_first_contentful_paint: Cell<bool>,
    /// https://w3c.github.io/paint-timing/#images-pending-rendering
    /// Each Document has an images pending rendering, which is a list of pending image records, initially empty.
    #[snapshot(waits_for = "an image that is to be painted")]
    images_pending_rendering: GcRefCell<Vec<PendingImageRecord>>,
    /// https://w3c.github.io/largest-contentful-paint/#current-largest-contentful-paint-candidate
    /// A current largest contentful paint candidate, a largest contentful paint candidate or null, initially null.
    #[gc(untraced = "the reference to the element is weak")]
    #[snapshot(made_again = "never, as a loaded page reports no more of these")]
    pub(crate) current_largest_contentful_paint_candidate: RefCell<Option<LargestContentfulPaintCandidate>>,
    /// A file does not say what was painted, so a loaded page reports no largest contentful paint, as after the first
    /// scroll event.
    #[snapshot(made_again = "as the page is loaded")]
    page_was_loaded_from_a_file: Cell<bool>,
}

/// The set of previously reported paints, which a loaded page does not report again.
#[derive(Snapshot)]
pub(crate) struct SavedPaintTiming {
    #[snapshot("first-paint")]
    reported_first_paint: bool,
    #[snapshot("first-contentful-paint")]
    reported_first_contentful_paint: bool,
}

impl SavedPaintTiming {
    pub(crate) fn of(vm: &Vm, window: &CppWindow) -> Self {
        let state = paint_timing_state(vm, window, &window.associated_document());
        Self {
            reported_first_paint: state.reported_first_paint.get(),
            reported_first_contentful_paint: state.reported_first_contentful_paint.get(),
        }
    }

    pub(crate) fn restore(self, vm: &Vm, window: &CppWindow) {
        let state = paint_timing_state(vm, window, &window.associated_document());
        state.reported_first_paint.set(self.reported_first_paint);
        state
            .reported_first_contentful_paint
            .set(self.reported_first_contentful_paint);
        state.page_was_loaded_from_a_file.set(true);
    }
}

static DOCUMENT_PAINT_TIMING_STATE_CLASS: EmbedderClass<DocumentPaintTimingState> =
    EmbedderClass::new("DocumentPaintTimingState");

impl EmbedderValue for DocumentPaintTimingState {
    const CLASS: &'static EmbedderClass<Self> = &DOCUMENT_PAINT_TIMING_STATE_CLASS;
}

pub(crate) type DocumentPaintTimingStateRef = Gc<EmbedderCell<DocumentPaintTimingState>>;

/// The paint timing state of `document`, whose Window is `window`.
fn paint_timing_state(vm: &Vm, window: &CppWindow, document: &CppDocument) -> DocumentPaintTimingStateRef {
    let data = realm_data(vm, window.realm());
    if let Some(state) = data.paint_timing_state.get()
        && state
            .document
            .get()
            .is_some_and(|state_document| state_document.as_ptr() == document.as_ptr())
    {
        return state;
    }
    let state = DOCUMENT_PAINT_TIMING_STATE_CLASS.allocate(vm, |_| DocumentPaintTimingState {
        document: document.downgrade(vm),
        reported_first_paint: Cell::new(false),
        reported_first_contentful_paint: Cell::new(false),
        images_pending_rendering: GcRefCell::default(),
        current_largest_contentful_paint_candidate: RefCell::default(),
        page_was_loaded_from_a_file: Cell::new(false),
    });
    data.paint_timing_state.set(Some(state));
    state
}

// NB: A Window can outlive a document it served, such as the initial about:blank one, whose window() still returns it.
//     Only the document the Window serves now keeps the state of the Window's realm, so another one records nothing.
fn window_serves(window: &CppWindow, document: &CppDocument) -> bool {
    window.associated_document().as_ptr() == document.as_ptr()
}

/// Whether the Window has dispatched a scroll event or an input event, or its page came from a file, after which largest
/// contentful paint reports nothing.
pub(crate) fn largest_contentful_paint_is_over(vm: &Vm, window: &CppWindow) -> bool {
    let paint_timing = realm_data(vm, window.realm()).paint_timing_state.get();
    window.state().has_dispatched_scroll_event()
        || window.event_timing_state(vm).has_dispatched_input_event()
        || paint_timing.is_some_and(|state| state.page_was_loaded_from_a_file.get())
}

// NB: Largest contentful paint is the only user of the images pending rendering and of the text nodes that are
//     painted, and it reports nothing once the window has dispatched a scroll event or an input event. A document has a
//     Window only where it has a browsing context.
// FIXME: Keep tracking these for element timing, once it is implemented.
fn window_tracking_painted_images_and_text(vm: &Vm, document: &CppDocument) -> Option<CppWindow> {
    document
        .window()
        .filter(|window| !largest_contentful_paint_is_over(vm, window))
}

/// https://w3c.github.io/paint-timing/#process-an-image-that-finished-loading
pub(crate) fn process_an_image_that_finished_loading(
    element: &NodeCell,
    shown_by: BoxShowingImage,
    url: Utf16String,
    image_data: Option<DecodedImageDataRef>,
) {
    let vm = Vm::of_this_thread();
    // 1. Let root be element's root.
    // 2. If root is not a Document, return.
    // NB: The only Document that can be the root of an element is its node document.
    let root = document_of(vm, element);
    if !root_is(on_main_thread(vm), element, element_node_cell(root.as_cell())) {
        return;
    }

    // OPTIMIZATION: An image that nothing would report once it is painted is not recorded.
    let Some(window) = window_tracking_painted_images_and_text(vm, &root).filter(|window| window_serves(window, &root))
    else {
        return;
    };

    let natural_size = image_data.and_then(DecodedImageDataRef::natural_dimensions);
    // 3. Let now be the current high resolution time given element's relevant global object.
    let now = window.relevant_settings_object().current_high_resolution_time();

    // 4. Let record be a pending image record with element element, request imageRequest and loadTime now.
    // 5. Add record to root's images pending rendering.
    paint_timing_state(vm, &window, &root)
        .images_pending_rendering
        .borrow_mut(vm)
        .push(PendingImageRecord {
            element: CppCell::of_node(element),
            shown_by,
            request: ImageRequestInfo { url, natural_size },
            load_time: now,
        });
}

// https://w3c.github.io/paint-timing/#mark-paint-timing
pub(crate) fn mark_paint_timing(vm: &Vm, document: &CppDocument) {
    let cx = on_main_thread(vm);
    // 1. If the document's browsing context is not paint-timing eligible, return.
    // NB: We configure every nested browsing context to report paint timing, so every browsing context is eligible.
    let Some(window) = document.window().filter(|window| window_serves(window, document)) else {
        return;
    };
    let document_cell = element_node_cell(document.as_cell());
    let state = paint_timing_state(vm, &window, document);

    // OPTIMIZATION: Nothing reports the images and text nodes that are painted from now on.
    let tracks_images_and_text = !largest_contentful_paint_is_over(vm, &window);
    if !tracks_images_and_text {
        state.images_pending_rendering.borrow_mut(vm).clear();
        stop_noting_text_for_first_paint(cx, document_cell);
    }

    // OPTIMIZATION: The layout knows without being asked whether it noted any text row since the last frame, so a frame
    //               that made none and changed no text asks nothing about text.
    let (text_is_pending, may_have_noted_text) = text_may_await_first_paint(cx, document_cell);
    let may_have_noted_text = tracks_images_and_text && may_have_noted_text;

    // OPTIMIZATION: Nothing below reports anything once first paint and first contentful paint have been reported,
    //               unless an image or a text node may be painted for the first time.
    if state.reported_first_paint.get()
        && state.reported_first_contentful_paint.get()
        && state.images_pending_rendering.borrow().is_empty()
        && !text_is_pending
        && !may_have_noted_text
    {
        return;
    }

    // 2. Let paintTimingInfo be a new paint timing info, whose rendering update end time is the current high
    //    resolution time given document's relevant global object.
    let paint_timing_info = PaintTimingInfo {
        rendering_update_end_time: window.relevant_settings_object().current_high_resolution_time(),
        implementation_defined_presentation_time: None,
    };

    // 3. Let paintedImages be a new ordered set
    let painted_images = MarkedVec::new(vm);

    // 4. Let paintedTextNodes be a new ordered set
    // NB: The layout answers which text nodes are painted for the first time below.

    // AD-HOC: An image whose element left the document is never painted.
    // NB: An element is connected and in the document exactly where the document is its shadow-including ancestor.
    state.images_pending_rendering.borrow_mut(vm).retain(|record| {
        libweb_rust::dom::bindings::is_shadow_including_inclusive_ancestor_of(
            cx,
            document_cell,
            element_node_cell(&record.element),
        )
    });

    // NB: The render state answers at once whether the boxes of the images and the text nodes below are paintable, and
    //     what the document paints for first paint and first contentful paint, which it looks at once for both and not
    //     at all once both have been reported.
    let records = MarkedVec::new(vm);
    records.extend_from_slice(&state.images_pending_rendering.borrow());
    let records = records.values();
    let image_elements: Vec<ImageElement<'_>> = records.iter().map(PendingImageRecord::image_element).collect();
    let frame = paint_timing_frame(
        cx,
        document_cell,
        &image_elements,
        may_have_noted_text,
        PaintedContent {
            has_non_default_content: state.reported_first_paint.get(),
            has_contentful_content: state.reported_first_contentful_paint.get(),
        },
    );

    // 5. For each record in doc's images pending rendering list:
    let mut record_index = 0;
    state.images_pending_rendering.borrow_mut(vm).retain(|record| {
        // 1. If record's request is available and ready to be painted, then run the following steps:
        let paintable = frame.paintable_images[record_index];
        record_index += 1;
        if !paintable {
            return true;
        }

        // 1. Append record to paintedImages.
        painted_images.push(record.clone());

        // 2. Remove record from doc's images pending rendering list.
        false
    });

    // NB: The layout appended the text nodes painted for the first time to the sets of owned text nodes of their
    //     elements, and steps 6.1 to 6.4.
    let painted_text_nodes = MarkedVec::new(vm);
    for &(element, rect) in &frame.painted_text_nodes {
        painted_text_nodes.push(PaintedTextNode {
            // SAFETY: The element is live, as nothing ran since the layout found it.
            element: unsafe { CppCell::from_raw(core::ptr::from_ref(element.cell()).cast_mut().cast()) },
            rect,
        });
    }

    // 7. Let reportedPaints be the document's set of previously reported paints.
    // FIXME: 8. Let frameTimingInfo be document's current frame timing info.
    // FIXME: 9. Set document's current frame timing info to null.

    // 10. Let flushPaintTimings be the following steps:
    let flush_paint_timings = || {
        // 1. If reportedPaints does not contain "first-paint", and the user agent is configured to mark first paint,
        //    then report paint timing given document, "first-paint", and paintTimingInfo.
        // NOTE: First paint excludes the default background paint, but includes non-default background paint.
        if !state.reported_first_paint.get() && frame.painted_content.has_non_default_content {
            report_paint_timing(vm, &window, &state, "first-paint", paint_timing_info);
        }

        // 2. If document should report first contentful paint, then:
        // https://w3c.github.io/paint-timing/#should-report-first-contentful-paint
        //   1. If document's set of previously reported paints contains "first-contentful-paint", then return false.
        //   2. If document contains at least one element that is both paintable and contentful, then return true.
        //   3. Otherwise, return false.
        if !state.reported_first_contentful_paint.get() && frame.painted_content.has_contentful_content {
            // 1. Report paint timing given document, "first-contentful-paint", and paintTimingInfo.
            report_paint_timing(vm, &window, &state, "first-contentful-paint", paint_timing_info);
        }

        // 3. Report largest contentful paint given document, paintTimingInfo, paintedImages and paintedTextNodes.
        if !painted_images.is_empty() || !painted_text_nodes.is_empty() {
            report_largest_contentful_paint(
                vm,
                document,
                &window,
                &state,
                paint_timing_info,
                &painted_images.values(),
                &painted_text_nodes.values(),
            );
        }

        // FIXME: 4. Report element timing given document, paintTimingInfo, paintedImages and paintedTextNodes.
        // FIXME: 5. If frameTimingInfo is not null, then queue a long animation frame entry given document,
        //           frameTimingInfo, and paintTimingInfo.
    };

    // 11. If the user-agent does not support implementation-defined presentation times, call flushPaintTimings and
    //     return.
    // NB: The frame is presented by another process, which does not report back when it was presented.
    flush_paint_timings();
}

/// Whether the document has reported its first contentful paint, or else its first paint.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_paint_timing_has_reported_paint(
    document: &LentCppCell<cpp_class::Document>,
    contentful: bool,
) -> bool {
    let vm = document.vm();
    let document = CppDocument::from_lent(document);
    document
        .window()
        .filter(|window| window_serves(window, &document))
        .is_some_and(|window| {
            let state = paint_timing_state(vm, &window, &document);
            if contentful {
                state.reported_first_contentful_paint.get()
            } else {
                state.reported_first_paint.get()
            }
        })
}

// https://w3c.github.io/paint-timing/#report-paint-timing
fn report_paint_timing(
    vm: &Vm,
    window: &CppWindow,
    state: &DocumentPaintTimingState,
    paint_type: &str,
    paint_timing_info: PaintTimingInfo,
) {
    // 1. Create a new PerformancePaintTiming object newEntry with document's relevant realm and set its attributes as
    //    follows:
    //    1. Set newEntry's name attribute to paintType.
    //    2. Set newEntry's entryType attribute to "paint".
    //    3. Set newEntry's startTime attribute to the default paint timestamp given paintTimingInfo.
    //    4. Set newEntry's duration attribute to 0.
    // 2. Set newEntry's paint timing info to paintTimingInfo.
    let new_entry = AnyPerformanceEntry::PerformancePaintTiming(PerformancePaintTiming::create(
        vm,
        Utf16String::from_utf8(paint_type),
        paint_timing_info,
    ));

    // 3. Queue newEntry in document's relevant realm.
    let timeline = PerformanceTimeline::of(vm, window.realm());
    timeline.queue_performance_entry(vm, &new_entry);
    timeline.add_performance_entry(vm, &new_entry, false);

    // 4. Append paintType to document's set of previously reported paints.
    if paint_type == "first-paint" {
        state.reported_first_paint.set(true);
    } else {
        state.reported_first_contentful_paint.set(true);
    }
}

/// https://w3c.github.io/paint-timing/#exposed-for-paint-timing
/// NB: Given a null document, unless one is given.
pub(crate) fn is_exposed_for_paint_timing(node: &CppCell, document: Option<&CppDocument>) -> bool {
    let cx = on_main_thread(Vm::of_this_thread());
    let element = element_node_cell(node);
    // NB: Only elements can be exposed for paint timing.
    if libweb_rust::dom::bindings::node_type(cx, element) != 1 {
        return false;
    }

    // 1. If element is not connected, return false.
    if !libweb_rust::dom::bindings::is_connected(cx, element) {
        return false;
    }

    // 2. If document is null, let document be element's relevant settings object's relevant global object's associated
    //    document.
    let document = match document {
        Some(document) => document.clone(),
        None => {
            // SAFETY: The node is a live Element.
            let element = unsafe { CppElement::from_raw(node.as_ptr()) };
            let global_object = element.relevant_settings_object().global_object();
            let Some(window) = window_from_global_object(global_object) else {
                return false;
            };
            window.associated_document()
        }
    };

    // 3. If document is not fully active, return false.
    if !document.is_fully_active() {
        return false;
    }

    // 4. If element's root is not equal to document, return false.
    if !root_is(cx, element, element_node_cell(document.as_cell())) {
        return false;
    }

    // 5. Return true.
    true
}
