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
#include <LibWeb/CSS/StyleValues/ImageStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/TreeBuilder.h>
#include <LibWeb/Layout/TreeBuilderRustFFI.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>

namespace Web::Layout {

extern "C" {
u64 web_rust_css_image_resources_create_client_set(GC::ForeignCell&, void* owner, void (*handler)(void*, u32, HTML::DecodedImageData*, u8 const*, size_t, u8), u64 previous, u64 const* ids, size_t count, size_t paint_timing_count, HTML::DecodedImageData** image_data);
void web_rust_css_image_resources_drop_client_set(GC::ForeignCell&, u64);
}

// The provider of the image of generated content that an image box shows, which the box owns.
class GeneratedContentImageProvider final {
public:
    AK_ALLOC_WITH_KMALLOC;

    ~GeneratedContentImageProvider()
    {
        drop_client_set();
    }

    void layout_node_was_detached() const
    {
        drop_client_set();
        m_layout_node = nullptr;
    }

    static NonnullOwnPtr<GeneratedContentImageProvider> create(DOM::Document& document, NonnullRefPtr<CSS::AbstractImageStyleValue> image)
    {
        return adopt_own(*new GeneratedContentImageProvider(document, move(image)));
    }

    void set_layout_node(Layout::Node& layout_node)
    {
        m_layout_node = layout_node;
        publish_natural_size();
    }

    GC::Ptr<HTML::DecodedImageData> decoded_image_data() const
    {
        return m_image_data.ptr();
    }

    CSS::SizeWithAspectRatio natural_size() const
    {
        auto decoded_image_data = this->decoded_image_data();
        if (!decoded_image_data)
            return {};
        return m_image->natural_size(*decoded_image_data);
    }

private:
    GeneratedContentImageProvider(DOM::Document& document, NonnullRefPtr<CSS::AbstractImageStyleValue> image)
        : m_image(move(image))
    {
        // The provider's image is the one entry of a client set of the document's CSS image resources.
        auto const* image_style_value = m_image->selected_image_style_value();
        if (!image_style_value)
            return;
        auto id = image_style_value->resource_for_client(document);
        auto& resources = document.css_image_resources();
        HTML::DecodedImageData* image_data = nullptr;
        m_css_image_resources = resources;
        m_client_set = web_rust_css_image_resources_create_client_set(resources, this, image_did_update, 0, &id, 1, 0, &image_data);
        m_image_data = image_data;
    }

    static void image_did_update(void* owner, u32, HTML::DecodedImageData* image_data, u8 const*, size_t, u8)
    {
        auto const& provider = *static_cast<GeneratedContentImageProvider const*>(owner);
        provider.m_image_data = image_data;
        if (!provider.m_layout_node)
            return;
        provider.publish_natural_size();
        Painting::push_replaced_image_paint_facts(*provider.m_layout_node);
        RustFFI::render_state_set_needs_layout_update(provider.m_layout_node->document_host(), Node::slot_id(provider.m_layout_node.ptr()));
    }

    void drop_client_set() const
    {
        m_image_data = nullptr;
        // The document holds the resources. The provider only loses them when the document is collected, which
        // collects the client sets that are left along with the resources.
        if (auto resources = m_css_image_resources.ptr())
            web_rust_css_image_resources_drop_client_set(*resources, exchange(m_client_set, 0));
    }

    // The box's replaced content facts are derived from the natural size of the image it shows, which the provider
    // publishes to the box's row as it is handed over and as its image loads: zero while the image is not available.
    void publish_natural_size() const
    {
        auto natural_size = decoded_image_data() ? this->natural_size() : CSS::SizeWithAspectRatio { 0, 0, {} };
        RustFFI::FfiNaturalSize published {};
        published.width = natural_size.width;
        published.height = natural_size.height;
        if (natural_size.aspect_ratio.has_value()) {
            published.has_aspect_ratio = true;
            published.aspect_ratio_numerator = natural_size.aspect_ratio->numerator();
            published.aspect_ratio_denominator = natural_size.aspect_ratio->denominator();
        }
        RustFFI::render_state_set_owned_image_natural_size(m_layout_node->document_host(), Node::slot_id(m_layout_node.ptr()), published);
    }

    mutable WeakPtr<Layout::Node> m_layout_node;
    NonnullRefPtr<CSS::AbstractImageStyleValue> m_image;
    // NB: The request of the resource keeps the image data alive while the client set is registered.
    mutable GC::Weak<HTML::DecodedImageData> m_image_data;
    GC::Weak<GC::ForeignCell> m_css_image_resources;
    mutable u64 m_client_set { 0 };
};

// Gives an image box the provider of the image it shows, which the box owns.
static void attach_owned_image_provider(Box& image_box, CSS::AbstractImageStyleValue& image)
{
    auto& document = image_box.document();
    image.load_any_resources(document);
    auto image_provider = GeneratedContentImageProvider::create(document, image);
    auto& image_provider_ref = *image_provider;
    // The provider belongs to the layout arena's host tables, which delete it with the box's row.
    RustFFI::document_host_set_owned_image_provider(image_box.document_host(), Node::slot_id(&image_box), image_provider.leak_ptr());
    image_provider_ref.set_layout_node(image_box);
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
static void attach_content_replacement_image(Box& image_box)
{
    auto replacement_image = content_replacement_image(image_box.style_group<CSS::ComputedValues::ContentValues>().computed_content_value());
    VERIFY(replacement_image);
    attach_owned_image_provider(image_box, const_cast<CSS::AbstractImageStyleValue&>(*replacement_image));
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
    if (owns_content_replacement_image) {
        auto& image_box = as<Box>(*layout_node);
        attach_content_replacement_image(image_box);
        image_was_available = image_box.shown_image()->data != nullptr;
        if (image_was_available)
            RustFFI::render_state_set_needs_layout_update(image_box.document_host(), Node::slot_id(&image_box));
    }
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
    auto& image_box = as<Box>(*static_cast<Node*>(RustFFI::render_state_node_shell_if_live(arena.host(), &read, slot)));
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
    attach_owned_image_provider(image_box, const_cast<CSS::AbstractImageStyleValue&>(*image));
    bool image_was_available = image_box.shown_image()->data != nullptr;
    if (image_was_available)
        RustFFI::render_state_set_needs_layout_update(image_box.document_host(), Node::slot_id(&image_box));
    attach_owed_style_images(image_box, images);
    return image_was_available;
}

HTML::ShownImage generated_content_shown_image(void const* provider)
{
    auto const& image_provider = *static_cast<GeneratedContentImageProvider const*>(provider);
    return { image_provider.decoded_image_data(), image_provider.natural_size() };
}

}

extern "C" WEB_API void ladybird_layout_owned_image_provider_destroy(void* image_provider)
{
    delete static_cast<Web::Layout::GeneratedContentImageProvider*>(image_provider);
}

extern "C" WEB_API void ladybird_layout_owned_image_provider_notify_detach(void* image_provider)
{
    static_cast<Web::Layout::GeneratedContentImageProvider*>(image_provider)->layout_node_was_detached();
}
