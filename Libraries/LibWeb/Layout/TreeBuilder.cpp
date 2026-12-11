/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Aziz B. Yesilyurt <abyesilyurt@gmail.com>
 * Copyright (c) 2025, Manuel Zahariev <manuel@duck.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/Enums.h>
#include <LibWeb/CSS/PseudoElement.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleValues/ContentStyleValue.h>
#include <LibWeb/CSS/StyleValues/ImageSetStyleValue.h>
#include <LibWeb/CSS/StyleValues/ImageStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/TreeBuilder.h>
#include <LibWeb/Layout/TreeBuilderRustFFI.h>
#include <LibWeb/Painting/BoxViews.h>

namespace Web::Layout {

// Gives an image box the image of generated content it shows, which the box owns, and answers whether the image is
// already there.
static bool attach_owned_image_provider(NodeWithStyle& image_box, CSS::AbstractImageStyleValue& image)
{
    auto& document = image_box.document();
    image.load_any_resources(document);
    // The image is the one entry of a client set of the document's CSS image resources.
    u64 resource_id = 0;
    if (auto const* image_style_value = image.selected_image_style_value())
        resource_id = image_style_value->resource_for_client(document);
    // NB: The natural size of an option of an image-set() is that of its image at the option's resolution.
    double resolution = 0;
    if (auto const* image_set = as_if<CSS::ImageSetStyleValue>(image))
        resolution = image_set->selected_resolution();
    bool image_was_available = RustFFI::layout_attach_generated_image(image_box.document_host(), Node::slot_id(&image_box), &document, &document.css_image_resources(), resource_id, resolution);
    if (image_was_available)
        RustFFI::render_state_set_needs_layout_update(image_box.document_host(), Node::slot_id(&image_box));
    return image_was_available;
}

static RefPtr<CSS::AbstractImageStyleValue const> content_replacement_image(CSS::StyleValue const& content)
{
    if (!content.is_content())
        return nullptr;
    auto const& items = content.as_content().content().values();
    if (items.size() != 1 || !items.first()->is_abstract_image())
        return nullptr;
    return &items.first()->as_abstract_image();
}

// The image box the build stamped for an element or pseudo-element whose content is a single image owns the provider
// of that image.
static bool attach_content_replacement_image(NodeWithStyle& image_box)
{
    auto replacement_image = content_replacement_image(image_box.style_group<CSS::ComputedValues::ContentValues>().computed_content_value());
    VERIFY(replacement_image);
    return attach_owned_image_provider(image_box, const_cast<CSS::AbstractImageStyleValue&>(*replacement_image));
}

static CSS::PseudoElement css_pseudo_element(RustFFI::FfiPseudoElement pseudo_element)
{
    switch (pseudo_element) {
    case RustFFI::FfiPseudoElement::Before:
        return CSS::PseudoElement::Before;
    case RustFFI::FfiPseudoElement::After:
        return CSS::PseudoElement::After;
    case RustFFI::FfiPseudoElement::Marker:
        return CSS::PseudoElement::Marker;
    case RustFFI::FfiPseudoElement::Backdrop:
        return CSS::PseudoElement::Backdrop;
    case RustFFI::FfiPseudoElement::None:
        VERIFY_NOT_REACHED();
    }
    VERIFY_NOT_REACHED();
}

static void attach_owed_style_images(NodeWithStyle& node, RustFFI::FfiStyleImageFacts images)
{
    node.attach_style_resources(CSS::StyleRecordID { images.style_record }, images.holds_image_values ? Painting::StyleHoldsImageValues::Yes : Painting::StyleHoldsImageValues::No);
}

bool attach_owed_style_resources(Layout::BegunRead const& read, DOM::Document& document, Compositing::RustFFI::NodeSlotId slot, bool owns_content_replacement_image, RustFFI::FfiStyleImageFacts images)
{
    auto* layout_node = static_cast<Node*>(RustFFI::render_state_node_shell_if_live(document.layout_node_arena().host(), &read, slot));
    VERIFY(layout_node);
    // A node that left the tree since the build stamped its box owes the box nothing, and the box goes with the next
    // build.
    if (!layout_node->is_anonymous() && !layout_node->dom_node())
        return false;
    // A box that replaces its element's contents with a single image owns the provider that answers for it. The image
    // is named by the same style record the box was stamped from, and it loads before the resources the rest of that
    // style asks for.
    bool image_was_available = false;
    if (owns_content_replacement_image)
        image_was_available = attach_content_replacement_image(as<NodeWithStyle>(*layout_node));
    attach_owed_style_images(as<NodeWithStyle>(*layout_node), images);
    return image_was_available;
}

bool attach_owed_generated_image(Layout::BegunRead const& read, DOM::Document& document, Compositing::RustFFI::NodeSlotId slot, u32 element_style_node, RustFFI::FfiPseudoElement ffi_pseudo, RustFFI::FfiGeneratedImage generated_image, RustFFI::FfiStyleImageFacts images)
{
    // A generator that went away since the build made its pseudo-element's boxes names no image any more, and the boxes
    // go away with it.
    auto element = document.style_computer().element_for_style_node(CSS::StyleNodeID { element_style_node });
    if (!element)
        return false;
    auto& arena = document.layout_node_arena();
    auto& image_box = as<NodeWithStyle>(*static_cast<Node*>(RustFFI::render_state_node_shell_if_live(arena.host(), &read, slot)));
    auto image = [&] -> NonnullRefPtr<CSS::AbstractImageStyleValue const> {
        if (generated_image.kind == RustFFI::FfiGeneratedImageKind::ListStyleImage) {
            auto& marker = as<NodeWithStyle>(*static_cast<Node*>(RustFFI::render_state_node_shell_if_live(arena.host(), &read, generated_image.marker)));
            return *marker.list_style_image();
        }
        auto const* groups = DOM::AbstractElement { *element, css_pseudo_element(ffi_pseudo) }.style_record_groups();
        VERIFY(groups);
        auto content = CSS::style_record_group<CSS::ComputedValues::ContentValues>(groups).computed_content_value();
        return content->as_content().content().values()[generated_image.content_index]->as_abstract_image();
    }();
    bool image_was_available = attach_owned_image_provider(image_box, const_cast<CSS::AbstractImageStyleValue&>(*image));
    attach_owed_style_images(image_box, images);
    return image_was_available;
}

}
