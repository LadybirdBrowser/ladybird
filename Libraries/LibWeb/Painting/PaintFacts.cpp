/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/StyleValues/AbstractImageStyleValue.h>
#include <LibWeb/CSS/StyleValues/ImageSetStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/ImageBitmapRenderingContext.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWeb/SVG/SVGImageElement.h>

namespace Web::Painting {

// The facts read off an element are queued for the box bound to it, which the render state finds as it applies them. A
// node the style mirror has not named, or one of a document with no boxes, has no box.
template<typename Queue>
static void queue_element_paint_facts(DOM::Element const& element, Queue queue)
{
    auto identity = DOM::NodeIdentity::of(element);
    auto* arena = element.document().layout_node_arena_if_created();
    if (identity && arena)
        queue(arena->host(), identity.style_node().value());
}

static void queue_form_control_paint_facts(HTML::HTMLInputElement const& input)
{
    Layout::RustFFI::FfiFormControlPaintFacts facts {
        .enabled = input.enabled(),
        .checked = input.checked(),
        .indeterminate = input.indeterminate(),
        .being_activated = input.is_being_activated(),
    };
    queue_element_paint_facts(input, [&](auto* host, u32 element) {
        Layout::RustFFI::render_state_set_form_control_paint_facts(host, element, facts);
    });
}

void push_form_control_paint_facts(HTML::HTMLInputElement& input)
{
    using enum HTML::HTMLInputElement::TypeAttributeState;
    if (input.has_layout_box() && first_is_one_of(input.type_state(), Checkbox, RadioButton))
        queue_form_control_paint_facts(input);
}

static void queue_canvas_paint_facts(HTML::HTMLCanvasElement const& canvas)
{
    // NB: The output bitmap of an ImageBitmapRenderingContext is painted as the image of the canvas.
    if (auto const* bitmap_renderer = canvas.canvas_bitmap_renderer_context()) {
        Layout::RustFFI::FfiReplacedImagePaintFacts image_facts {};
        image_facts.natural.width = CSSPixels(canvas.width());
        image_facts.natural.height = CSSPixels(canvas.height());
        if (auto const* frame = bitmap_renderer->frame()) {
            image_facts.content.kind = Layout::RustFFI::FfiImageContentKind::Raster;
            image_facts.content.frame = frame;
        }
        queue_element_paint_facts(canvas, [&](auto* host, u32 element) {
            Layout::RustFFI::render_state_set_element_image_paint_facts(host, element, image_facts);
        });
        return;
    }

    Layout::RustFFI::FfiCanvasPaintFacts facts {};
    if (auto content_size = canvas.canvas_surface_content_size(); content_size.has_value()) {
        facts.has_content = true;
        facts.content_width = content_size->width();
        facts.content_height = content_size->height();
        facts.canvas_id = canvas.canvas_id().value().value();
    }
    // Where the facts changed, the canvas's paint cache goes with them.
    queue_element_paint_facts(canvas, [&](auto* host, u32 element) {
        Layout::RustFFI::render_state_set_canvas_paint_facts(host, element, facts);
    });
}

void push_canvas_paint_facts(HTML::HTMLCanvasElement const& canvas)
{
    if (canvas.has_layout_box())
        queue_canvas_paint_facts(canvas);
}

static Optional<u64> composited_context_id_for_navigable_container(HTML::NavigableContainer const& navigable_container)
{
    auto content_navigable = navigable_container.content_navigable();
    if (!content_navigable || content_navigable->has_been_destroyed())
        return {};
    Optional<Web::CompositorContextId> context_id;
    if (auto const* remote_navigable = as_if<HTML::RemoteNavigable>(*content_navigable)) {
        // The content is composited by the process hosting it.
        context_id = remote_navigable->compositor_context_id();
    } else {
        auto const& local_navigable = as<HTML::LocalNavigable>(*content_navigable);
        if (local_navigable.has_compositor_context()) {
            auto const* hosted_document = navigable_container.content_document_without_origin_check();
            if (!hosted_document || !hosted_document->is_render_blocked())
                context_id = local_navigable.compositor_context().id();
        }
    }
    if (!context_id.has_value())
        return {};
    return context_id->value();
}

bool reconcile_navigable_container_paint_facts(Layout::BegunRead const& read, DOM::Document const& document)
{
    bool has_composited_context = false;
    for (auto const* navigable_container : HTML::NavigableContainer::all_instances()) {
        if (&navigable_container->document() != &document)
            continue;
        auto const* layout_node = navigable_container->layout_node(read);
        if (!layout_node || !is_navigable_container_viewport_paintable(*layout_node))
            continue;
        Layout::RustFFI::FfiNavigableContainerPaintFacts facts {};
        if (auto context_id = composited_context_id_for_navigable_container(*navigable_container); context_id.has_value()) {
            facts.has_composited_context = true;
            facts.composited_context_id = *context_id;
            has_composited_context = true;
        }
        // Where the facts changed, the container's paint cache goes with them.
        Layout::RustFFI::render_state_set_navigable_container_paint_facts(layout_node->document_host(), Layout::Node::slot_id(layout_node), facts);
    }
    return has_composited_context;
}

static Layout::RustFFI::FfiNaturalSize natural_size_facts(CSS::SizeWithAspectRatio const& natural_size)
{
    Layout::RustFFI::FfiNaturalSize natural {};
    natural.width = natural_size.width;
    natural.height = natural_size.height;
    if (natural_size.aspect_ratio.has_value()) {
        natural.has_aspect_ratio = true;
        natural.aspect_ratio_numerator = natural_size.aspect_ratio->numerator();
        natural.aspect_ratio_denominator = natural_size.aspect_ratio->denominator();
    }
    return natural;
}

static Layout::RustFFI::FfiImageContent image_content_facts(GC::Ptr<HTML::DecodedImageData> decoded_image_data, Optional<Gfx::DecodedImageFrame>& current_frame_storage)
{
    Layout::RustFFI::FfiImageContent content {};
    if (!decoded_image_data)
        return content;
    if (decoded_image_data->is_vector()) {
        content.kind = Layout::RustFFI::FfiImageContentKind::Vector;
        content.vector_content_identity = decoded_image_data->vector_content_identity();
        content.vector_has_active_view_box = decoded_image_data->has_active_view_box();
        return content;
    }
    content.kind = Layout::RustFFI::FfiImageContentKind::Raster;
    current_frame_storage = decoded_image_data->current_frame();
    if (current_frame_storage.has_value())
        content.frame = &current_frame_storage.value();
    return content;
}

static Layout::RustFFI::FfiLayerImagePaintFacts layer_image_paint_facts_for(CSS::AbstractImageStyleValue const& image, GC::Ptr<HTML::DecodedImageData> decoded_image_data, Optional<Gfx::DecodedImageFrame>& current_frame_storage)
{
    Layout::RustFFI::FfiLayerImagePaintFacts facts {};
    facts.is_paintable = image.is_paintable(decoded_image_data);
    facts.content = image_content_facts(decoded_image_data, current_frame_storage);
    if (decoded_image_data) {
        facts.natural = natural_size_facts(image.natural_size(*decoded_image_data));
        facts.single_pixel_color = decoded_image_data->color_if_single_pixel_bitmap();
    }
    if (auto const* image_set = as_if<CSS::ImageSetStyleValue>(image)) {
        if (auto selected_option_index = image_set->selected_option_index(); selected_option_index.has_value()) {
            facts.has_image_set_selected_option = true;
            facts.image_set_selected_option_index = *selected_option_index;
        }
    }
    return facts;
}

// NB: This reads the images the node's observers hold rather than its style: it also runs as an image decodes beside a
//     frame in flight, which may have swept the record the node's style points to.
static void push_layer_image_paint_facts_onto(Layout::NodeWithStyle const& layout_node)
{
    auto const* observers = layout_node.image_observers();
    if (!observers)
        return;
    Vector<Layout::RustFFI::FfiLayerImagePaintFactsEntry> entries;
    Vector<Optional<Gfx::DecodedImageFrame>> current_frames;
    current_frames.ensure_capacity(observers->background_images.size() + observers->mask_images.size() + 2);
    using StyleImageList = Layout::NodeWithStyle::StyleImageList;
    auto append_entry = [&](Layout::RustFFI::FfiLayerImageList list, size_t computed_index, CSS::AbstractImageStyleValue const* image, StyleImageList style_image_list) {
        if (!image)
            return;
        current_frames.append({});
        entries.append({
            .list = list,
            .computed_index = static_cast<u32>(computed_index),
            .facts = layer_image_paint_facts_for(*image, observers->image_data_of(style_image_list, computed_index), current_frames.last()),
        });
    };
    for (size_t layer_index = 0; layer_index < observers->background_images.size(); ++layer_index)
        append_entry(Layout::RustFFI::FfiLayerImageList::Background, layer_index, observers->background_images[layer_index].ptr(), StyleImageList::Background);
    for (size_t layer_index = 0; layer_index < observers->mask_images.size(); ++layer_index)
        append_entry(Layout::RustFFI::FfiLayerImageList::Mask, layer_index, observers->mask_images[layer_index].ptr(), StyleImageList::Mask);
    append_entry(Layout::RustFFI::FfiLayerImageList::BorderImageSource, 0, observers->border_image_source_value.ptr(), StyleImageList::BorderImageSource);
    append_entry(Layout::RustFFI::FfiLayerImageList::MaskBorderSource, 0, observers->mask_border_source_value.ptr(), StyleImageList::MaskBorderSource);
    Layout::RustFFI::render_state_set_layer_image_paint_facts(layout_node.document_host(), Layout::Node::slot_id(&layout_node), entries.data(), entries.size());
}

// Hands `queue` the facts of the image `image` that a box shows, fitted into its rectangle as `preserve_aspect_ratio`
// says, which live as long as the call.
template<typename Queue>
static void with_replaced_image_paint_facts(HTML::ShownImage const& image, SVG::PreserveAspectRatio preserve_aspect_ratio, Queue queue)
{
    Optional<Gfx::DecodedImageFrame> current_frame;
    Layout::RustFFI::FfiReplacedImagePaintFacts facts {
        .natural = natural_size_facts(image.natural_size),
        .content = image_content_facts(image.data, current_frame),
        .preserve_aspect_ratio_align = static_cast<u8>(to_underlying(preserve_aspect_ratio.align)),
        .preserve_aspect_ratio_meet_or_slice = static_cast<u8>(to_underlying(preserve_aspect_ratio.meet_or_slice)),
    };
    queue(facts);
}

// How the image `element` shows is fitted into the rectangle it's drawn in, which only an SVG image element lets authors
// change.
static SVG::PreserveAspectRatio preserve_aspect_ratio_of(DOM::Element const& element)
{
    if (auto const* image = as_if<SVG::SVGImageElement>(element))
        return image->preserve_aspect_ratio();
    return {};
}

static void queue_video_paint_facts(HTML::HTMLVideoElement const& element)
{
    // An element that shows another element's frames paints whatever that element would.
    auto const& video_element = element.visual_source() ? *element.visual_source() : element;

    // https://w3c.github.io/picture-in-picture/#pip
    // It is RECOMMENDED that video frames are not rendered in the page and in the Picture-in-Picture window at the
    // same time but if they are, they MUST be kept in sync.
    auto representation = element.is_picture_in_picture_element()
        ? HTML::HTMLVideoElement::Representation::TransparentBlack
        : video_element.current_representation();

    Layout::RustFFI::FfiVideoPaintFacts facts {};
    switch (representation) {
    case HTML::HTMLVideoElement::Representation::FirstVideoFrame:
    case HTML::HTMLVideoElement::Representation::VideoFrame: {
        facts.representation = Layout::RustFFI::FfiVideoRepresentation::VideoFrame;
        auto sink_handle = video_element.video_sink_handle();
        if (sink_handle.has_value() && video_element.natural_media_size().has_value()) {
            facts.has_video_frame = true;
            auto src_size = video_element.natural_media_size()->to_type<int>();
            facts.video_src_width = src_size.width();
            facts.video_src_height = src_size.height();
            facts.video_sink_handle = sink_handle->value();
        }
        break;
    }
    case HTML::HTMLVideoElement::Representation::PosterFrame:
        facts.representation = Layout::RustFFI::FfiVideoRepresentation::PosterFrame;
        if (auto const& poster_frame = video_element.poster_frame(); poster_frame.has_value())
            facts.poster_frame = &poster_frame.value();
        break;
    case HTML::HTMLVideoElement::Representation::TransparentBlack:
        facts.representation = Layout::RustFFI::FfiVideoRepresentation::TransparentBlack;
        break;
    }
    queue_element_paint_facts(element, [&](auto* host, u32 style_node) {
        Layout::RustFFI::render_state_set_video_paint_facts(host, style_node, facts);
    });
}

static bool paints_replaced_image_from_facts(Layout::Node const& layout_node)
{
    return layout_node.kind() == Layout::RustFFI::NodeKind::ImageBox || layout_node.kind() == Layout::RustFFI::NodeKind::SVGImageBox;
}

static void queue_box_image_paint_facts(Layout::Node const& layout_node)
{
    Optional<HTML::ShownImage> image;
    SVG::PreserveAspectRatio preserve_aspect_ratio;
    if (layout_node.kind() == Layout::RustFFI::NodeKind::ImageBox) {
        image = static_cast<Layout::Box const&>(layout_node).shown_image();
    } else if (auto const* element = as_if<SVG::SVGImageElement>(layout_node.dom_node())) {
        image = HTML::shown_image_of(*element);
        preserve_aspect_ratio = element->preserve_aspect_ratio();
    }
    if (!image.has_value())
        return;
    with_replaced_image_paint_facts(*image, preserve_aspect_ratio, [&](auto const& facts) {
        Layout::RustFFI::render_state_set_replaced_image_paint_facts(layout_node.document_host(), Layout::Node::slot_id(&layout_node), facts);
    });
}

void push_layer_image_paint_facts(Layout::NodeWithStyle& layout_node)
{
    push_layer_image_paint_facts_onto(layout_node);
    mark_box(layout_node, repaint_marks(InvalidateDisplayList::PaintCommands));
}

void push_replaced_image_paint_facts(Layout::Node& layout_node)
{
    if (!paints_replaced_image_from_facts(layout_node))
        return;
    queue_box_image_paint_facts(layout_node);
    request_document_repaint(layout_node.document(), InvalidateDisplayList::PaintCommands);
}

void push_replaced_image_paint_facts(DOM::Element const& element)
{
    if (!element.has_layout_box())
        return;
    auto image = HTML::shown_image_of(element);
    VERIFY(image.has_value());
    with_replaced_image_paint_facts(*image, preserve_aspect_ratio_of(element), [&](auto const& facts) {
        queue_element_paint_facts(element, [&](auto* host, u32 style_node) {
            Layout::RustFFI::render_state_set_element_image_paint_facts(host, style_node, facts);
        });
    });
    request_document_repaint(element.document(), InvalidateDisplayList::PaintCommands);
}

void push_video_paint_facts(HTML::HTMLVideoElement const& video_element)
{
    video_element.for_each_visual_clone([](HTML::HTMLVideoElement& clone) {
        push_video_paint_facts(clone);
    });
    if (!video_element.has_layout_box())
        return;
    queue_video_paint_facts(video_element);
    request_document_repaint(video_element.document(), InvalidateDisplayList::PaintCommands);
}

void push_paint_facts_after_style_attach(Layout::NodeWithStyle& layout_node, StyleHoldsImageValues style_holds_image_values)
{
    // NB: An image with no map has no image map areas to write: a row starts out with no areas, and when an image loses
    //     its map, the document's publication pass clears what its row had.
    if (auto* image_element = as_if<HTML::HTMLImageElement>(layout_node.dom_node()); image_element && image_element->has_attribute(HTML::AttributeNames::usemap))
        DOM::RustFFI::rust_html_publish_associated_image_map_areas(layout_node.document_host(), Layout::Node::slot_id(&layout_node), image_element);
    if (style_holds_image_values == StyleHoldsImageValues::Yes)
        push_layer_image_paint_facts_onto(layout_node);
    else
        Layout::RustFFI::render_state_set_layer_image_paint_facts(layout_node.document_host(), Layout::Node::slot_id(&layout_node), nullptr, 0);
    // NB: A box a layout built beside the removal of its element has no DOM node left to take facts from. It paints from
    //     its style until the removal takes it away.
    // NB: kind_takes_paint_facts_from_element() in Rust/src/layout/node_facts.rs lists the kinds this switch takes
    //     facts for, and the two must stay in sync.
    auto* dom_node = layout_node.dom_node();
    switch (layout_node.kind()) {
    case Layout::RustFFI::NodeKind::CheckBox:
    case Layout::RustFFI::NodeKind::RadioButton:
        if (dom_node)
            queue_form_control_paint_facts(as<HTML::HTMLInputElement>(*dom_node));
        break;
    case Layout::RustFFI::NodeKind::CanvasBox:
        if (dom_node)
            queue_canvas_paint_facts(as<HTML::HTMLCanvasElement>(*dom_node));
        break;
    case Layout::RustFFI::NodeKind::ImageBox:
    case Layout::RustFFI::NodeKind::SVGImageBox:
        queue_box_image_paint_facts(layout_node);
        request_document_repaint(layout_node.document(), InvalidateDisplayList::PaintCommands);
        break;
    case Layout::RustFFI::NodeKind::VideoBox:
        if (!dom_node)
            break;
        queue_video_paint_facts(as<HTML::HTMLVideoElement>(*dom_node));
        request_document_repaint(layout_node.document(), InvalidateDisplayList::PaintCommands);
        break;
    default:
        break;
    }
}

}
