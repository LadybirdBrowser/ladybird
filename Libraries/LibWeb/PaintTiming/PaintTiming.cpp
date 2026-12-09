/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/QuickSort.h>
#include <LibGC/RootVector.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/StyleValues/BackgroundSizeStyleValue.h>
#include <LibWeb/CSS/StyleValues/LengthStyleValue.h>
#include <LibWeb/CSS/StyleValues/PercentageStyleValue.h>
#include <LibWeb/CSS/StyleValues/StyleValueList.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/EventTiming/EventTiming.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/LargestContentfulPaint/LargestContentfulPaint.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/TextNode.h>
#include <LibWeb/Layout/Viewport.h>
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

// https://w3c.github.io/paint-timing/#non-empty
static bool is_non_empty(Utf16View const& string)
{
    // A DOMString is non-empty if it contains at least one character excluding document white space characters.
    for (auto code_unit : string) {
        if (code_unit != ' ' && code_unit != '\t' && code_unit != '\n' && code_unit != '\r' && code_unit != '\f')
            return true;
    }
    return false;
}

static RefPtr<CSS::StyleValue const> style_value_of(CSS::ComputedValuesFFI::ComputedStyleValueHandle const& handle)
{
    if (!handle.pointer)
        return nullptr;
    return CSS::StyleValue::adopt_rust_style_value_data(CSS::StyleValueFFI::rust_style_value_retain(static_cast<CSS::StyleValueFFI::StyleValueData const*>(handle.pointer)));
}

static bool is_zero_length_or_percentage(CSS::StyleValue const& value)
{
    if (value.is_length())
        return value.as_length().raw_value() == 0;
    if (value.is_percentage())
        return value.as_percentage().raw_value() == 0;
    return false;
}

// Whether the used background-size of the given background layer has a zero width or height.
static bool background_size_is_empty(Layout::NodeWithStyle const& node, size_t layer_index)
{
    auto background_size = style_value_of(node.style_group<CSS::ComputedValues::BackgroundValues>().background_size);
    if (!background_size)
        return false;
    if (background_size->is_value_list()) {
        auto const& list = background_size->as_value_list();
        if (list.size() == 0)
            return false;
        background_size = list.value_at(layer_index, true);
    }
    if (!background_size->is_background_size())
        return false;
    auto const& size = background_size->as_background_size();
    return is_zero_length_or_percentage(size.size_x()) || is_zero_length_or_percentage(size.size_y());
}

// https://w3c.github.io/paint-timing/#contentful-image
static bool is_contentful_image(Layout::NodeWithStyle::ImageObserver const* observer)
{
    // A CSS image img is a contentful image when all of the following apply:
    // - img is url valued.
    // - img is available.
    // NB: Only url-valued images have an observer, which holds the decoded image data once it is available.
    return observer && observer->decoded_image_data();
}

static bool svg_has_rendered_descendants(Layout::Node const& svg_box)
{
    bool has_rendered_descendants = false;
    svg_box.for_each_in_inclusive_subtree([&](Layout::Node const& node) {
        if (&node == &svg_box)
            return TraversalDecision::Continue;
        switch (node.kind()) {
        case Layout::RustFFI::NodeKind::SVGGeometryBox:
        case Layout::RustFFI::NodeKind::SVGImageBox:
        case Layout::RustFFI::NodeKind::SVGTextBox:
        case Layout::RustFFI::NodeKind::SVGTextPathBox:
        case Layout::RustFFI::NodeKind::SVGForeignObjectBox:
            has_rendered_descendants = true;
            return TraversalDecision::Break;
        default:
            return TraversalDecision::Continue;
        }
    });
    return has_rendered_descendants;
}

// https://w3c.github.io/paint-timing/#contentful
// NB: This answers the question for the box of an element, or for a text node's box, which stands for the element
//     the text node is a child of. Generated content has boxes of its own, so a pseudo-element's content is found
//     the same way as an element's.
// NB: A box this can answer yes for must also make layout_rows_may_be_contentful() answer yes.
static bool is_contentful(Layout::Node const& node)
{
    // An element target is contentful when one or more of the following apply:

    // - target has a text node child, representing non-empty text, and the node's used opacity is greater than zero.
    // NB: The opacity of the text node's ancestors is checked as part of whether it is paintable.
    if (auto const* text_node = as_if<Layout::TextNode>(node)) {
        if (auto const* dom_text = text_node->dom_text())
            return is_non_empty(dom_text->data().utf16_view());
        // NB: Generated text has no DOM node, so its rendered text is looked at instead.
        auto rendered_text = text_node->rendered_text_for_dom();
        return is_non_empty(rendered_text.utf16_view());
    }

    auto const* node_with_style = as_if<Layout::NodeWithStyle>(node);
    if (!node_with_style)
        return false;

    switch (node.kind()) {
    // - target is a replaced element representing an available image.
    case Layout::RustFFI::NodeKind::ImageBox:
    case Layout::RustFFI::NodeKind::SVGImageBox: {
        auto const* image_provider = as<Layout::Box>(node).image_provider_if_any();
        if (image_provider && image_provider->is_image_available())
            return true;
        break;
    }
    // - target is a canvas with its context mode set to any value other than none.
    case Layout::RustFFI::NodeKind::CanvasBox:
        if (auto const* canvas = as_if<HTML::HTMLCanvasElement>(node.dom_node()); canvas && !canvas->context().has<Empty>())
            return true;
        break;
    // - target is a video element that represents its poster frame or the first video frame and the frame is
    //   available.
    case Layout::RustFFI::NodeKind::VideoBox:
        if (auto const* video = as_if<HTML::HTMLVideoElement>(node.dom_node())) {
            auto representation = video->current_representation();
            if (representation == HTML::HTMLVideoElement::Representation::PosterFrame && video->poster_frame().has_value())
                return true;
            if (representation == HTML::HTMLVideoElement::Representation::VideoFrame || representation == HTML::HTMLVideoElement::Representation::FirstVideoFrame)
                return true;
        }
        break;
    // - target is an svg element with rendered descendants.
    case Layout::RustFFI::NodeKind::SVGSVGBox:
        if (svg_has_rendered_descendants(node))
            return true;
        break;
    // - target is an input element with a non-empty value attribute.
    // NB: The value is what the control renders, which the value attribute only provides the default for.
    case Layout::RustFFI::NodeKind::TextInputBox:
        if (auto const* input = as_if<HTML::HTMLInputElement>(node.dom_node())) {
            auto value = input->value();
            if (is_non_empty(value.utf16_view()))
                return true;
        }
        break;
    default:
        break;
    }

    // - target has a background-image which is a contentful image, and its used background-size has non-zero width
    //   and height values.
    auto background_layer_count = node_with_style->background_images().size();
    for (size_t layer_index = 0; layer_index < background_layer_count; ++layer_index) {
        if (is_contentful_image(node_with_style->background_image_observer(layer_index)) && !background_size_is_empty(*node_with_style, layer_index))
            return true;
    }

    // - target has a border-image-source which is a contentful image, and its used border-image-width has non-zero
    //   value.
    // FIXME: Check the used border-image-width.
    if (is_contentful_image(node_with_style->border_image_source_observer()))
        return true;

    // - target is an originating element for a paintable pseudo-element that represents a contentful image or
    //   non-empty text.
    // NB: The boxes of a pseudo-element's generated content are checked like those of any element.

    return false;
}

// AD-HOC: Whether the box paints something other than the default background, which is what first paint is about.
static bool paints_non_default_content(Layout::Node const& node)
{
    if (is_contentful(node))
        return true;

    auto const* node_with_style = as_if<Layout::NodeWithStyle>(node);
    if (!node_with_style)
        return false;

    // NB: The enclosing box of a paintable iframe counts towards first paint.
    if (node.kind() == Layout::RustFFI::NodeKind::NavigableContainerViewport)
        return true;

    if (node_with_style->background_color().alpha() > 0)
        return true;

    for (auto const& background_image : node_with_style->background_images()) {
        if (background_image)
            return true;
    }

    auto border_is_painted = [](CSS::BorderData const& border) {
        return border.width > 0 && border.line_style != CSS::LineStyle::None && border.line_style != CSS::LineStyle::Hidden && border.color.alpha() > 0;
    };
    return border_is_painted(node_with_style->border_left()) || border_is_painted(node_with_style->border_top()) || border_is_painted(node_with_style->border_right()) || border_is_painted(node_with_style->border_bottom());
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

CSSPixelRect client_rect_of_box(Layout::Node const& node, Layout::RustFFI::FfiViewportMapping const& viewport_mapping)
{
    if (!node.is_text_node())
        return Painting::bounding_client_rect(node, viewport_mapping);
    return client_rect_of_text_row(node.document_host(), Layout::Node::slot_id(&node), viewport_mapping);
}

// NB: This answers whether boxes of the document are paintable, from the state the document has after layout.
class PaintableChecker {
public:
    explicit PaintableChecker(DOM::Document& document)
        : m_document(document)
        , m_read(document)
    {
        auto navigable = document.navigable();
        if (!navigable)
            return;
        m_viewport = document.layout_node(m_read);
        if (!m_viewport || !Painting::has_committed_box(*m_viewport)) {
            m_viewport = nullptr;
            return;
        }

        // NB: The scrolling area is in the coordinate space of the document, while client rects are relative to the
        //     viewport, so client rects are offset by the viewport's scroll offset before they are compared with it.
        m_scrolling_area = Painting::scrollable_overflow_rect(*m_viewport);
        m_scroll_offset = navigable->viewport_scroll_offset();
    }

    Layout::BegunRead const& read() const { return m_read; }
    Layout::Viewport const* viewport() const { return m_scrolling_area.has_value() ? m_viewport : nullptr; }

    enum class CheckAncestorOpacity {
        No,
        Yes,
    };

    // https://w3c.github.io/paint-timing/#paintable
    bool is_paintable(Layout::Node const& node, CheckAncestorOpacity check_ancestor_opacity) const
    {
        if (!viewport())
            return false;

        // An element el is paintable when all of the following apply:
        // - el is being rendered.
        // NB: Only boxes are looked at.

        // - el's used visibility is visible.
        auto const* node_with_style = as_if<Layout::NodeWithStyle>(node);
        if (!node_with_style)
            node_with_style = as_if<Layout::NodeWithStyle>(node.parent_ptr());
        if (!node_with_style || node_with_style->visibility() != CSS::Visibility::Visible)
            return false;

        // - el and all of its ancestors' used opacity is greater than zero.
        if (check_ancestor_opacity == CheckAncestorOpacity::Yes) {
            for (auto const* ancestor = &node; ancestor; ancestor = ancestor->parent_ptr()) {
                if (auto const* ancestor_with_style = as_if<Layout::NodeWithStyle>(*ancestor); ancestor_with_style && ancestor_with_style->opacity() <= 0)
                    return false;
            }
        }

        // - el's paintable bounding rect intersects with the scrolling area of the document.
        // https://w3c.github.io/paint-timing/#paintable-bounding-rect
        // 1. Let boundingRect be the result of running the getBoundingClientRect() on target.
        auto bounding_rect = client_rect_of_box(node, viewport_mapping()).translated(m_scroll_offset);

        // 2. Clip boundingRect with the document's scrolling area.
        // 3. Return boundingRect.
        // NB: The clipped rect is not empty only if the rect intersects with the scrolling area.
        return bounding_rect.intersects(*m_scrolling_area);
    }

    // OPTIMIZATION: A document has about as many text boxes as it has other boxes, and each is asked about once, so
    //               this reads the rows of a text box and of its ancestors, and no layout node is made for them.
    bool text_row_is_paintable(Layout::RustFFI::DocumentHost* host, Compositing::RustFFI::NodeSlotId text_row) const
    {
        if (!viewport())
            return false;

        // - el's used visibility is visible.
        // NB: A text box has the visibility of the box it is in.
        auto parent = Layout::RustFFI::layout_row_link(host, text_row, Layout::RustFFI::FfiNodeLink::Parent);
        if (parent.index == Compositing::RustFFI::NodeSlotId_INVALID.index)
            return false;
        auto const* parent_style = Layout::RustFFI::layout_row_style(host, parent);
        if (!parent_style || CSS::visibility_from_inherited_bits(CSS::style_record_inherited_values(parent_style).bits) != CSS::Visibility::Visible)
            return false;

        // - el and all of its ancestors' used opacity is greater than zero.
        for (auto ancestor = parent; ancestor.index != Compositing::RustFFI::NodeSlotId_INVALID.index; ancestor = Layout::RustFFI::layout_row_link(host, ancestor, Layout::RustFFI::FfiNodeLink::Parent)) {
            auto const* style = Layout::RustFFI::layout_row_style(host, ancestor);
            if (style && CSS::style_record_group<CSS::ComputedValues::EffectsValues>(style).opacity <= 0)
                return false;
        }

        // - el's paintable bounding rect intersects with the scrolling area of the document.
        auto bounding_rect = client_rect_of_text_row(host, text_row, viewport_mapping()).translated(m_scroll_offset);
        return bounding_rect.intersects(*m_scrolling_area);
    }

private:
    // OPTIMIZATION: Preparing the mapping brings the paint properties up to date, which a frame whose pending images
    //               and text boxes all drop out before their rects are read does not need, so it is prepared at first
    //               use. A frame that paints prepares them anyway, and the preparation done here stays current for it.
    Layout::RustFFI::FfiViewportMapping const& viewport_mapping() const
    {
        if (!m_viewport_mapping.has_value())
            m_viewport_mapping = Painting::viewport_mapping(*m_document);
        return m_viewport_mapping.value();
    }

    GC::Ref<DOM::Document> m_document;
    Layout::ForcedReadScope m_read;
    Layout::Viewport const* m_viewport { nullptr };
    Optional<CSSPixelRect> m_scrolling_area;
    CSSPixelPoint m_scroll_offset;
    mutable Optional<Layout::RustFFI::FfiViewportMapping> m_viewport_mapping;
};

struct PaintedContent {
    bool has_non_default_content { false };
    bool has_contentful_content { false };
};

// NB: This finds whether the document has an element that is both paintable and contentful, and whether it paints
//     anything other than the default background, from the boxes it has after layout. Only boxes are looked at, so
//     elements that are not being rendered are skipped, and a box with an opacity of zero hides its whole subtree.
static PaintedContent find_painted_content(PaintableChecker const& checker, PaintedContent const& already_found)
{
    PaintedContent result = already_found;

    auto const* viewport = checker.viewport();
    if (!viewport)
        return result;

    // OPTIMIZATION: This runs every frame until first contentful paint is reported, which a document with nothing that
    //               can be contentful never does, so its boxes are not walked.
    if (result.has_non_default_content && !Layout::RustFFI::layout_rows_may_be_contentful(viewport->document_host(), &checker.read()))
        return result;

    viewport->for_each_in_inclusive_subtree([&](Layout::Node const& node) {
        if (auto const* node_with_style = as_if<Layout::NodeWithStyle>(node); node_with_style && node_with_style->opacity() <= 0)
            return TraversalDecision::SkipChildrenAndContinue;

        if (!result.has_non_default_content && paints_non_default_content(node) && checker.is_paintable(node, PaintableChecker::CheckAncestorOpacity::No))
            result.has_non_default_content = true;

        if (is_contentful(node) && checker.is_paintable(node, PaintableChecker::CheckAncestorOpacity::No)) {
            result.has_non_default_content = true;
            result.has_contentful_content = true;
            return TraversalDecision::Break;
        }

        // NB: The rendered descendants of an svg element make the svg element contentful, so they are not looked
        //     at by themselves.
        if (node.kind() == Layout::RustFFI::NodeKind::SVGSVGBox)
            return TraversalDecision::SkipChildrenAndContinue;

        return TraversalDecision::Continue;
    });

    return result;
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

// NB: Generated text has no DOM node, so its rendered text is looked at instead.
static Utf16String rendered_text_of_row(Layout::RustFFI::DocumentHost* host, Compositing::RustFFI::NodeSlotId text_row)
{
    Utf16String text;
    Layout::RustFFI::layout_script_rendered_text(host, text_row, &text, [](void* context, Layout::RustFFI::FfiRenderedTextView view) {
        *static_cast<Utf16String*>(context) = Utf16String::from_utf16({ reinterpret_cast<char16_t const*>(view.text), view.length_in_code_units });
    });
    return text;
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

    PaintableChecker checker { document };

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

    // 5. For each record in doc's images pending rendering list:
    state.images_pending_rendering.remove_all_matching([&](PendingImageRecord& record) {
        // AD-HOC: An image whose element left the document is never painted.
        if (!record.element->is_connected() || &record.element->document() != &document)
            return true;

        // 1. If record's request is available and ready to be painted, then run the following steps:
        // NB: The request is available, as the record was made once it was. The image is ready to be painted once its
        //     element is paintable.
        auto const* layout_node = record.element->layout_node(checker.read());
        if (!layout_node || !checker.is_paintable(*layout_node, PaintableChecker::CheckAncestorOpacity::Yes))
            return false;

        // 1. Append record to paintedImages.
        painted_images.append(record);

        // 2. Remove record from doc's images pending rendering list.
        return true;
    });

    // NB: The text layout nodes the layout node arena noted since the last frame join the ones that were not paintable
    //     yet. The arena hands each one out once, so a slot is in the list twice only if it was pending already.
    auto& text_boxes = state.text_boxes_pending_first_paint;
    if (may_have_noted_text_boxes) {
        auto pending_count = text_boxes.size();
        Layout::RustFFI::layout_take_text_rows_for_first_paint(host, &checker.read(), &text_boxes, [](void* context, Compositing::RustFFI::NodeSlotId slot) {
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

    // NB: This is when the user agent paints a Text node for the first time.
    text_boxes.remove_all_matching([&](Compositing::RustFFI::NodeSlotId slot) {
        // NB: A text node whose layout node is gone has its new layout node noted once it gets one.
        if (!Layout::RustFFI::render_state_node_is_live(host, &checker.read(), slot))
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

        if (!checker.text_row_is_paintable(host, slot)) {
            // OPTIMIZATION: Text that is all white space and paints nothing, often in a box without fragments, is not
            //               looked at again until its data changes to something else.
            if (text)
                return !is_non_empty(text->data().utf16_view());
            auto rendered_text = rendered_text_of_row(host, slot);
            return !is_non_empty(rendered_text.utf16_view());
        }

        // https://w3c.github.io/paint-timing/#sec-modifications-dom
        // When the user agent paints a Text node text for the first time, it should execute the following steps:
        // FIXME: - If text will not be painted due to the font face being in its font block period, then return.

        // - Let element be the Element which determines the containing block of text.
        // NB: The element was found above.

        // - Append text to element's set of owned text nodes.
        // NB: The set of owned text nodes is only read for the elements that are appended to paintedTextNodes below,
        //     in this frame, so only their text nodes are kept.
        painted_text_nodes.ensure(*element).append(slot);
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
        // NB: The boxes are looked at once for both first paint and first contentful paint, and not at all once both
        //     have been reported.
        PaintedContent already_found {
            .has_non_default_content = reported_paints.contains(first_paint_name()),
            .has_contentful_content = reported_paints.contains(first_contentful_paint_name()),
        };
        auto painted_content = already_found.has_non_default_content && already_found.has_contentful_content
            ? already_found
            : find_painted_content(checker, already_found);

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
        auto width = image_data->intrinsic_width();
        auto height = image_data->intrinsic_height();
        if (width.has_value() && height.has_value())
            info.natural_size = CSSPixelSize { *width, *height };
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
