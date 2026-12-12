/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/QuickSort.h>
#include <LibGC/RootVector.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/EventTiming/EventTiming.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/LargestContentfulPaint/LargestContentfulPaint.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/PaintTiming/PaintTiming.h>
#include <LibWeb/PaintTiming/PerformancePaintTiming.h>
#include <LibWeb/Painting/BoxViews.h>

namespace Web::PaintTiming {

extern "C" {
bool web_paint_timing_is_exposed_for_paint_timing(DOM::Node const*);
}

void PendingImageRecord::visit_edges(GC::Cell::Visitor& visitor) const
{
    visitor.visit(element);
}

static Utf16String const& first_paint_name()
{
    static NeverDestroyed<Utf16String> name { "first-paint"_utf16 };
    return *name;
}

static Utf16String const& first_contentful_paint_name()
{
    static NeverDestroyed<Utf16String> name { "first-contentful-paint"_utf16 };
    return *name;
}

// NB: The client rect of a text box is the union of the rects of its fragments.
CSSPixelRect client_rect_of_text_row(Layout::RustFFI::DocumentHost* host, Compositing::RustFFI::NodeSlotId text_row, Layout::RustFFI::FfiViewportMapping const& viewport_mapping)
{
    CSSPixelRect united_rect;
    Layout::RustFFI::layout_script_text_range_rects(
        host, text_row,
        to_underlying(Painting::SelectionState::Full), 0, 0, 0, NumericLimits<size_t>::max(),
        viewport_mapping, &united_rect, [](void* context, CSSPixelRect rect) {
            auto& united_rect = *static_cast<CSSPixelRect*>(context);
            if (rect.is_empty())
                return;
            united_rect = united_rect.is_empty() ? rect : united_rect.united(rect);
        });
    return united_rect;
}

// NB: Largest contentful paint is the only user of the images pending rendering and of the text nodes that are
//     painted, and it reports nothing once the window has dispatched a scroll event or an input event.
// FIXME: Keep tracking these for element timing, once it is implemented.
static bool tracks_painted_images_and_text(DOM::Document& document)
{
    if (!document.browsing_context())
        return false;
    auto window = document.window();
    if (!window)
        return false;
    return !window->has_dispatched_scroll_event() && !EventTiming::has_dispatched_input_event(*window);
}

// https://w3c.github.io/paint-timing/#process-an-image-that-finished-loading
void process_an_image_that_finished_loading(DOM::Element& element, ImageRequestInfo image_request)
{
    // 1. Let root be element's root.
    // 2. If root is not a Document, return.
    auto* root = as_if<DOM::Document>(element.root());
    if (!root)
        return;

    // OPTIMIZATION: An image that nothing would report once it is painted is not recorded.
    if (!tracks_painted_images_and_text(*root))
        return;

    // 3. Let now be the current high resolution time given element's relevant global object.
    auto now = HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(element));

    // 4. Let record be a pending image record with element element, request imageRequest and loadTime now.
    // 5. Add record to root's images pending rendering.
    root->paint_timing_state().images_pending_rendering.append({
        .element = element,
        .request = move(image_request),
        .load_time = now,
    });
}

// NB: The DOM node the row belongs to, which is none for an anonymous row and for a row whose node left the tree.
static GC::Ptr<DOM::Node> dom_node_of_row(DOM::Document& document, Layout::RustFFI::DocumentHost* host, Compositing::RustFFI::NodeSlotId row)
{
    if (Layout::RustFFI::layout_row_identity_flags(host, row) & to_underlying(Layout::RustFFI::NodeFlag::Anonymous))
        return nullptr;
    return DOM::NodeIdentity::of_style_node(CSS::StyleNodeID { Layout::RustFFI::layout_row_style_node(host, row) }).resolve(document);
}

// NB: The element whose box is the containing block of the text box of the given row. The viewport's row names no
//     element.
static GC::Ptr<DOM::Element> element_which_determines_the_containing_block_of(DOM::Document& document, Layout::RustFFI::DocumentHost* host, Compositing::RustFFI::NodeSlotId text_row)
{
    for (auto box = Layout::RustFFI::layout_row_containing_block_if_live(host, text_row); box.index != Compositing::RustFFI::NodeSlotId_INVALID.index; box = Layout::RustFFI::layout_row_link(host, box, Layout::RustFFI::FfiNodeLink::Parent)) {
        if (auto* element = as_if<DOM::Element>(dom_node_of_row(document, host, box).ptr()))
            return element;
        if (Layout::RustFFI::layout_row_generated_for(host, box) != 0) {
            auto generator = DOM::NodeIdentity::of_style_node(CSS::StyleNodeID { Layout::RustFFI::layout_row_style_node(host, box) }).resolve(document);
            if (auto* element = as_if<DOM::Element>(generator.ptr()))
                return element;
        }
    }
    return nullptr;
}

// https://w3c.github.io/paint-timing/#mark-paint-timing
void mark_paint_timing(DOM::Document& document)
{
    // 1. If the document's browsing context is not paint-timing eligible, return.
    // NB: We configure every nested browsing context to report paint timing, so every browsing context is eligible.
    if (!document.browsing_context())
        return;

    auto& state = document.paint_timing_state();
    auto& reported_paints = state.set_of_previously_reported_paints;

    auto* host = document.layout_node_arena().host();

    // OPTIMIZATION: Nothing reports the images and text nodes that are painted from now on.
    auto tracks_images_and_text = tracks_painted_images_and_text(document);
    if (!tracks_images_and_text) {
        state.images_pending_rendering.clear();
        state.text_boxes_pending_first_paint.clear();
        if (!state.stopped_noting_text_boxes) {
            Layout::ForcedReadScope read { document };
            Layout::RustFFI::layout_stop_noting_text_rows_for_first_paint(host, read);
            state.stopped_noting_text_boxes = true;
        }
    }

    // OPTIMIZATION: The layout node arena knows without being asked whether it noted any text layout node since the
    //               last frame, so a frame that made none and changed no text asks nothing about text.
    auto may_have_noted_text_boxes = tracks_images_and_text && Layout::RustFFI::layout_text_rows_may_await_first_paint(host);

    // OPTIMIZATION: Nothing below reports anything once first paint and first contentful paint have been reported,
    //               unless an image or a text node may be painted for the first time.
    if (reported_paints.contains(first_paint_name()) && reported_paints.contains(first_contentful_paint_name())
        && state.images_pending_rendering.is_empty() && state.text_boxes_pending_first_paint.is_empty() && !may_have_noted_text_boxes)
        return;

    // AD-HOC: Nothing is painted for a document whose initial paint is deferred until its fonts load.
    if (document.font_computer().should_defer_initial_paint())
        return;

    Layout::ForcedReadScope read { document };

    // 2. Let paintTimingInfo be a new paint timing info, whose rendering update end time is the current high
    //    resolution time given document's relevant global object.
    PaintTimingInfo paint_timing_info {
        .rendering_update_end_time = HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(document)),
        .implementation_defined_presentation_time = {},
    };

    // 3. Let paintedImages be a new ordered set
    GC::RootVector<PendingImageRecord> painted_images;

    // 4. Let paintedTextNodes be a new ordered set
    PaintedTextNodes painted_text_nodes;

    // NB: The render state answers at once whether the boxes of the images and the text nodes below are paintable,
    //     and what the document paints for first paint and first contentful paint, which it looks at once for both
    //     and not at all once both have been reported.
    Vector<Layout::RustFFI::FfiPaintTimingRow> rows;

    // AD-HOC: An image whose element left the document is never painted.
    state.images_pending_rendering.remove_all_matching([&](PendingImageRecord& record) {
        return !record.element->is_connected() || &record.element->document() != &document;
    });
    // NB: The request is available, as the record was made once it was. The image is ready to be painted once its
    //     element is paintable.
    Vector<Optional<size_t>> image_rows;
    for (auto& record : state.images_pending_rendering) {
        auto const* layout_node = record.element->layout_node(read);
        image_rows.append(layout_node ? Optional<size_t> { rows.size() } : OptionalNone {});
        if (layout_node)
            rows.append({ .row = Layout::Node::slot_id(layout_node), .state = {} });
    }

    // NB: The text layout nodes the layout node arena noted since the last frame join the ones that were not paintable
    //     yet. The arena hands each one out once, so a slot is in the list twice only if it was pending already.
    auto& text_boxes = state.text_boxes_pending_first_paint;
    if (may_have_noted_text_boxes) {
        auto pending_count = text_boxes.size();
        Layout::RustFFI::layout_take_text_rows_for_first_paint(host, read, &text_boxes, [](void* context, Compositing::RustFFI::NodeSlotId slot) {
            static_cast<Vector<Compositing::RustFFI::NodeSlotId>*>(context)->append(slot);
        });
        if (pending_count != 0 && text_boxes.size() != pending_count) {
            quick_sort(text_boxes, [](auto a, auto b) { return a.index < b.index; });
            size_t unique_count = 0;
            for (size_t i = 0; i < text_boxes.size(); ++i) {
                if (unique_count == 0 || text_boxes[unique_count - 1].index != text_boxes[i].index)
                    text_boxes[unique_count++] = text_boxes[i];
            }
            text_boxes.shrink(unique_count);
        }
    }

    GC::RootVector<GC::Ref<DOM::Element>> text_box_elements;
    text_boxes.remove_all_matching([&](Compositing::RustFFI::NodeSlotId slot) {
        // NB: A text node whose layout node is gone has its new layout node noted once it gets one.
        if (!Layout::RustFFI::render_state_node_is_live(host, read, slot))
            return true;
        // NB: Generated text has no DOM node. It belongs to the element whose box contains it, like any other text.
        auto* text = as_if<DOM::Text>(dom_node_of_row(document, host, slot).ptr());
        if (text && (!text->is_connected() || &text->document() != &document))
            return true;

        // OPTIMIZATION: Once an element is in the set of elements with rendered text, the text nodes it owns are never
        //               read, so a text node whose element is in it already is not looked at again. Its layout node
        //               is noted again if its text changes, or if it is rebuilt, as it is when the node moves.
        auto element = element_which_determines_the_containing_block_of(document, host, slot);
        if (!element || element->is_in_set_of_elements_with_rendered_text())
            return true;
        text_box_elements.append(*element);
        rows.append({ .row = slot, .state = {} });
        return false;
    });

    Layout::RustFFI::FfiPaintedContent painted_content {
        .has_non_default_content = reported_paints.contains(first_paint_name()),
        .has_contentful_content = reported_paints.contains(first_contentful_paint_name()),
    };
    auto navigable = document.navigable();
    Layout::RustFFI::render_state_paint_timing_rows(host, read, &document,
        navigable ? navigable->viewport_scroll_offset() : CSSPixelPoint {},
        static_cast<float>(document.page().client().device_pixels_per_css_pixel()),
        rows.span(), &painted_content);

    // 5. For each record in doc's images pending rendering list:
    size_t record_index = 0;
    state.images_pending_rendering.remove_all_matching([&](PendingImageRecord& record) {
        // 1. If record's request is available and ready to be painted, then run the following steps:
        auto row = image_rows[record_index++];
        if (!row.has_value() || rows[*row].state != Layout::RustFFI::FfiPaintTimingRowState::Paintable)
            return false;

        // 1. Append record to paintedImages.
        painted_images.append(record);

        // 2. Remove record from doc's images pending rendering list.
        return true;
    });

    // NB: This is when the user agent paints a Text node for the first time.
    size_t text_box_index = 0;
    auto first_text_row = rows.size() - text_box_elements.size();
    text_boxes.remove_all_matching([&](Compositing::RustFFI::NodeSlotId slot) {
        auto index = text_box_index++;
        switch (rows[first_text_row + index].state) {
        case Layout::RustFFI::FfiPaintTimingRowState::NotPaintable:
            return false;
        // OPTIMIZATION: Text that is all white space and paints nothing is not looked at again until its data changes
        //               to something else.
        case Layout::RustFFI::FfiPaintTimingRowState::NotPaintableEmptyText:
            return true;
        case Layout::RustFFI::FfiPaintTimingRowState::Paintable:
            break;
        }

        // https://w3c.github.io/paint-timing/#sec-modifications-dom
        // When the user agent paints a Text node text for the first time, it should execute the following steps:
        // FIXME: - If text will not be painted due to the font face being in its font block period, then return.

        // - Let element be the Element which determines the containing block of text.
        // NB: The element was found above.

        // - Append text to element's set of owned text nodes.
        // NB: The set of owned text nodes is only read for the elements that are appended to paintedTextNodes below,
        //     in this frame, so only their text nodes are kept.
        painted_text_nodes.ensure(text_box_elements[index]).append(slot);
        return true;
    });

    // 6. For each Element element in doc's descendants:
    // OPTIMIZATION: Only the elements that got their first owned text nodes in this frame can be appended below.
    for (auto& it : painted_text_nodes) {
        auto& element = it.key;

        // 1. If element is contained in doc's set of elements with rendered text, continue.
        // 2. If element's set of owned text nodes is empty, continue.
        // NB: Both were checked as the text nodes were appended.

        // 3. Append element to doc's set of elements with rendered text.
        element->append_to_set_of_elements_with_rendered_text();

        // 4. Append element to paintedTextNodes.
        // NB: The element is in paintedTextNodes already.
    }

    // 7. Let reportedPaints be the document's set of previously reported paints.
    // FIXME: 8. Let frameTimingInfo be document's current frame timing info.
    // FIXME: 9. Set document's current frame timing info to null.

    // 10. Let flushPaintTimings be the following steps:
    auto flush_paint_timings = [&] {
        // 1. If reportedPaints does not contain "first-paint", and the user agent is configured to mark first paint,
        //    then report paint timing given document, "first-paint", and paintTimingInfo.
        // NOTE: First paint excludes the default background paint, but includes non-default background paint.
        if (!reported_paints.contains(first_paint_name()) && painted_content.has_non_default_content)
            report_paint_timing(document, first_paint_name(), paint_timing_info);

        // 2. If document should report first contentful paint, then:
        // https://w3c.github.io/paint-timing/#should-report-first-contentful-paint
        //   1. If document's set of previously reported paints contains "first-contentful-paint", then return false.
        //   2. If document contains at least one element that is both paintable and contentful, then return true.
        //   3. Otherwise, return false.
        if (!reported_paints.contains(first_contentful_paint_name()) && painted_content.has_contentful_content) {
            // 1. Report paint timing given document, "first-contentful-paint", and paintTimingInfo.
            report_paint_timing(document, first_contentful_paint_name(), paint_timing_info);
        }

        // 3. Report largest contentful paint given document, paintTimingInfo, paintedImages and paintedTextNodes.
        if (!painted_images.is_empty() || !painted_text_nodes.is_empty())
            LargestContentfulPaint::report_largest_contentful_paint(document, paint_timing_info, painted_images, painted_text_nodes);

        // FIXME: 4. Report element timing given document, paintTimingInfo, paintedImages and paintedTextNodes.
        // FIXME: 5. If frameTimingInfo is not null, then queue a long animation frame entry given document,
        //           frameTimingInfo, and paintTimingInfo.
    };

    // 11. If the user-agent does not support implementation-defined presentation times, call flushPaintTimings and
    //     return.
    // NB: The frame is presented by another process, which does not report back when it was presented.
    flush_paint_timings();
}

ImageRequestInfo image_request_info(Utf16String url, GC::Ptr<HTML::DecodedImageData const> image_data)
{
    ImageRequestInfo info { .url = move(url), .natural_size = {} };
    if (image_data) {
        auto natural_size = image_data->natural_size();
        if (natural_size.width.has_value() && natural_size.height.has_value())
            info.natural_size = CSSPixelSize { *natural_size.width, *natural_size.height };
    }
    return info;
}

// https://w3c.github.io/paint-timing/#report-paint-timing
void report_paint_timing(DOM::Document& document, Utf16String const& paint_type, PaintTimingInfo const& paint_timing_info)
{
    // 1. Create a new PerformancePaintTiming object newEntry with document's relevant realm and set its attributes as
    //    follows:
    //    1. Set newEntry's name attribute to paintType.
    //    2. Set newEntry's entryType attribute to "paint".
    //    3. Set newEntry's startTime attribute to the default paint timestamp given paintTimingInfo.
    //    4. Set newEntry's duration attribute to 0.
    // 2. Set newEntry's paint timing info to paintTimingInfo.
    auto new_entry = PerformancePaintTiming::create(paint_type, paint_timing_info);

    // 3. Queue newEntry in document's relevant realm.
    auto& window = HTML::relevant_window(document);
    window.queue_performance_entry(new_entry);
    window.add_performance_entry(new_entry);

    // 4. Append paintType to document's set of previously reported paints.
    document.paint_timing_state().set_of_previously_reported_paints.set(paint_type);
}

// https://w3c.github.io/paint-timing/#exposed-for-paint-timing
bool is_exposed_for_paint_timing(DOM::Element const& element, GC::Ptr<DOM::Document const> document)
{
    // 1. If element is not connected, return false.
    if (!element.is_connected())
        return false;

    // 2. If document is null, let document be element's relevant settings object's relevant global object's
    //    associated document.
    if (!document)
        document = HTML::relevant_window(element).associated_document();

    // 3. If document is not fully active, return false.
    if (!document->is_fully_active())
        return false;

    // 4. If element's root is not equal to document, return false.
    if (&element.root() != document.ptr())
        return false;

    // 5. Return true.
    return true;
}

void DocumentPaintTimingState::visit_edges(GC::Cell::Visitor& visitor)
{
    for (auto& record : images_pending_rendering)
        visitor.visit(record.element);
}

extern "C" {

bool web_paint_timing_is_exposed_for_paint_timing(DOM::Node const* node)
{
    auto const* element = as_if<DOM::Element>(node);
    return element && is_exposed_for_paint_timing(*element, nullptr);
}
}

}
