/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/InstalledStyle.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/DOM/CommitMessages.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Painting/ScrollSnap.h>
#include <LibWeb/SVG/FragmentIdentifier.h>
#include <LibWeb/SVG/SVGClipPathElement.h>
#include <LibWeb/SVG/SVGSVGElement.h>

namespace Web::Layout {

static_assert(to_underlying(CSS::StyleGroupIndex::GridValues) == RustFFI::STYLE_GROUP_INDEX_GRID);
static_assert(to_underlying(CSS::StyleGroupIndex::ContentValues) == RustFFI::STYLE_GROUP_INDEX_CONTENT);
static_assert(to_underlying(CSS::StyleGroupIndex::AnchorValues) == RustFFI::STYLE_GROUP_INDEX_ANCHOR);
static_assert(to_underlying(CSS::StyleGroupIndex::InheritedListTableValues) == RustFFI::STYLE_GROUP_INDEX_INHERITED_LIST_TABLE);
static_assert(to_underlying(CSS::StyleGroupIndex::InheritedTextValues) == RustFFI::STYLE_GROUP_INDEX_INHERITED_TEXT);
static_assert(to_underlying(CSS::StyleGroupIndex::FontValues) == RustFFI::STYLE_GROUP_INDEX_FONT);
static_assert(to_underlying(CSS::StyleGroupIndex::SVGResetValues) == RustFFI::STYLE_GROUP_INDEX_SVG_RESET);
static_assert(to_underlying(CSS::StyleGroupIndex::BorderValues) == RustFFI::STYLE_GROUP_INDEX_BORDER);
static_assert(to_underlying(CSS::StyleGroupIndex::AlignmentValues) == RustFFI::STYLE_GROUP_INDEX_ALIGNMENT);
static_assert(to_underlying(CSS::StyleGroupIndex::SizingValues) == RustFFI::STYLE_GROUP_INDEX_SIZING);
static_assert(to_underlying(CSS::StyleGroupIndex::SurroundValues) == RustFFI::STYLE_GROUP_INDEX_SURROUND);
static_assert(to_underlying(CSS::StyleGroupIndex::BoxValues) == RustFFI::STYLE_GROUP_INDEX_BOX);

// The element a reference that a graphics element's style carries names, as the style mirror's id index can answer for
// it: the URL's decoded fragment, interned as the atom the element's id is indexed under.
// The fragment is the text after the first `#` of the URL as written, with no base-URL resolution, so
// `url(other.svg#shape)` names `#shape` in this document.
// FIXME: Complete and use the entire URL, not just the fragment.
static Optional<Utf16FlyString> svg_style_reference_fragment(Optional<CSS::URL> const& url)
{
    if (!url.has_value())
        return {};
    auto fragment_offset = Utf16View { url->url() }.find_code_unit_offset('#');
    if (!fragment_offset.has_value())
        return {};
    auto fragment = SVG::decode_fragment_identifier(url->url().substring_view(fragment_offset.value() + 1));
    if (fragment.is_empty())
        return {};
    return Utf16FlyString::from_utf16(fragment.utf16_view());
}

static Optional<CSS::URL> clip_path_url(CSS::ComputedValuesFFI::StyleRecordGroups const* record_groups)
{
    if (!record_groups)
        return {};
    return CSS::style_record_group<CSS::ComputedValues::MaskValues>(record_groups).clip_path_value();
}

static Optional<CSS::URL> mask_source_url(CSS::ComputedValuesFFI::StyleRecordGroups const* record_groups)
{
    if (!record_groups)
        return {};
    return CSS::style_record_group<CSS::ComputedValues::MaskValues>(record_groups).mask_source_url();
}

static Optional<CSS::URL> local_resource_url(DOM::Element const& element, Optional<CSS::URL> url)
{
    if (!url.has_value() || url->url().starts_with('#'))
        return url;
    auto resolved_url = element.document().encoding_parse_url(url->url());
    if (!resolved_url.has_value() || !resolved_url->equals(element.document().url(), URL::ExcludeFragment::Yes))
        return {};
    return url;
}

bool element_publishes_svg_style_references(DOM::Element const& element)
{
    return is<SVG::SVGGraphicsElement>(element) || is<SVG::SVGClipPathElement>(element) || !is<SVG::SVGElement>(element);
}

bool clip_path_is_url(CSS::InstalledStyle const& style)
{
    return clip_path_url(style.groups()).has_value();
}

bool references_svg_resource(CSS::InstalledStyle const& style)
{
    return clip_path_is_url(style) || mask_source_url(style.groups()).has_value();
}

static Optional<Utf16FlyString> css_box_mask_fragment(DOM::Element const& element)
{
    return svg_style_reference_fragment(local_resource_url(element, mask_source_url(element.style_record_groups())));
}

static Optional<Utf16FlyString> css_box_clip_path_fragment(DOM::Element const& element, Optional<CSS::PseudoElement> pseudo_element = {})
{
    return svg_style_reference_fragment(local_resource_url(element, clip_path_url(element.style_record_groups(pseudo_element))));
}

bool css_box_references_svg_resource(DOM::Element const& element, Utf16FlyString const& id)
{
    return css_box_mask_fragment(element) == id
        || css_box_clip_path_fragment(element) == id
        || css_box_clip_path_fragment(element, CSS::PseudoElement::Before) == id
        || css_box_clip_path_fragment(element, CSS::PseudoElement::After) == id;
}

// What an <svg>'s natural size is negotiated from: its width and height where they are a <length>, which layout
// resolves against the box's style, and the aspect ratio its active SVG view or viewBox gives it. Everything else an SVG
// element's attributes parse to, rust_svg_publish_attribute_facts() writes.
static RustFFI::FfiSvgViewportFacts build_svg_viewport_facts(DOM::Element& dom_node)
{
    RustFFI::FfiSvgViewportFacts facts {};
    auto const* svg_element = as_if<SVG::SVGSVGElement>(dom_node);
    if (!svg_element)
        return facts;
    auto to_ffi_length = [](Optional<CSS::Length> const& length) -> RustFFI::FfiSvgLengthValue {
        if (!length.has_value())
            return { .value = 0, .kind = RustFFI::SVG_LENGTH_KIND_NONE, .unit = 0 };
        return { .value = length->raw_value(), .kind = RustFFI::SVG_LENGTH_KIND_LENGTH, .unit = static_cast<u8>(to_underlying(length->unit())) };
    };
    facts.natural_width = to_ffi_length(svg_element->width_attribute_length());
    facts.natural_height = to_ffi_length(svg_element->height_attribute_length());
    if (auto view_box_aspect_ratio = SVG::SVGSVGElement::view_box_natural_aspect_ratio(*svg_element); view_box_aspect_ratio.has_value()) {
        facts.has_view_box_aspect_ratio = true;
        facts.view_box_aspect_ratio_numerator = view_box_aspect_ratio->numerator();
        facts.view_box_aspect_ratio_denominator = view_box_aspect_ratio->denominator();
    }
    if (auto active_view_box = svg_element->active_view_box(); active_view_box.has_value()) {
        facts.has_active_view_box = true;
        facts.active_view_box = *active_view_box;
    }
    return facts;
}

// The publication is keyed by the element's style node rather than by a row, because an element that draws nothing
// itself has no row at all, while a mask, a clip or a pattern has one row per referencing element.
void publish_svg_attribute_facts(DOM::Element& element)
{
    VERIFY(element.style_node_id() != 0);
    auto facts = build_svg_viewport_facts(element);
    RustFFI::rust_svg_publish_attribute_facts(element.document().layout_node_arena().host(), &element, &facts);
}

bool publish_svg_style_references(DOM::Element& element, CSS::InstalledStyle const& old_style)
{
    VERIFY(element.style_node_id() != 0);
    auto* host = element.document().layout_node_arena().host();
    if (is<SVG::SVGElement>(element))
        return RustFFI::rust_svg_publish_style_references(host, &element, old_style.groups());

    auto register_reference = [&](Optional<Utf16FlyString> const& fragment) -> CSS::StyleAtomID {
        if (!fragment.has_value())
            return {};
        element.document().register_css_box_svg_resource_referrer(*fragment, element);
        return element.document().style_computer().style_engine().intern_atom(*fragment);
    };
    auto mask = register_reference(css_box_mask_fragment(element));
    auto clip = register_reference(css_box_clip_path_fragment(element));
    RustFFI::render_state_set_svg_style_references(host, element.style_node_id().value(), mask.value(), clip.value(), 0, 0);

    auto const* old_groups = old_style.groups();
    if (!old_groups)
        return false;
    auto const* new_groups = element.style_record_groups();
    if (new_groups
        && CSS::style_record_group_payload<CSS::ComputedValues::MaskValues::style_group_index>(old_groups) == CSS::style_record_group_payload<CSS::ComputedValues::MaskValues::style_group_index>(new_groups)
        && CSS::style_record_group_payload<CSS::ComputedValues::InheritedSVGValues::style_group_index>(old_groups) == CSS::style_record_group_payload<CSS::ComputedValues::InheritedSVGValues::style_group_index>(new_groups))
        return false;
    auto changed = [&](auto get_url) {
        auto old_url = get_url(old_groups);
        auto new_url = get_url(new_groups);
        return old_url.has_value() != new_url.has_value() || (old_url.has_value() && old_url->url() != new_url->url());
    };
    return changed(clip_path_url) || changed(mask_source_url);
}

void RustFFI::web_svg_set_referenced_marker_ids(DOM::Node const* element, uintptr_t start, uintptr_t mid, uintptr_t end)
{
    auto id = [](uintptr_t raw) { return raw ? Utf16FlyString::from_raw(raw) : Utf16FlyString {}; };
    auto& svg_element = const_cast<SVG::SVGElement&>(as<SVG::SVGElement>(*element));
    svg_element.set_referenced_marker_ids({ id(start), id(mid), id(end) });
}

void publish_pseudo_element_clip_path_references(DOM::Element& element)
{
    VERIFY(element.style_node_id() != 0);
    Array<CSS::StyleAtomID, 2> references {};
    Array pseudo_elements { CSS::PseudoElement::Before, CSS::PseudoElement::After };
    for (size_t i = 0; i < pseudo_elements.size(); ++i) {
        auto fragment = css_box_clip_path_fragment(element, pseudo_elements[i]);
        if (!fragment.has_value())
            continue;
        element.document().register_css_box_svg_resource_referrer(*fragment, element);
        references[i] = element.document().style_computer().style_engine().intern_atom(*fragment);
    }
    RustFFI::render_state_set_pseudo_element_clip_path_references(
        element.document().layout_node_arena().host(),
        element.style_node_id().value(),
        references[0].value(),
        references[1].value());
}

void register_layout_host(NodeArena& arena, DOM::Document& document)
{
    RustFFI::FfiLayoutHostCallbacks callbacks {
        .context = &document,
        .deliver_commit_messages = [](void* context, BegunRead const* read, RustFFI::FfiCommitMessage const* messages, size_t count) {
            auto& commit_messages = static_cast<DOM::Document*>(context)->commit_messages();
            for (size_t index = 0; index < count; ++index)
                commit_messages.append(*read, messages[index]);
            // The pass that produced them reads back what they change before it ends.
            commit_messages.apply(*read); },
        .take_built_scroll_containers = [](void* context, BegunRead const* read, RustFFI::FfiBuiltScrollContainer const* built, size_t count) {
            auto& document = *static_cast<DOM::Document*>(context);
            for (auto const& scroll_container : ReadonlySpan<RustFFI::FfiBuiltScrollContainer> { built, count })
                Painting::take_built_scroll_container(*read, document, scroll_container.slot, scroll_container.is_scroll_snap_container); },
    };
    RustFFI::document_host_set_layout_host_callbacks(arena.host(), callbacks);
    RustFFI::render_state_set_document_is_decoded_svg(arena.host(), document.is_decoded_svg());
}

}

extern "C" WEB_API void ladybird_layout_node_shell_destroy(void* shell)
{
    Web::Layout::Node::delete_arena_owned_shell(*static_cast<Web::Layout::Node*>(shell));
}
